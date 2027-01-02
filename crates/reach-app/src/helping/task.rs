//! The helper's task: finds the sessions of this user, starts them and asks a relay, as
//! the model orders it, and tells the model what came of it.
//!
//! What must hold:
//!
//! - **An order is taken at once**, before anything else. Whatever waits for a pipe, the
//!   disk or the relay is a task of its own.
//! - **Each session is one of those** ([`Session`]), so that one that does not answer
//!   holds up no other.
//! - **What is secret is here alone.** Address and token that were entered go when they
//!   were handed on, refused or dropped, and when others come; an invite goes with its
//!   start.

use std::sync::Arc;
use std::time::Duration;

use reach_client::start::StartError;
use reach_client::{Checked, Trouble};
use reach_proto::setup::RelaySetup;
use reach_text::shown_line;
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{Instant, sleep_until, timeout};
use zeroize::Zeroizing;

use super::name::session_name;
use super::session::{Invited, Said, Session, ToModel, Voice, Wants, digits};
use super::{
    END_ANSWERS_WITHIN, HelperOrder, HelperReport, Helpers, ID_CHARS, ID_CHARS_AGAIN, Listed,
    SessionName, SessionState, StartFailed,
};

/// How often sessions are looked for.
pub(super) const LIST_EVERY: Duration = Duration::from_secs(2);
/// How long one look waits for what they say. One that says nothing by then is listed as
/// one that does not answer.
const ROUND_WITHIN: Duration = Duration::from_secs(1);

/// Orders that wait for the task, which takes them before anything else and never waits
/// while it does. A press of a person gives three at most, and so does a report; only
/// "End and close" gives one for each session, and those leave room for the others. So a
/// full channel means that nothing takes them, and then each is answered as lost.
pub(crate) const HELPER_ORDERS: usize = 64;
/// The places that orders to end a session leave free.
pub(crate) const NOT_FOR_ENDS: usize = 8;

pub(crate) struct HelpersTask<H: Helpers, M> {
    helpers: Arc<H>,
    model: M,
    orders: mpsc::Receiver<HelperOrder>,
    /// Whether the app has administrator rights.
    elevated: bool,

    doing: JoinSet<Done>,
    /// Woken when a session has said something.
    has_said: Arc<Notify>,
    polls: bool,
    /// When sessions are looked for next.
    looks_at: Instant,
    is_listing: bool,
    /// The number of the last look, and until when it waits for what the sessions say.
    /// None once that was told.
    round: (u64, Option<Instant>),
    entered: Option<Entered>,
    /// The start that is under way.
    starts: Option<(u64, AbortHandle)>,
    /// Those that are followed, each name once.
    sessions: Vec<Followed<M>>,
    last_id: u64,
}

/// What was entered at the helper's relay.
struct Entered {
    number: u64,
    /// The token in it is wiped when the last of these goes, and there is no other than
    /// that of the question to the relay.
    setup: Arc<RelaySetup>,
    asks: Option<AbortHandle>,
}

impl Drop for Entered {
    fn drop(&mut self) {
        if let Some(asks) = &self.asks {
            asks.abort();
        }
    }
}

/// A session with the task that follows it.
struct Followed<M> {
    id: u64,
    name: SessionName,
    voice: Voice<M>,
    wants: watch::Sender<Wants>,
    said: watch::Receiver<Said>,
    task: AbortHandle,
}

/// What a task of this one came to.
enum Done {
    Listed(Vec<SessionName>),
    Checked(u64, Checked),
    Started {
        number: u64,
        result: Result<(SessionName, Invited), StartFailed>,
    },
    /// This session is over, and the model knows.
    Over(u64),
    /// A session that nobody waited for was told to end.
    Ended,
}

impl<H: Helpers, M: ToModel> HelpersTask<H, M> {
    pub(crate) fn new(
        helpers: H,
        model: M,
        orders: mpsc::Receiver<HelperOrder>,
        elevated: bool,
    ) -> Self {
        Self {
            helpers: Arc::new(helpers),
            model,
            orders,
            elevated,
            doing: JoinSet::new(),
            has_said: Arc::default(),
            polls: true,
            looks_at: Instant::now(),
            is_listing: false,
            round: (0, None),
            entered: None,
            starts: None,
            sessions: Vec::new(),
            last_id: 0,
        }
    }

    /// Ends when nobody can give an order any more.
    pub(crate) async fn run(mut self) {
        let has_said = self.has_said.clone();
        loop {
            let (_, round) = self.round;
            tokio::select! {
                biased;
                order = self.orders.recv() => match order {
                    Some(order) => self.takes(order),
                    None => return,
                },
                Some(done) = self.doing.join_next(), if !self.doing.is_empty() => match done {
                    Ok(done) => self.has_done(done),
                    // It was given up.
                    Err(error) if error.is_cancelled() => {}
                    Err(error) => std::panic::resume_unwind(error.into_panic()),
                },
                () = has_said.notified() => {}
                () = sleep_until(round.unwrap_or_else(Instant::now)), if round.is_some() => {
                    self.tells_the_sessions();
                }
                () = sleep_until(self.looks_at), if self.polls => self.looks(),
            }
            self.tells_once_all_have_said();
        }
    }

    fn takes(&mut self, order: HelperOrder) {
        match order {
            HelperOrder::List => self.looks(),
            HelperOrder::Polls(polls) => {
                self.polls = polls;
                self.looks_at = Instant::now();
                if !polls {
                    self.round.1 = None;
                }
            }
            HelperOrder::Check { number, setup } => {
                self.entered = Some(Entered {
                    number,
                    setup: Arc::new(setup),
                    asks: None,
                });
                self.asks_the_relay(number);
            }
            HelperOrder::Again { number } => self.asks_the_relay(number),
            HelperOrder::StoreUnchecked { number } | HelperOrder::StoreNow { number } => {
                match self.entered.take_if(|entered| entered.number == number) {
                    Some(entered) => self.model.store(&entered.setup),
                    None => self.model.not_stored(),
                }
            }
            HelperOrder::Drop { number } => {
                drop(self.entered.take_if(|entered| entered.number == number));
            }
            HelperOrder::Start {
                number,
                invite,
                typed,
                session_id,
                host_key,
                label,
            } => {
                let helpers = self.helpers.clone();
                let task = self.doing.spawn(async move {
                    let result = starts(
                        &*helpers,
                        &invite,
                        &typed,
                        (session_id, host_key),
                        label.as_deref(),
                    );
                    let result = result.await;
                    Done::Started { number, result }
                });
                if let Some((_, before)) = self.starts.replace((number, task)) {
                    before.abort();
                }
            }
            // Dropped, it ends its process. If it has just succeeded, its session is ended
            // when that is heard.
            HelperOrder::CancelStart { number } => {
                if let Some((_, start)) = self.starts.take_if(|(one, _)| *one == number) {
                    start.abort();
                }
            }
            HelperOrder::InView(name) => {
                for one in &self.sessions {
                    let is_it = name == Some(one.name);
                    one.wants.send_if_modified(|wants| {
                        std::mem::replace(&mut wants.in_view, is_it) != is_it
                    });
                }
                if let Some(name) = name {
                    let wants = |wants: &mut Wants| wants.in_view = true;
                    self.wants_of(name, wants);
                }
            }
            HelperOrder::End(name) => {
                self.wants_of(name, |wants| wants.ends = wants.ends.saturating_add(1));
            }
        }
    }

    fn has_done(&mut self, done: Done) {
        match done {
            Done::Listed(names) => {
                self.is_listing = false;
                for name in names {
                    if !self.sessions.iter().any(|one| one.name == name) {
                        self.follows(name, None, Wants::default());
                    }
                }
                self.asks_all();
            }
            Done::Checked(number, outcome) => self.is_checked(number, outcome),
            Done::Started { number, result } => self.has_started(number, result),
            Done::Over(id) => self.sessions.retain(|one| one.id != id),
            Done::Ended => {}
        }
    }

    /// Looks for sessions, if the look before has come to its end. If the disk holds that
    /// up, those that are known are asked all the same.
    fn looks(&mut self) {
        self.looks_at = Instant::now() + LIST_EVERY;
        if self.is_listing {
            self.asks_all();
            return;
        }
        self.is_listing = true;
        let helpers = self.helpers.clone();
        self.doing
            .spawn(async move { Done::Listed(helpers.list().await) });
    }

    fn asks_all(&mut self) {
        let round = self.round.0.saturating_add(1);
        self.round = (round, Some(Instant::now() + ROUND_WITHIN));
        for one in &self.sessions {
            one.wants.send_modify(|wants| wants.round = round);
        }
    }

    fn tells_once_all_have_said(&mut self) {
        let (round, until) = self.round;
        let has_said = |one: &Followed<M>| {
            let said = *one.said.borrow();
            said.round >= round || said.state.is_none()
        };
        if until.is_some() && self.sessions.iter().all(has_said) {
            self.tells_the_sessions();
        }
    }

    fn tells_the_sessions(&mut self) {
        let (round, _) = self.round;
        self.round.1 = None;
        let listed = self.sessions.iter().filter_map(|one| {
            let said = *one.said.borrow();
            let state = said.state?;
            let in_time = said.round >= round;
            Some(Listed {
                name: one.name,
                state: if in_time { state } else { SessionState::Silent },
            })
        });
        let listed = listed.collect();
        self.model.report(HelperReport::Listed(listed));
    }

    /// Wants something of a session. One that is not there says itself that it is over.
    fn wants_of(&mut self, name: SessionName, change: impl FnOnce(&mut Wants)) {
        if let Some(one) = self.sessions.iter().find(|one| one.name == name) {
            one.wants.send_modify(change);
            return;
        }
        let mut wants = Wants::default();
        change(&mut wants);
        self.follows(name, None, wants);
    }

    fn follows(&mut self, name: SessionName, invited: Option<Invited>, wants: Wants) {
        self.last_id = self.last_id.saturating_add(1);
        let id = self.last_id;
        let voice = Voice::new(self.model.clone());
        let (wants, wanted) = watch::channel(wants);
        let (says, said) = watch::channel(Said {
            round: 0,
            state: Some(SessionState::Silent),
        });
        let session = Session::new(
            self.helpers.clone(),
            voice.clone(),
            name,
            invited,
            self.elevated,
            (wanted, says),
            self.has_said.clone(),
        );
        let task = self.doing.spawn(async move {
            session.run().await;
            Done::Over(id)
        });
        self.sessions.push(Followed {
            id,
            name,
            voice,
            wants,
            said,
            task,
        });
    }

    /// Asks the relay under this number, unless it is being asked.
    fn asks_the_relay(&mut self, number: u64) {
        let (helpers, doing) = (&self.helpers, &mut self.doing);
        let entered = self.entered.as_mut();
        if let Some(entered) = entered.filter(|one| one.number == number && one.asks.is_none()) {
            let (helpers, setup) = (helpers.clone(), entered.setup.clone());
            let task = doing.spawn(async move {
                let outcome = helpers.check(&setup).await;
                drop(setup);
                Done::Checked(number, outcome)
            });
            entered.asks = Some(task);
        }
    }

    fn is_checked(&mut self, number: u64, outcome: Checked) {
        let is_it = |entered: &mut Entered| entered.number == number;
        let Some(mut entered) = self.entered.take_if(is_it) else {
            return;
        };
        entered.asks = None;
        let is_kept = match &outcome {
            // If it was not handed on, the disk has something else to answer first.
            Checked::Registered => !self.model.registered(number, &entered.setup),
            Checked::Unauthorized | Checked::CertificateNotTrusted | Checked::NotARelay => {
                self.model.report(HelperReport::Checked { number, outcome });
                false
            }
            Checked::NotAsked(_) => {
                self.model.report(HelperReport::Checked { number, outcome });
                true
            }
        };
        if is_kept {
            self.entered = Some(entered);
        }
    }

    fn has_started(&mut self, number: u64, result: Result<(SessionName, Invited), StartFailed>) {
        let is_wanted = self.starts.take_if(|(one, _)| *one == number).is_some();
        let (name, invited) = match result {
            Ok(started) => started,
            Err(failed) => {
                if is_wanted {
                    let result = Err(failed);
                    self.model.report(HelperReport::Started { number, result });
                }
                return;
            }
        };
        if is_wanted {
            self.forgets(name);
            if self.model.started(number, name, digits(invited.code)) {
                self.follows(name, Some(invited), Wants::default());
                return;
            }
        }
        // Nobody has heard of it, and nobody would end it.
        let helpers = self.helpers.clone();
        self.doing.spawn(async move {
            let _ = timeout(END_ANSWERS_WITHIN, helpers.end(name)).await;
            Done::Ended
        });
    }

    /// A session of that name is over, since another one has it. What is still heard of it
    /// would be taken for that one's.
    fn forgets(&mut self, name: SessionName) {
        let Some(at) = self.sessions.iter().position(|one| one.name == name) else {
            return;
        };
        let before = self.sessions.swap_remove(at);
        before.voice.ends();
        before.task.abort();
        self.model.report(HelperReport::Over { name, why: None });
    }
}

/// Starts a session under the name of what was typed, and once more under a longer one if
/// a session of that name runs.
async fn starts(
    helpers: &impl Helpers,
    invite: &Zeroizing<String>,
    typed: &str,
    (session_id, host_key): (String, String),
    label: Option<&str>,
) -> Result<(SessionName, Invited), StartFailed> {
    let mut name = session_name(typed, &session_id, ID_CHARS);
    let mut result = helpers.start(name, label, invite).await;
    if matches!(result, Err(StartError::NameInUse)) {
        name = session_name(typed, &session_id, ID_CHARS_AGAIN);
        result = helpers.start(name, label, invite).await;
    }
    let code = result.map_err(why_not)?;
    let invited = Invited {
        session_id,
        host_key,
        code,
    };
    Ok((name, invited))
}

/// In the words of `reachshell connect`.
fn why_not(error: StartError) -> StartFailed {
    let told = |said: &str| StartFailed::Told(shown_line(said));
    match error {
        StartError::OtherVersion => StartFailed::OtherVersion,
        StartError::NameInUse => StartFailed::NameInUse,
        StartError::Silent => StartFailed::Silent,
        StartError::Told(said) => told(&said),
        StartError::Program(why) => told(&why.to_string()),
        StartError::Late { ended } => {
            let why = "the session process did not answer in time; try a new invite";
            match ended {
                Ok(()) => told(why),
                Err(error) => told(&format!("{why} (it could not be ended: {error})")),
            }
        }
    }
}

/// What the model is told of an order that reached nobody: at once, since a person waits
/// for it. None if nobody does.
pub(crate) fn lost(order: &HelperOrder) -> Option<Lost> {
    let report = match order {
        HelperOrder::End(name) => HelperReport::EndAnswered {
            name: *name,
            result: Err(super::EndFailed::NoAnswer),
        },
        HelperOrder::Start { number, .. } => HelperReport::Started {
            number: *number,
            result: Err(StartFailed::Silent),
        },
        HelperOrder::Check { number, .. } | HelperOrder::Again { number } => {
            HelperReport::Checked {
                number: *number,
                outcome: Checked::NotAsked(Trouble::Other),
            }
        }
        HelperOrder::StoreNow { .. } | HelperOrder::StoreUnchecked { .. } => {
            return Some(Lost::Store);
        }
        HelperOrder::List
        | HelperOrder::Polls(_)
        | HelperOrder::Drop { .. }
        | HelperOrder::CancelStart { .. }
        | HelperOrder::InView(_) => return None,
    };
    Some(Lost::Report(report))
}

/// What an order that reached nobody comes to.
pub(crate) enum Lost {
    Report(HelperReport),
    /// What was to be stored is not.
    Store,
}
