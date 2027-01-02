//! What the model keeps of the helper's side.

use std::time::{Duration, Instant};

use reach_proto::limits::{IPC_DISCONNECT_TIMEOUT, IPC_REQUEST_TIMEOUT};
use zeroize::Zeroizing;

use super::log::SessionLog;
use super::{EndFailed, Listed, SessionName, SessionState};
use crate::screen::{CameFrom, SessionRow, StartScreen};

/// The most sessions that Start shows. The others are counted.
pub(crate) const SESSIONS_SHOWN: usize = 32;

/// How long a press on the list does nothing after its rows moved: it was meant for the
/// row that was there before.
pub(crate) const LIST_HOLDS_PRESSES: Duration = Duration::from_secs(1);

/// How long an order to end a session is waited for: as long as it has to be sent, and
/// then to be answered.
pub(crate) const END_ANSWERS_WITHIN: Duration =
    IPC_REQUEST_TIMEOUT.saturating_add(IPC_DISCONNECT_TIMEOUT);

/// How far something is that was entered at the helper's relay.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Step {
    /// The relay is being asked.
    Asked,
    /// It could not be asked, and the person decides what becomes of it.
    NotAsked,
    /// It is to be stored, once the disk has nothing else to answer.
    Waits {
        /// Whether the relay let it in.
        checked: bool,
    },
}

/// An address and token that were entered. The helper's task has them.
pub(crate) struct Entered {
    /// What the task knows them by.
    pub(crate) number: u64,
    pub(crate) has_token: bool,
    pub(crate) step: Step,
}

/// What the model keeps of the helper's relay, besides the screen.
#[derive(Default)]
pub(crate) struct OwnRelay {
    /// None once it is with the disk.
    pub(crate) entered: Option<Entered>,
    pub(crate) last_number: u64,
    /// Whether the disk has something from there to store, and whether that was checked.
    pub(crate) storing: Option<bool>,
    /// Whether another order of the disk may have put another relay in force while the
    /// person was there, and no screen has named it yet.
    pub(crate) changed: bool,
    /// Whether the last report of the helper's task had the disk asked to store.
    pub(crate) asks_now: bool,
    /// Whether the relay in force was checked. None if it was not entered there in this
    /// run.
    pub(crate) checked: Option<bool>,
    /// What to go back to from a Setup that was opened there: where that screen came
    /// from, and the address in its field.
    pub(crate) behind_setup: Option<(CameFrom, String)>,
}

/// What the model keeps of the session that is being prepared, started or looked at,
/// besides the screen. Nothing of an invite is here. The code is, until the approval is
/// decided; its type leaves it out of `Debug`.
#[derive(Default, Debug)]
pub(crate) struct OwnSession {
    /// What was typed for who is helped.
    pub(crate) person: String,
    /// What was typed for the helper's own name since "Connect" was pressed last. None
    /// if the field has the name that is kept.
    pub(crate) own_name: Option<String>,
    /// The start that is waited for.
    pub(crate) starts: Option<u64>,
    pub(crate) last_number: u64,
    /// What the helper's task was told last.
    pub(crate) in_view: Option<SessionName>,
    /// The verification code of the session on the screen.
    pub(crate) code: Option<Zeroizing<[u8; 6]>>,
    /// Whether the person has hidden it.
    pub(crate) is_hidden: bool,
}

impl OwnSession {
    pub(crate) fn forgets_the_code(&mut self) {
        self.code = None;
        self.is_hidden = false;
    }
}

/// A session that this run of the app started, or had in view. Until it is over the
/// window is not closed without a word of it.
struct Own {
    name: SessionName,
    /// When its code came, if this run started it.
    began: Option<Instant>,
    /// Whether a look for sessions found it.
    was_listed: bool,
    /// Whether one did not, before any did.
    was_missed: bool,
    log: SessionLog,
}

/// The session whose end is on the screen.
pub(crate) struct Over {
    pub(crate) name: SessionName,
    /// The last of it can come after the end.
    pub(crate) log: SessionLog,
    /// Whether no reason is known. One that comes still counts.
    pub(crate) is_unknown: bool,
    /// Whether it was gone before the decision was heard of, which then is the reason.
    pub(crate) is_undecided: bool,
}

/// The sessions in which this computer's agents help, and the relay for them.
#[derive(Default)]
pub(crate) struct Helping {
    /// By name, each once.
    listed: Vec<Listed>,
    /// Those that were told to end, and when. One that is not answered for does not stay.
    ending: Vec<(SessionName, Instant)>,
    /// Those of which Start says that they did not end, each once and as long as that is
    /// so.
    not_ended: Vec<(SessionName, EndFailed)>,
    /// Whether this run started a session or had one in view.
    had_one: bool,
    /// When the rows on Start came to stand somewhere else.
    moved_at: Option<Instant>,
    own: Vec<Own>,
    pub(crate) over: Option<Over>,
    pub(crate) relay: OwnRelay,
    pub(crate) session: OwnSession,
}

impl Helping {
    /// Takes what was found, in the place of what was there.
    pub(crate) fn found(&mut self, mut listed: Vec<Listed>) {
        listed.sort_by(|one, next| one.name.as_str().cmp(next.name.as_str()));
        listed.dedup_by_key(|one| one.name);
        let has = |name| listed.iter().any(|one| one.name == name);
        self.ending.retain(|(name, _)| has(*name));
        self.not_ended.retain(|(name, _)| has(*name));
        // A name is free again after its session, and the next one that has it is not
        // this one. The newest can have begun after this was looked for.
        let in_view = self.session.in_view;
        self.own.retain_mut(|own| {
            let (is_there, was_missed) = (has(own.name), own.was_missed);
            own.was_listed |= is_there;
            own.was_missed |= !is_there;
            is_there || in_view == Some(own.name) || !(own.was_listed || was_missed)
        });
        self.listed = listed;
    }

    /// Those that were found last, as if none of them answered.
    pub(crate) fn listed_as_silent(&self) -> Vec<Listed> {
        let silent = |one: &Listed| Listed {
            name: one.name,
            state: SessionState::Silent,
        };
        self.listed.iter().map(silent).collect()
    }

    /// Those that were told to end, and nobody has said that they have.
    pub(crate) fn told_to_end(&self) -> Vec<SessionName> {
        self.ending.iter().map(|(name, _)| *name).collect()
    }

    /// How this one was when it was last looked for.
    pub(crate) fn state_of(&self, name: SessionName) -> Option<SessionState> {
        let one = self.listed.iter().find(|one| one.name == name);
        one.map(|one| one.state)
    }

    /// This one was started here, and its code has just come.
    pub(crate) fn begins(&mut self, name: SessionName, now: Instant) {
        // Of sessions before it that had the name.
        self.ending.retain(|(one, _)| *one != name);
        self.not_ended.retain(|(one, _)| *one != name);
        self.own.retain(|own| own.name != name);
        self.had_one = true;
        self.own.push(Own {
            name,
            began: Some(now),
            was_listed: false,
            was_missed: false,
            log: SessionLog::default(),
        });
    }

    /// This one comes into view.
    pub(crate) fn is_seen(&mut self, name: SessionName) {
        self.had_one = true;
        if !self.is_of_this_run(name) {
            self.own.push(Own {
                name,
                began: None,
                // There is no other way to it.
                was_listed: true,
                was_missed: false,
                log: SessionLog::default(),
            });
        }
    }

    /// When the code of this one came, if this run of the app started it.
    pub(crate) fn began(&self, name: SessionName) -> Option<Instant> {
        self.own.iter().find(|own| own.name == name)?.began
    }

    /// Whether this run started it or had it in view, and it is not over.
    pub(crate) fn is_of_this_run(&self, name: SessionName) -> bool {
        self.own.iter().any(|own| own.name == name)
    }

    /// All of those, by name.
    pub(crate) fn of_this_run(&self) -> Vec<SessionName> {
        let mut names: Vec<_> = self.own.iter().map(|own| own.name).collect();
        names.sort_by(|one, next| one.as_str().cmp(next.as_str()));
        names
    }

    /// The log of a session of this run, or of the one whose end is on the screen.
    pub(crate) fn log_of(&self, name: SessionName) -> Option<&SessionLog> {
        let own = self.own.iter().find(|own| own.name == name);
        let over = || self.over.as_ref().filter(|over| over.name == name);
        own.map(|own| &own.log)
            .or_else(|| over().map(|over| &over.log))
    }

    pub(crate) fn log_mut(&mut self, name: SessionName) -> Option<&mut SessionLog> {
        let own = self.own.iter_mut().find(|own| own.name == name);
        let over = self.over.as_mut().filter(|over| over.name == name);
        own.map(|own| &mut own.log)
            .or(over.map(|over| &mut over.log))
    }

    /// Whether its end is on the screen.
    pub(crate) fn shows_the_end_of(&self, name: SessionName) -> bool {
        self.over.as_ref().is_some_and(|over| over.name == name)
    }

    /// This one has ended, and nothing of it stays but what is given.
    pub(crate) fn is_over(&mut self, name: SessionName) -> SessionLog {
        self.listed.retain(|one| one.name != name);
        self.ending.retain(|(one, _)| *one != name);
        self.not_ended.retain(|(one, _)| *one != name);
        let at = self.own.iter().position(|own| own.name == name);
        at.map_or_else(SessionLog::default, |at| self.own.swap_remove(at).log)
    }

    /// Nobody hears of any of them any more.
    pub(crate) fn lets_go_of_all(&mut self) {
        self.ending.clear();
        self.not_ended.clear();
        self.own.clear();
        self.over = None;
        self.session.starts = None;
        self.session.in_view = None;
        self.session.forgets_the_code();
    }

    /// The rows for Start, and how many more there are.
    pub(crate) fn rows(&self) -> (Vec<SessionRow>, u64) {
        let rows = self.listed.iter().take(SESSIONS_SHOWN);
        let rows = rows.map(|&Listed { name, state }| SessionRow {
            name,
            state,
            ending: self.ending.iter().any(|(one, _)| *one == name),
        });
        let more = self.listed.len().saturating_sub(SESSIONS_SHOWN);
        (rows.collect(), u64::try_from(more).unwrap_or(u64::MAX))
    }

    /// Brings the rows of this screen up to date, and says whether that changed it.
    pub(crate) fn show_on(&self, start: &mut StartScreen) -> bool {
        let (rows, more) = self.rows();
        let changed = start.sessions != rows || start.more != more;
        start.sessions = rows;
        start.more = more;
        changed
    }

    /// The rows stand somewhere else from now on.
    pub(crate) fn moved(&mut self, now: Instant) {
        self.moved_at = Some(now);
    }

    /// Whether the rows moved so recently that a press on one may be meant for another.
    pub(crate) fn holds_presses(&self, now: Instant) -> bool {
        self.moved_at
            .is_some_and(|at| now.saturating_duration_since(at) < LIST_HOLDS_PRESSES)
    }

    /// This one is told to end. False if it was already and that is not answered yet.
    pub(crate) fn ends(&mut self, name: SessionName, now: Instant) -> bool {
        let is_new = !self.ending.iter().any(|(one, _)| *one == name);
        if is_new {
            self.ending.push((name, now));
        }
        is_new
    }

    /// That was answered, in whichever way. False if nobody waited for it.
    pub(crate) fn does_not_end(&mut self, name: SessionName) -> bool {
        let before = self.ending.len();
        self.ending.retain(|(one, _)| *one != name);
        self.ending.len() != before
    }

    /// This one was told to end, and did not.
    pub(crate) fn could_not_end(&mut self, name: SessionName, why: EndFailed) {
        self.not_ended.retain(|(one, _)| *one != name);
        self.not_ended.push((name, why));
    }

    /// What Start says of those.
    pub(crate) fn who_did_not_end(&self) -> impl Iterator<Item = EndFailed> {
        self.not_ended.iter().map(|(_, why)| *why)
    }

    /// Whether any is told to end, and that is not answered yet.
    pub(crate) fn waits_for_an_end(&self) -> bool {
        !self.ending.is_empty()
    }

    /// Whether there was a session that anybody here knows of, or one can have come of a
    /// start.
    pub(crate) fn knows_of_any(&self) -> bool {
        self.had_one || !self.listed.is_empty() || self.session.starts.is_some()
    }

    /// Those of which nothing was heard in the time for it. They are not waited for any
    /// more.
    pub(crate) fn ends_that_are_late(&mut self, now: Instant) -> Vec<SessionName> {
        let is_late = |at: Instant| now.saturating_duration_since(at) >= END_ANSWERS_WITHIN;
        let late = self.ending.iter().filter(|(_, at)| is_late(*at));
        let late: Vec<_> = late.map(|(name, _)| *name).collect();
        self.ending.retain(|(_, at)| !is_late(*at));
        late
    }
}
