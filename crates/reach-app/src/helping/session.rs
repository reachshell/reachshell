//! One session, as the helper's task follows it: a task of its own, so that a session
//! process that never answers holds up nothing else.
//!
//! It asks the session process how it is, waits for the approval, reads the log while the
//! session is in view, ends it when told to, and finds out why it ended.
//!
//! - **A question is asked once and then waited for.** Each of the four is open once at
//!   most, on a connection of its own that is kept until the process answers or is gone. So
//!   a process that is only stopped has [`CONNECTIONS`] of them at most, however long that
//!   lasts, and "nobody listens" keeps its meaning. What is late is told as no answer, and
//!   waited for all the same.
//! - **Only the disk takes a thread**, one for the log at most, and one for the note at the
//!   end. A question that is open takes none.

use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reach_audit::Record;
use reach_client::ipc::IpcError;
use reach_client::ipc::frame::{ErrorKind, State};
use reach_client::{Ended, blocking, ended_of};
use reach_proto::limits::IPC_REQUEST_TIMEOUT;
use reach_text::{Shown, shown_line};
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until, timeout, timeout_at};

use super::{
    END_ANSWERS_WITHIN, EndFailed, HelperReport, Helpers, LogAnswer, LogFound, NamedLog,
    SessionName, SessionState, Waited, Wanted, Why,
};
use crate::view::inputs_of;

/// How often the session in view is asked how it is.
pub(super) const STATUS_EVERY: Duration = Duration::from_secs(1);
/// How often its log is read on.
pub(super) const LOG_EVERY: Duration = Duration::from_secs(1);
/// The most connections to one session process that are open: for how it is, for the
/// approval, for its log and for its end.
pub(super) const CONNECTIONS: usize = 4;
/// The longest time until a process is asked again to which there was no connection, since
/// all its places were taken.
const ASKED_AGAIN_WITHIN: Duration = Duration::from_secs(60);
/// How long it can take to say how it is until it is one that does not answer. It is waited
/// for after that as well.
const ANSWERS_WITHIN: Duration = IPC_REQUEST_TIMEOUT;
/// How long a step on the disk is waited for.
const DISK_WITHIN: Duration = Duration::from_secs(30);
/// How long an app with administrator rights asks whether a session is over already, before
/// it ends it.
const IS_OVER_WITHIN: Duration = Duration::from_secs(1);
/// How long the screen stays as it is while the reason of an end is looked for.
const END_IS_TOLD_WITHIN: Duration = Duration::from_secs(1);
/// How long that is looked for.
const REASON_WITHIN: Duration = Duration::from_secs(10);
/// How often the log is asked for after the end, if the answer is not the last one yet.
const LAST_ASKS: usize = 3;

/// The records that the model takes at once, and about the bytes of command text in them:
/// its lock is held for no longer than for a few commands.
const RECORDS_AT_ONCE: usize = 256;
const TEXT_AT_ONCE: usize = 1024 * 1024;

/// What the task has of the model.
pub(crate) trait ToModel: Clone + Send + Sync + 'static {
    fn report(&self, report: HelperReport);

    /// The relay let in what was entered under this number. Whether it was handed on to be
    /// stored with that.
    fn registered(&self, number: u64, setup: &reach_proto::setup::RelaySetup) -> bool;

    /// Hands it on to be stored.
    fn store(&self, setup: &reach_proto::setup::RelaySetup);

    /// There is nothing that could be.
    fn not_stored(&self);

    /// A session was started. False if nobody waits for it any more.
    fn started(&self, number: u64, name: SessionName, code: [u8; 6]) -> bool;
}

/// The model, for one session. Once another one has its name nothing that is said of it
/// goes through, which would be taken for said of the other.
#[derive(Clone)]
pub(super) struct Voice<M> {
    model: M,
    is_heard: Arc<Mutex<bool>>,
}

impl<M: ToModel> Voice<M> {
    pub(super) fn new(model: M) -> Self {
        let is_heard = Arc::new(Mutex::new(true));
        Self { model, is_heard }
    }

    fn is_heard(&self) -> MutexGuard<'_, bool> {
        self.is_heard.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn says(&self, report: HelperReport) {
        // Held meanwhile, so that it is over when `ends` returns.
        let is_heard = self.is_heard();
        if *is_heard {
            self.model.report(report);
        }
    }

    pub(super) fn ends(&self) {
        *self.is_heard() = false;
    }
}

/// What the helper's task wants of a session.
#[derive(Clone, Copy, Default)]
pub(super) struct Wants {
    pub(super) in_view: bool,
    /// The number of the last look at all sessions.
    pub(super) round: u64,
    /// How often it was told to end.
    pub(super) ends: u64,
}

/// What a session process said last.
#[derive(Clone, Copy)]
pub(super) struct Said {
    /// The last look at all sessions that this is for.
    pub(super) round: u64,
    /// None once the session is over.
    pub(super) state: Option<SessionState>,
}

/// A session that this run started.
pub(super) struct Invited {
    pub(super) session_id: String,
    pub(super) host_key: String,
    pub(super) code: [u8; 6],
}

/// A question that is open once at most.
struct Question {
    is_open: bool,
    /// Not before.
    at: Instant,
}

impl Question {
    fn new() -> Self {
        Self {
            is_open: false,
            at: Instant::now(),
        }
    }

    fn is_due(&self) -> bool {
        !self.is_open && self.at <= Instant::now()
    }

    /// When it is, if it is not open.
    fn due(&self) -> Option<Instant> {
        (!self.is_open).then_some(self.at)
    }
}

/// How far the log is.
enum Log<L> {
    /// It was not looked at yet.
    Unknown,
    /// Found. None while it is read.
    Found(Option<L>),
    /// There is none, or no more of it.
    Over,
}

/// What came of a question.
enum Came<L> {
    Status {
        sent: Instant,
        /// Whether the closing record was read before it was asked.
        after_closing: bool,
        result: Result<(State, [u8; 6]), IpcError>,
    },
    Wait(Result<(), (ErrorKind, String)>),
    Ended(Result<(), IpcError>),
    Named(LogAnswer),
    Opened(Option<(L, Shown)>, NamedLog),
    /// None if the disk did not answer.
    Read(Option<(L, Piece)>, NamedLog),
}

/// What was read of a log at once.
struct Piece {
    /// What the model can take.
    records: Vec<(u64, Record)>,
    /// The one that says that the session is over.
    closing: Option<(u64, Record)>,
    /// Whether nothing of the log can be shown behind these.
    stops: bool,
    /// Whether that was all that the process has named.
    is_last: bool,
}

/// How the end of a session was heard of.
enum End {
    /// The process says that it is over.
    Over,
    /// There is no process.
    Gone,
    /// The process said so when it was told to end it.
    ByUs,
    /// Who waited for the approval was told this.
    Told(String),
    /// Another session has the name.
    Another,
}

pub(super) struct Session<H: Helpers, M> {
    helpers: Arc<H>,
    voice: Voice<M>,
    name: SessionName,
    /// The session ID and the host key, if this run started it.
    of_this_run: Option<(String, String)>,
    /// Not known before the first answer if this run did not start it.
    code: Option<[u8; 6]>,
    /// Whether the app has administrator rights. It then reads no log and no note.
    elevated: bool,
    wants: watch::Receiver<Wants>,
    said: watch::Sender<Said>,
    /// Woken when that is new.
    has_said: Arc<Notify>,

    open: JoinSet<Came<H::Log>>,
    state: SessionState,
    /// Whether it is in view, and whether it ever was.
    is_shown: bool,
    was_in_view: bool,
    was_approved: bool,
    status: Question,
    /// When it is one that does not answer, if it has not said how it is by then. None if
    /// it is one, or is not asked.
    silent_at: Option<Instant>,
    /// How long after there was no connection it is asked again.
    patience: Duration,
    wait: Question,
    /// How often it was told to end, as far as that was answered.
    ends_answered: u64,
    end_is_open: bool,
    /// Until when that has to be answered.
    end_by: Option<Instant>,
    /// Until when it is asked first whether it is over already. None if it is not.
    ends_at: Option<Instant>,

    log: Log<H::Log>,
    reading: Question,
    /// Where the log is.
    path: Shown,
    was_caught_up: bool,
    /// The record with which the log ends, until it is known whether the session has.
    closing: Option<(u64, Record)>,
}

impl<H: Helpers, M: ToModel> Session<H, M> {
    pub(super) fn new(
        helpers: Arc<H>,
        voice: Voice<M>,
        name: SessionName,
        invited: Option<Invited>,
        elevated: bool,
        (wants, said): (watch::Receiver<Wants>, watch::Sender<Said>),
        has_said: Arc<Notify>,
    ) -> Self {
        Self {
            helpers,
            voice,
            name,
            code: invited.as_ref().map(|invited| invited.code),
            of_this_run: invited.map(|invited| (invited.session_id, invited.host_key)),
            elevated,
            wants,
            said,
            has_said,
            open: JoinSet::new(),
            state: SessionState::Silent,
            is_shown: false,
            was_in_view: false,
            was_approved: false,
            status: Question::new(),
            silent_at: None,
            patience: STATUS_EVERY,
            wait: Question::new(),
            ends_answered: 0,
            end_is_open: false,
            end_by: None,
            ends_at: None,
            log: Log::Unknown,
            reading: Question::new(),
            path: shown_line(""),
            was_caught_up: false,
            closing: None,
        }
    }

    /// Follows the session to its end, and tells why it came.
    pub(super) async fn run(mut self) {
        let end = self.until_its_end().await;
        // It is on no list from here on.
        self.says_how_it_is(None);
        self.tells_the_end(end).await;
    }

    async fn until_its_end(&mut self) -> End {
        self.takes_what_is_wanted();
        loop {
            self.says_what_is_late();
            self.asks();
            let due = self.due();
            tokio::select! {
                biased;
                changed = self.wants.changed() => match changed {
                    Ok(()) => self.takes_what_is_wanted(),
                    // The helper's task is over, and drops this one.
                    Err(_) => std::future::pending().await,
                },
                Some(came) = self.open.join_next(), if !self.open.is_empty() => {
                    if let Some(end) = self.takes(finished(came)) {
                        return end;
                    }
                }
                () = sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {}
            }
        }
    }

    fn wanted(&self) -> Wants {
        *self.wants.borrow()
    }

    fn takes_what_is_wanted(&mut self) {
        let wants = *self.wants.borrow_and_update();
        let now = Instant::now();
        let is_late = self.status.is_open && self.silent_at.is_none();
        if wants.in_view && !self.is_shown {
            for question in [&mut self.status, &mut self.wait, &mut self.reading] {
                question.at = now;
            }
            self.is_shown = true;
            if is_late {
                self.says_its_state(None);
            }
        }
        self.was_in_view |= wants.in_view;
        self.is_shown = wants.in_view;
        if wants.ends > self.ends_answered && self.end_by.is_none() {
            self.end_by = Some(now + END_ANSWERS_WITHIN);
            // The process answers the order alike if the other person was first. Then its
            // note says so, or its log, and such an app reads neither.
            let is_seen = self.was_in_view && self.state == SessionState::Active;
            if self.elevated && is_seen && !self.wait.is_open {
                self.ends_at = Some(now + IS_OVER_WITHIN);
                self.waits();
            }
        }
        // What it said a moment ago is as good as an answer now, and of one that does not
        // answer nothing else is known.
        let is_known = is_late || !self.status.is_open && !self.status.is_due();
        if wants.round > self.said.borrow().round && is_known {
            self.says_how_it_is(Some(self.state));
        }
    }

    /// To who sees it.
    fn says_its_state(&self, code: Option<[u8; 6]>) {
        if self.is_shown {
            self.voice.says(HelperReport::State {
                name: self.name,
                state: Some(self.state),
                code: code.map(digits),
            });
        }
    }

    /// Nobody is left waiting for an answer that does not come. The question stays open.
    fn says_what_is_late(&mut self) {
        let now = Instant::now();
        if self.silent_at.take_if(|at| *at <= now).is_some() {
            self.state = SessionState::Silent;
            self.says_its_state(None);
            self.says_how_it_is(Some(self.state));
        }
        self.ends_at.take_if(|at| *at <= now);
        if self.end_by.is_some_and(|by| by <= now) {
            self.does_not_end(EndFailed::NoAnswer);
        }
    }

    /// It was told to end, and did not. Nothing is said if that was said already.
    fn does_not_end(&mut self, why: EndFailed) {
        if self.end_by.take().is_some() {
            self.ends_answered = self.wanted().ends;
            let (name, result) = (self.name, Err(why));
            self.voice.says(HelperReport::EndAnswered { name, result });
        }
    }

    fn says_how_it_is(&self, state: Option<SessionState>) {
        let round = self.wanted().round;
        self.said.send_replace(Said { round, state });
        self.has_said.notify_one();
    }

    /// Whether anybody has to know how it is.
    fn needs_a_status(&self) -> bool {
        let wants = self.wanted();
        let needs_a_wait = self.needs_a_wait() && self.state != SessionState::Pending;
        wants.in_view
            || wants.round > self.said.borrow().round
            || self.closing.is_some()
            || needs_a_wait && !self.wait.is_open
    }

    fn needs_a_wait(&self) -> bool {
        !self.was_approved && (self.is_shown || self.of_this_run.is_some())
    }

    fn needs_its_log(&self) -> bool {
        self.is_shown
            && !self.elevated
            && self.state == SessionState::Active
            && matches!(self.log, Log::Unknown | Log::Found(_))
    }

    /// The next time that there is something to ask, or to say.
    fn due(&self) -> Option<Instant> {
        let waits = self.needs_a_wait() && self.state == SessionState::Pending;
        [
            (self.needs_a_status(), &self.status),
            (waits, &self.wait),
            (self.needs_its_log(), &self.reading),
        ]
        .into_iter()
        .filter_map(|(is_needed, question)| question.due().filter(|_| is_needed))
        .chain(self.silent_at)
        .chain(self.end_by)
        .chain(self.ends_at)
        .min()
    }

    /// Asks what is to be asked now.
    fn asks(&mut self) {
        if self.needs_a_status() && self.status.is_due() {
            self.status.is_open = true;
            let (helpers, name) = (self.helpers.clone(), self.name);
            let (sent, after_closing) = (Instant::now(), self.closing.is_some());
            self.silent_at = Some(sent + ANSWERS_WITHIN);
            self.open.spawn(async move {
                Came::Status {
                    sent,
                    after_closing,
                    result: helpers.status(name).await,
                }
            });
        }
        // To one that is not known to wait for anything it would be a question more that
        // it does not answer.
        if self.needs_a_wait() && self.state == SessionState::Pending && self.wait.is_due() {
            self.waits();
        }
        if self.needs_its_log() && self.reading.is_due() {
            self.asks_for_the_log();
        }
        let is_told_to_end = self.wanted().ends > self.ends_answered;
        if is_told_to_end && self.ends_at.is_none() && !self.end_is_open {
            self.end_is_open = true;
            let (helpers, name) = (self.helpers.clone(), self.name);
            self.open
                .spawn(async move { Came::Ended(helpers.end(name).await) });
        }
        debug_assert!(self.open.len() <= CONNECTIONS, "one for each question");
    }

    fn waits(&mut self) {
        self.wait.is_open = true;
        let (helpers, name) = (self.helpers.clone(), self.name);
        self.open
            .spawn(async move { Came::Wait(helpers.wait(name).await) });
    }

    fn asks_for_the_log(&mut self) {
        self.reading.is_open = true;
        let (helpers, name) = (self.helpers.clone(), self.name);
        self.open
            .spawn(async move { Came::Named(helpers.named_log(name).await) });
    }

    /// Takes what came of a question. Gives the end of the session if it is that.
    fn takes(&mut self, came: Came<H::Log>) -> Option<End> {
        match came {
            Came::Status {
                sent,
                after_closing,
                result,
            } => return self.takes_a_status(sent, after_closing, result),
            Came::Wait(result) => {
                (self.wait.is_open, self.ends_at) = (false, None);
                match result {
                    // It was asked once more, before its end.
                    Ok(()) if self.was_approved => {}
                    Ok(()) => {
                        self.was_approved = true;
                        let (name, outcome) = (self.name, Waited::Approved);
                        self.voice.says(HelperReport::Waited { name, outcome });
                        // The log is for when it says so itself.
                        self.status.at = Instant::now();
                    }
                    // Nothing was waited for, or nobody knows what of.
                    Err((ErrorKind::Busy | ErrorKind::BadRequest, _)) => self.asks_later(),
                    Err((_, line)) if line.is_empty() => self.asks_later(),
                    Err((_, line)) => return Some(End::Told(line)),
                }
            }
            Came::Ended(result) => {
                self.end_is_open = false;
                match result {
                    Ok(()) => return Some(End::ByUs),
                    Err(IpcError::NoSession) => return Some(End::Gone),
                    Err(IpcError::Protocol) => self.does_not_end(EndFailed::OtherVersion),
                    Err(_) => self.does_not_end(EndFailed::NoAnswer),
                }
            }
            Came::Named(answer) => self.takes_a_name(answer),
            Came::Opened(found, named) => self.takes_a_log(found, named),
            Came::Read(read, named) => {
                if self.takes_a_piece(read) && self.is_shown {
                    self.reads_on(named);
                }
            }
        }
        None
    }

    /// The wait came to nothing. Whether the session is there is asked first.
    fn asks_later(&mut self) {
        self.state = SessionState::Silent;
        let now = Instant::now();
        (self.status.at, self.wait.at) = (now, now + STATUS_EVERY);
    }

    fn takes_a_status(
        &mut self,
        sent: Instant,
        after_closing: bool,
        result: Result<(State, [u8; 6]), IpcError>,
    ) -> Option<End> {
        self.status.is_open = false;
        self.silent_at = None;
        let now = Instant::now();
        self.status.at = now.max(sent + STATUS_EVERY);
        let mut told = None;
        match result {
            Ok((state, code)) => {
                if self.code.is_some_and(|known| known != code) {
                    return Some(End::Another);
                }
                (self.code, told) = (Some(code), Some(code));
                self.patience = STATUS_EVERY;
                self.state = match state {
                    State::Pending => SessionState::Pending,
                    State::Active => SessionState::Active,
                    State::Ended => return Some(End::Over),
                };
            }
            Err(IpcError::NoSession) => return Some(End::Gone),
            Err(IpcError::Elevated(_)) => self.state = SessionState::Elevated,
            // It has no place for the question, and that may last.
            Err(IpcError::Unreached) => {
                self.state = SessionState::Silent;
                self.status.at = now + self.patience;
                self.patience = (self.patience * 2).min(ASKED_AGAIN_WITHIN);
            }
            // It is busy, or its process is gone: then the next question says so.
            Err(_) => self.state = SessionState::Silent,
        }
        if self.state == SessionState::Active {
            self.was_approved = true;
            // An answer from before the record would stop the log at every end.
            if after_closing && self.closing.take().is_some() {
                self.stops_the_log();
            }
        }
        self.says_its_state(told);
        self.says_how_it_is(Some(self.state));
        None
    }

    fn takes_a_name(&mut self, answer: LogAnswer) {
        self.reading.is_open = false;
        match (answer, &mut self.log) {
            (LogAnswer::Is(named), Log::Unknown) => self.opens(named),
            (LogAnswer::Is(named), Log::Found(_)) => self.reads_on(named),
            (LogAnswer::None, Log::Unknown) => self.has_no_log(),
            // It can have one later, and nothing of one that was found is a fault.
            (LogAnswer::NotNow | LogAnswer::None, _) | (_, Log::Over) => {
                self.reading.at = Instant::now() + LOG_EVERY;
            }
        }
    }

    fn says_of_the_log(&self, found: LogFound) {
        let name = self.name;
        self.voice.says(HelperReport::Log { name, found });
    }

    fn has_no_log(&mut self) {
        self.log = Log::Over;
        self.says_of_the_log(LogFound::None);
    }

    /// The one look.
    fn opens(&mut self, named: NamedLog) {
        let Some(code) = self.code else { return };
        self.reading.is_open = true;
        let wanted = match &self.of_this_run {
            Some((session_id, host_key)) => Wanted::OfThisRun {
                session_id: session_id.clone(),
                host_key: host_key.clone(),
                code,
            },
            None => Wanted::Other { code },
        };
        let helpers = self.helpers.clone();
        self.open.spawn(async move {
            let asked = named.clone();
            let look = blocking(move || {
                let log = helpers.open_log(&asked, &wanted)?;
                let path = crate::model::path(&helpers.log_path(&log));
                Some((log, path))
            });
            // A thread that is stuck keeps the log, and there is no second look.
            let found = timeout(DISK_WITHIN, look).await;
            Came::Opened(found.ok().and_then(Result::ok).flatten(), named)
        });
    }

    fn takes_a_log(&mut self, found: Option<(H::Log, Shown)>, named: NamedLog) {
        self.reading.is_open = false;
        let Some((log, path)) = found else {
            self.has_no_log();
            return;
        };
        (self.log, self.path) = (Log::Found(Some(log)), path);
        self.says_of_the_log(LogFound::One);
        self.reads_on(named);
    }

    fn reads_on(&mut self, named: NamedLog) {
        let Log::Found(log) = &mut self.log else {
            return;
        };
        let Some(mut log) = log.take() else { return };
        self.reading.is_open = true;
        let helpers = self.helpers.clone();
        self.open.spawn(async move {
            let asked = named.clone();
            let read = blocking(move || {
                let mut records = Vec::new();
                let read = helpers.read_log(&mut log, &asked, &mut records);
                (log, piece(records, read.ok()))
            });
            let read = timeout(DISK_WITHIN, read).await;
            Came::Read(read.ok().and_then(Result::ok), named)
        });
    }

    /// Whether there is more of what was named.
    fn takes_a_piece(&mut self, read: Option<(H::Log, Piece)>) -> bool {
        self.reading.is_open = false;
        self.reading.at = Instant::now() + LOG_EVERY;
        let Some((log, piece)) = read else {
            self.stops_the_log();
            return false;
        };
        let is_last = piece.is_last;
        if !(piece.stops && piece.records.is_empty()) {
            self.has_records(piece.records, is_last && !piece.stops);
        }
        if piece.stops {
            self.stops_the_log();
            return false;
        }
        if piece.closing.is_some() {
            // Nothing comes after it. Whether it is true is asked now.
            (self.log, self.closing) = (Log::Over, piece.closing);
            self.status.at = Instant::now();
            return false;
        }
        self.log = Log::Found(Some(log));
        !is_last
    }

    /// Tells these, in portions.
    fn has_records(&mut self, records: Vec<(u64, Record)>, caught_up: bool) {
        if records.is_empty() && caught_up == self.was_caught_up {
            return;
        }
        self.was_caught_up = caught_up;
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH);
        let now_ms = now_ms.map_or(0, |now| u64::try_from(now.as_millis()).unwrap_or(u64::MAX));
        let mut records = records.into_iter().peekable();
        loop {
            let (mut portion, mut text) = (Vec::new(), 0_usize);
            while portion.len() < RECORDS_AT_ONCE
                && text < TEXT_AT_ONCE
                && let Some(record) = records.next()
            {
                if let Record::CommandStarted { text: command, .. } = &record.1 {
                    text = text.saturating_add(command.len());
                }
                portion.push(record);
            }
            let is_last = records.peek().is_none();
            self.voice.says(HelperReport::Records {
                name: self.name,
                records: portion,
                now_ms,
                caught_up: caught_up && is_last,
            });
            if is_last {
                return;
            }
        }
    }

    fn stops_the_log(&mut self) {
        self.log = Log::Over;
        self.voice.says(HelperReport::LogStops {
            name: self.name,
            path: self.path.clone(),
        });
    }

    /// Finds out why the session ended, in the order of the design: what its process says,
    /// what its log says, its note. What is left of its log is told before.
    async fn tells_the_end(mut self, end: End) {
        // Nobody would read it.
        if !self.was_in_view && self.of_this_run.is_none() {
            return self.is_over(&end, None);
        }
        let now = Instant::now();
        let mut ending = Ending {
            by: now + REASON_WITHIN,
            told_at: Some(now + END_IS_TOLD_WITHIN),
            why: None,
        };
        match &end {
            End::Told(line) => ending.why = Some(why(line)),
            End::Over if !self.wait.is_open => self.waits(),
            _ => {}
        }
        // Another one would answer now.
        let has_its_process = !matches!(end, End::Another);
        if has_its_process {
            let reads = self.is_shown && self.was_approved && !self.elevated;
            self.hears_the_last(reads, &mut ending).await;
            if reads && matches!(self.log, Log::Unknown) {
                self.has_no_log();
            }
        }
        if let Some(closing) = self.closing.take() {
            if let Record::SessionClosed { reason } = &closing.1 {
                ending.why.get_or_insert_with(|| why(reason));
            }
            self.has_records(vec![closing], true);
        }
        if ending.why.is_none() && self.was_in_view && !self.elevated && has_its_process {
            let (helpers, name) = (self.helpers.clone(), self.name);
            let note = blocking(move || helpers.read_note(name));
            let note = self.meanwhile(&mut ending, note).await;
            let note = note.and_then(Result::ok).flatten();
            ending.why = note.map(|(_, line)| why(&line));
        }
        self.is_over(&end, ending.why);
    }

    /// Takes the answer of who waited for the approval, and the log to its last record.
    async fn hears_the_last(&mut self, reads: bool, ending: &mut Ending) {
        let mut asks = if reads { LAST_ASKS } else { 0 };
        loop {
            if !self.reading.is_open && asks > 0 && !matches!(self.log, Log::Over) {
                asks -= 1;
                self.asks_for_the_log();
            }
            if !self.wait.is_open && !(reads && self.reading.is_open) {
                return;
            }
            let mut open = std::mem::take(&mut self.open);
            let came = self.meanwhile(ending, open.join_next()).await;
            self.open = open;
            let Some(Some(came)) = came else { return };
            match finished(came) {
                Came::Wait(result) => {
                    self.wait.is_open = false;
                    if let Err((kind, line)) = result
                        && !line.is_empty()
                        && !matches!(kind, ErrorKind::Busy | ErrorKind::BadRequest)
                    {
                        ending.why = Some(why(&line));
                    }
                }
                Came::Named(answer) => {
                    // No more than that is ever named.
                    let is_closed = matches!(&answer, LogAnswer::Is(named) if named.closed);
                    if is_closed || !matches!(answer, LogAnswer::Is(_)) {
                        asks = 0;
                    }
                    self.takes_a_name(answer);
                }
                Came::Opened(found, named) => self.takes_a_log(found, named),
                Came::Read(read, named) => {
                    if self.takes_a_piece(read) {
                        self.reads_on(named);
                    }
                }
                // It is known.
                Came::Status { .. } | Came::Ended(_) => {}
            }
        }
    }

    /// Waits for this, for as long as there is time. What is known so far is told if that
    /// takes longer than a moment.
    async fn meanwhile<T>(
        &mut self,
        ending: &mut Ending,
        what: impl Future<Output = T>,
    ) -> Option<T> {
        let mut what = pin!(what);
        if let Some(at) = ending.told_at {
            if let Ok(value) = timeout_at(at, &mut what).await {
                return Some(value);
            }
            ending.told_at = None;
            if ending.why.is_some() {
                self.says_over(ending.why.clone());
            } else {
                self.voice.says(HelperReport::State {
                    name: self.name,
                    state: None,
                    code: None,
                });
            }
        }
        timeout_at(ending.by, what).await.ok()
    }

    fn is_over(&self, end: &End, why: Option<Why>) {
        let is_ours = why.as_ref().is_none_or(|why| why.known == Ended::Here);
        if matches!(end, End::ByUs) && is_ours {
            let (name, result) = (self.name, Ok(()));
            self.voice.says(HelperReport::EndAnswered { name, result });
        } else {
            self.says_over(why);
        }
    }

    fn says_over(&self, why: Option<Why>) {
        let name = self.name;
        // What is heard of a session that never was one is the answer to the code.
        let outcome = why.as_ref().filter(|_| !self.was_approved);
        let outcome = outcome.and_then(|why| match why.known {
            Ended::Here => Some(Waited::EndedHere),
            Ended::NotApproved | Ended::ConnectionLost => Some(Waited::NotApproved),
            Ended::ByHost | Ended::LogNotWritten | Ended::Unknown => None,
        });
        if let Some(outcome) = outcome {
            self.voice.says(HelperReport::Waited { name, outcome });
        }
        self.voice.says(HelperReport::Over { name, why });
    }
}

/// How far the search for the reason of an end is.
struct Ending {
    /// Nothing is waited for after that.
    by: Instant,
    /// When the screen has to say that it is over. None once it does.
    told_at: Option<Instant>,
    why: Option<Why>,
}

/// A code as the model has it, each digit from 0 to 9, out of the ASCII that a session
/// process tells and its log has.
pub(super) fn digits(code: [u8; 6]) -> [u8; 6] {
    code.map(|digit| digit.wrapping_sub(b'0'))
}

fn why(line: &str) -> Why {
    let known = ended_of(line);
    let line = (known == Ended::Unknown).then(|| shown_line(line));
    Why { known, line }
}

/// What the model can take of these records. `is_last` is None if the log ends here for
/// good.
fn piece(mut records: Vec<(u64, Record)>, is_last: Option<bool>) -> Piece {
    let now = std::time::Instant::now();
    let is_none = |record: &(u64, Record)| inputs_of(record, |_| now, &mut Vec::new()).is_err();
    let bad = records.iter().position(is_none);
    if let Some(bad) = bad {
        records.truncate(bad);
    }
    let is_closing = |(_, record): &(u64, Record)| matches!(record, Record::SessionClosed { .. });
    let (mut closing, mut goes_on) = (None, false);
    if let Some(at) = records.iter().position(is_closing) {
        let mut behind = records.split_off(at).into_iter();
        closing = behind.next();
        goes_on = behind.next().is_some();
    }
    let stops = is_last.is_none() || bad.is_some() || goes_on;
    Piece {
        records,
        closing: closing.filter(|_| !stops),
        stops,
        is_last: is_last == Some(true),
    }
}

/// What a task of a set gave. A panic in it goes on here, as it would without a task.
pub(super) fn finished<T>(came: Result<T, tokio::task::JoinError>) -> T {
    match came {
        Ok(came) => came,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}
