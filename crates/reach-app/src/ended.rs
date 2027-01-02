//! What the host person reads when a session or an attempt is over.
//!
//! Every sentence here has to be true in each case that leads to it: "Nobody has
//! access to this computer through reachshell any more." is what a person relies on.

use std::error::Error as _;
use std::path::Path;
use std::time::{Duration, Instant};

use reach_audit::{Exit, TransferResult};
use reach_host::{EndReason, HostError, SpendReason};
use reach_proto::transfer::{Direction, Failure};
use reach_text::{Shown, shown_line};

use crate::Text;
use crate::model::path;
use crate::screen::{EndedScreen, Summary, WorkCounts};

/// What was done here about an open request, or to end the host: by the person,
/// or by the watch over the window. A code that was sent is not in it: it is the
/// cause of [`SpendReason::WrongCode`] and of no other refusal.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Did {
    #[default]
    Nothing,
    Refused,
    Disconnected,
    /// The window did not draw what happens, or took nothing any more, and the
    /// host was told to disconnect for it.
    WindowCouldNotShow,
}

/// What was heard of one host that says how it ended.
#[derive(Default)]
pub(crate) struct Heard {
    /// The reason the host core gave for the end of the connection, and when.
    pub(crate) end: Option<(EndReason, Instant)>,
    pub(crate) spent: Option<SpendReason>,
    /// Whether the relay did not take the host, before there was a helper.
    pub(crate) relay_failed: bool,
    /// Whether no more is heard although the host did not say how it ended: some
    /// events may be lost.
    pub(crate) cut_off: bool,
    /// Why there is no audit log.
    pub(crate) no_log: Option<Shown>,
    pub(crate) did: Did,
    /// Whether the typed code was sent. A session can come of it from then on.
    pub(crate) code_sent: bool,
    /// Whether the person saw the invite, or a request that came of it.
    pub(crate) invite: bool,
    /// Whether a helper asked, on whatever screen. From then on the host core
    /// spends the invite as [`SpendReason::HostClosed`] only if its events are
    /// not taken.
    pub(crate) asked: bool,
    /// What the helper that asked calls itself.
    pub(crate) label: Shown,
    /// Set once a session became active, whatever screen was shown then.
    pub(crate) session: Option<Session>,
    pub(crate) counts: Counts,
}

/// The begin of a session.
pub(crate) struct Session {
    pub(crate) began: Instant,
    pub(crate) audit_log: Option<Shown>,
}

impl Heard {
    /// The session until its end, or until now; none if none became active.
    pub(crate) fn summary(&self, now: Instant) -> Option<Summary> {
        let session = self.session.as_ref()?;
        let until = self.end.map_or(now, |(_, at)| at);
        Some(Summary {
            label: self.label.clone(),
            duration: until.saturating_duration_since(session.began),
            commands: self.counts.commands,
            // What still runs at the end is stopped by it.
            stopped: self
                .counts
                .commands
                .saturating_sub(self.counts.by_themselves),
            sent: self.counts.sent,
            broken_off: self.counts.broken_off(),
            received: self.counts.received,
            audit_log: session.audit_log.clone(),
        })
    }

    /// Whether the host said how it ended, after which nothing is missing.
    pub(crate) fn has_ended(&self) -> bool {
        self.end.is_some() || self.spent.is_some() || self.relay_failed
    }

    /// The end of a host that did start. `time_over` is whether the time to
    /// answer had run out.
    ///
    /// Everything the screen says of the host is decided here, from what was
    /// heard, in this order. The lines about access and the warning of a host
    /// that is not closed are the model's, which knows whether it is.
    ///
    /// **Whether there was a session** ([`Was`]): yes if it was heard to become
    /// active. Not known if no more is heard, the code was sent and nothing said
    /// what came of it. No in every other case. A session is spoken of unless
    /// there was none: the heading that denies one would be the lie.
    ///
    /// **The summary** only for a session that was heard, and only if nothing of
    /// it can be missing.
    ///
    /// **Why**, the first that applies:
    ///
    /// 1. Without a session, a spend reason that names the cause: a wrong code,
    ///    too many failures, expiry, and a refusal, of which what was done here
    ///    says whose it was.
    /// 2. The end reason, if it names the cause: the helper, the connection,
    ///    events that nobody took, the audit log, and the two only a session has.
    /// 3. Without a session, a log that could not be made, if its end reason is
    ///    still to come.
    /// 4. Without a session, the spend reason of a host whose events nobody took,
    ///    if a helper had asked: only then does that reason name the cause.
    /// 5. What was done here to end the host: by the person, or by the watch over
    ///    the window.
    /// 6. What is left of the host core's words: a refusal that was heard as the
    ///    end of the connection only, and a host that closed without being told
    ///    to, which it does if nobody takes its events.
    /// 7. An error of the program.
    ///
    /// So a cause the host core names comes before what was done here, also if
    /// that was heard first. Whether it was told to end is what the host core
    /// looks at before the helper, the connection and a fault of the session. If
    /// it names one of those, that had ended the connection already. A log that
    /// could not be made or closed it names whatever else there was, and those
    /// sentences say no more than that.
    pub(crate) fn ended(&self, time_over: bool, now: Instant) -> EndedScreen {
        // One that lacks something would say too little of what was sent.
        let summary = self.summary(now).filter(|_| !self.cut_off);
        let session = self.session_was() != Was::No;
        let sentence = if session {
            self.why_the_session_ended()
        } else {
            self.why_there_was_none(time_over)
        };
        let detail = match sentence {
            Text::EndNoLog => self.no_log.iter().cloned().collect(),
            _ => Vec::new(),
        };
        EndedScreen {
            detail,
            ..EndedScreen::after(session, sentence, summary)
        }
    }

    fn session_was(&self) -> Was {
        if self.session.is_some() {
            Was::Yes
        // Only an event that is lost can hide one, it comes only of the code,
        // and not without its log.
        } else if self.cut_off && self.code_sent && self.no_log.is_none() {
            Was::NotKnown
        } else {
            Was::No
        }
    }

    fn why_the_session_ended(&self) -> Text {
        match self.end.map(|(reason, _)| reason) {
            Some(EndReason::HelperDisconnected) => Text::EndHelperEnded,
            Some(EndReason::ConnectionLost) => Text::EndConnectionLost,
            Some(EndReason::HostClosed) => Text::EndWindowCouldNotShow,
            Some(EndReason::AuditFailed) => Text::EndLogFailed,
            Some(EndReason::TooManyRefusals) => Text::EndTooManyRefusals,
            Some(EndReason::HelperStalled) => Text::EndHelperStalled,
            Some(EndReason::HostFailed) => Text::EndProgramError,
            Some(EndReason::HostDisconnected) => match self.did {
                Did::Disconnected => Text::EndYouDisconnected,
                Did::WindowCouldNotShow => Text::EndWindowCouldNotShow,
                Did::Nothing | Did::Refused => Text::EndDisconnectedHere,
            },
            None => match self.did {
                Did::Disconnected => Text::EndYouDisconnected,
                Did::WindowCouldNotShow => Text::EndWindowCouldNotShow,
                Did::Nothing | Did::Refused => Text::EndProgramError,
            },
        }
    }

    fn why_there_was_none(&self, time_over: bool) -> Text {
        match self.spent {
            Some(SpendReason::Denied) => return self.why_refused(time_over),
            Some(SpendReason::WrongCode) => return Text::SpentWrongCode,
            Some(SpendReason::TooManyFailures) => return Text::SpentTooManyFailures,
            Some(SpendReason::Expired) => return Text::SpentExpired,
            // They say no more than that the host is over.
            Some(SpendReason::SessionEnded | SpendReason::HostClosed) | None => {}
        }
        let end = self.end.map(|(reason, _)| reason);
        match end {
            Some(EndReason::HelperDisconnected) => return Text::SpentHelperLeft,
            Some(EndReason::ConnectionLost) => return Text::SpentConnectionLost,
            Some(EndReason::HostClosed) => return Text::SpentWindowCouldNotShow,
            // The end reason of a log that could not be made follows it, and can
            // be missing.
            Some(EndReason::AuditFailed) | None if self.no_log.is_some() => return Text::EndNoLog,
            Some(EndReason::AuditFailed) => return Text::SpentLogFailed,
            // Not without a session.
            Some(EndReason::TooManyRefusals | EndReason::HelperStalled | EndReason::HostFailed) => {
                return Text::EndProgramError;
            }
            // The host side, which is this program and the person at it.
            Some(EndReason::HostDisconnected) | None => {}
        }
        // Once a helper has asked, the host core says `HostClosed` only if its
        // events were not taken, whatever it was told besides.
        if end.is_none() && self.spent == Some(SpendReason::HostClosed) && self.asked {
            return Text::SpentWindowCouldNotShow;
        }
        // Known here. Before a helper has asked, a host that is told to end says
        // `HostClosed` too, so that word names no cause then.
        match self.did {
            Did::Disconnected => return self.you_disconnected(),
            Did::WindowCouldNotShow => return Text::SpentWindowCouldNotShow,
            Did::Refused | Did::Nothing => {}
        }
        match (end, self.spent) {
            (_, None) if self.did == Did::Refused => Text::SpentYouRefused,
            // The word that says which refusal it was is missing: it can have
            // been a wrong code, so nothing is said of the time.
            (Some(_), None) => Text::SpentRefused,
            // Not told to end, it closes only because nobody takes its events.
            (None, Some(SpendReason::HostClosed)) => Text::SpentWindowCouldNotShow,
            // A refusal is spent as one, and nothing else is known.
            _ => Text::EndProgramError,
        }
    }

    /// The host core does not say why. What was done here is the reason only if it
    /// was done, and a cause that is not known is never called the person's.
    fn why_refused(&self, time_over: bool) -> Text {
        match self.did {
            Did::Refused => Text::SpentYouRefused,
            Did::Disconnected => self.you_disconnected(),
            Did::WindowCouldNotShow => Text::SpentWindowCouldNotShow,
            Did::Nothing if time_over => Text::SpentNotAnswered,
            Did::Nothing => Text::SpentRefused,
        }
    }

    /// Without a session. An invite that was never on the screen is not spoken
    /// of.
    fn you_disconnected(&self) -> Text {
        if self.invite {
            Text::SpentYouDisconnected
        } else {
            Text::EndYouDisconnected
        }
    }
}

/// Whether a session became active.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Was {
    Yes,
    No,
    /// The event that would say so can be among those that are lost.
    NotKnown,
}

/// Whether content of a file from this computer may have left it, although its
/// transfer failed.
///
/// The size has every block that left, so at 0 nothing had. Two failures come
/// while content is on its way, and count all the same: the screen rather says
/// too much than rely on that.
pub(crate) fn may_have_left(failure: Failure, size: u64) -> bool {
    size > 0 || matches!(failure, Failure::Mismatch | Failure::Stalled)
}

/// What the summary counts beside what the live view does.
#[derive(Default)]
pub(crate) struct Counts {
    commands: u64,
    /// Commands that ended, and those of them that did so by themselves.
    ended: u64,
    by_themselves: u64,
    sent: u64,
    /// Files whose sending failed when some of it may have left.
    broken_off: u64,
    received: u64,
    /// The transfers that are running. The host core bounds them, and for a log whoever
    /// reads it.
    running: Vec<(u64, Direction)>,
}

impl Counts {
    pub(crate) fn command_began(&mut self) {
        self.commands = self.commands.saturating_add(1);
    }

    pub(crate) fn command_ended(&mut self, exit: &Exit) {
        self.ended = self.ended.saturating_add(1);
        if matches!(exit, Exit::Code(_)) {
            self.by_themselves = self.by_themselves.saturating_add(1);
        }
    }

    pub(crate) fn transfer_began(&mut self, seq: u64, direction: Direction) {
        self.running.push((seq, direction));
    }

    pub(crate) fn transfers_that_run(&self) -> usize {
        self.running.len()
    }

    /// The same for a helper, who sees the files from the other side. A command that runs
    /// was stopped only if the session is over.
    pub(crate) fn of_work(&self, lasted: Duration, is_over: bool) -> WorkCounts {
        let ended = if is_over { self.commands } else { self.ended };
        WorkCounts {
            lasted,
            commands: self.commands,
            stopped: ended.saturating_sub(self.by_themselves),
            files_to_other: self.received,
            files_from_other: self.sent,
        }
    }

    /// The end of a transfer names its number and not its way, and the helper
    /// chooses the numbers. If two under one number go both ways, a whole file
    /// counts as sent and a failed one as broken off: nothing that may have left
    /// this computer is left out. A file that replaced another was sent only if none under
    /// that number came here, where the host core replaces. A helper's own computer has
    /// files that one from the host replaces.
    pub(crate) fn transfer_ended(&mut self, seq: u64, result: &TransferResult, size: u64) {
        let going = |way| self.running.iter().position(|one| *one == (seq, way));
        let from_here = going(Direction::FromHost);
        let to_here = going(Direction::ToHost);
        let Some(at) = to_here.or(from_here) else {
            return;
        };
        self.running.remove(at);
        match result {
            TransferResult::Failed(failure) => {
                if from_here.is_some() && may_have_left(*failure, size) {
                    self.broken_off = self.broken_off.saturating_add(1);
                }
            }
            TransferResult::Done if from_here.is_some() => self.sent = self.sent.saturating_add(1),
            TransferResult::Replaced if to_here.is_none() => {
                self.sent = self.sent.saturating_add(1);
            }
            TransferResult::Done | TransferResult::Replaced => {
                self.received = self.received.saturating_add(1);
            }
        }
    }

    /// The files that went over whole, either way. The live view shows this number, so
    /// that it says what the summary does.
    pub(crate) fn whole_files(&self) -> u64 {
        self.sent.saturating_add(self.received)
    }

    /// With those that never said how they ended: it is not known how far they
    /// got.
    fn broken_off(&self) -> u64 {
        let running = self.running.iter();
        let from_here = running.filter(|(_, way)| *way == Direction::FromHost);
        self.broken_off
            .saturating_add(u64::try_from(from_here.count()).unwrap_or(u64::MAX))
    }
}

impl EndedScreen {
    /// The end of a host that is over.
    fn new(sentence: Text, summary: Option<Summary>) -> Self {
        Self::after(summary.is_some(), sentence, summary)
    }

    /// The same, where a session can be spoken of without a summary.
    fn after(session: bool, sentence: Text, summary: Option<Summary>) -> Self {
        Self {
            heading: if session {
                Text::EndedHeading
            } else {
                Text::NoSessionHeading
            },
            sentence,
            reason: None,
            detail: Vec::new(),
            access: Some(nobody(session)),
            summary,
            no_other_invite: None,
            offers_settings: false,
            folder: None,
            folder_copied: false,
        }
    }

    /// The relay will not take the host. `why` is the sentence for its error.
    /// Not from [`Heard`]: there is no helper then and nothing else to weigh, and
    /// the error has a sentence of its own.
    pub(crate) fn relay_failed(why: Text) -> Self {
        if why == Text::RelayRefusedAccess {
            return Self {
                offers_settings: true,
                ..Self::new(why, None)
            };
        }
        Self {
            reason: Some(why),
            ..Self::new(Text::RelayNotReached, None)
        }
    }

    /// The app has failed, nothing is held of any host, and a session in which this computer
    /// helps is or was there. The heading speaks of none: whether it goes on is not known,
    /// and that there was none is not so.
    ///
    /// "Nobody had access" is true only if no host was ever started in this run. With
    /// `had_host` one was, of which nothing is known any more: a later start, which failed,
    /// took its place. It can have let somebody in, and is closed: nobody has access.
    pub(crate) fn beside_sessions(sentence: Text, had_host: bool) -> Self {
        Self {
            heading: Text::Title,
            access: Some(nobody(had_host)),
            ..Self::new(sentence, None)
        }
    }

    /// Not from [`Heard`]: there is no host, so nothing was heard of one.
    pub(crate) fn start_failed(error: &HostError, log_folder: &Path) -> Self {
        let (sentence, detail) = match error {
            HostError::AuditDir(error) => {
                // The host core puts the folder before the words of the system.
                let named = error.to_string();
                let folder = format!("{}: ", log_folder.display());
                let rows = match named.strip_prefix(&folder) {
                    Some(said) => vec![path(log_folder), shown_line(said)],
                    None => vec![shown_line(&named)],
                };
                (Text::StartAuditDir, rows)
            }
            HostError::Runner(error) => {
                // Without the English words the error has for itself.
                let said = error
                    .source()
                    .map_or_else(|| error.to_string(), ToString::to_string);
                (Text::StartRunner, vec![shown_line(&said)])
            }
            HostError::Randomness => (Text::StartRandomness, Vec::new()),
            // Of a connection, which there is none of yet.
            HostError::AuthTimedOut | HostError::Connection(_) => {
                (Text::EndProgramError, Vec::new())
            }
        };
        Self {
            detail,
            ..Self::new(sentence, None)
        }
    }

    /// The host was waited for and is not closed. Whatever was said before, it
    /// is not known now that nobody has access.
    pub(crate) fn not_closed(self) -> Self {
        Self {
            heading: Text::NotClosedHeading,
            access: None,
            no_other_invite: self.no_other_invite,
            folder: self.folder,
            ..Self::new(Text::NotClosedInTime, self.summary)
        }
    }

    /// The host is only now told to end.
    pub(crate) fn not_known_closed(self) -> Self {
        Self {
            access: None,
            ..self
        }
    }

    /// A session became active although this screen was up already. What it said
    /// of an end without one is taken back.
    ///
    /// Of a host that was not closed in time only the summary is new. The host core
    /// does send a session then: the code was sent, the person disconnected, and
    /// making the log took longer than a host is waited for.
    ///
    /// Any other is not made from [`Heard`]. It was made of an end or of a report
    /// nobody expected, and the host core sends no session after either: the words
    /// that were heard contradict each other, and the order there would choose one
    /// of them as the reason.
    pub(crate) fn session_began(self, summary: Option<Summary>) -> Self {
        if self.heading == Text::NotClosedHeading {
            return Self { summary, ..self };
        }
        Self {
            access: None,
            no_other_invite: self.no_other_invite,
            folder: self.folder,
            ..Self::new(Text::EndProgramError, summary)
        }
    }

    /// The host is closed. After [`not_closed`](Self::not_closed) that changes
    /// nothing: its sentence asks the person to look for themselves, and the line
    /// about access would say that they need not.
    pub(crate) fn closed(self) -> Self {
        if self.heading == Text::NotClosedHeading {
            return self;
        }
        Self {
            access: Some(nobody(self.heading == Text::EndedHeading)),
            ..self
        }
    }
}

/// The line about access once the host is over.
fn nobody(session: bool) -> Text {
    if session {
        Text::NobodyHasAccess
    } else {
        Text::NobodyHadAccess
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::time::Duration;

    use reach_host::{ConnectorError, HostEvent, RunError, Trouble};
    use reach_proto::limits::{APPROVAL_TIMEOUT, EVENT_SEND_TIMEOUT};
    use reach_text::shown_label;

    use super::*;
    use crate::model::tests::{
        active, at_approval, at_invite, at_live, at_start, connecting, drawn_live, invite_ready,
        live, offer, on_every_screen, only_disconnects, request, secs, sending, spent, starting,
        ticks, type_digits,
    };
    use crate::screen::Screen;
    use crate::{Action, App, Control, Effect, Report};

    fn ended(app: &App) -> &EndedScreen {
        match app.screen() {
            Screen::Ended(ended) => ended,
            other => panic!("not the end: {other:?}"),
        }
    }

    fn session_ended(reason: EndReason) -> HostEvent {
        HostEvent::SessionEnded { reason }
    }

    fn closed(in_time: bool) -> Report {
        Report::HostClosed { in_time }
    }

    /// The two events of an end, in the order of the host core; the screen waits
    /// for the second.
    fn finish(app: &mut App, end: EndReason, why: SpendReason, now: Instant) {
        app.event(session_ended(end), now);
        assert!(!matches!(app.screen(), Screen::Ended(_)));
        app.event(spent(why), now);
    }

    fn refused(app: &mut App, why: SpendReason, now: Instant) {
        finish(app, EndReason::HostDisconnected, why, now);
    }

    fn assert_no_session(app: &App, sentence: Text) {
        let ended = ended(app);
        assert_eq!(ended.sentence, sentence);
        assert_eq!(ended.heading, Text::NoSessionHeading);
        assert_eq!(ended.access, Some(Text::NobodyHadAccess));
        assert!(ended.summary.is_none());
    }

    fn rows(ended: &EndedScreen) -> Vec<&str> {
        ended.detail.iter().map(Shown::as_str).collect()
    }

    // Without a session.

    #[test]
    fn a_wrong_code_is_not_you_disconnected() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        app.event(session_ended(EndReason::HostDisconnected), now);
        assert!(!matches!(app.screen(), Screen::Ended(_)));
        app.event(spent(SpendReason::WrongCode), now);
        assert_no_session(&app, Text::SpentWrongCode);
    }

    #[test]
    fn deny_says_you_refused() {
        let now = Instant::now();
        let mut app = at_approval(now);
        app.action(Action::Deny, now);
        // Pressed again it disconnects, and the refusal was first.
        app.action(Action::Deny, now);
        refused(&mut app, SpendReason::Denied, now);
        assert_no_session(&app, Text::SpentYouRefused);
    }

    #[test]
    fn disconnect_while_asked_says_you_disconnected() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        let effects = app.action(Action::Deny, now);
        assert!(matches!(effects[..], [Effect::Disconnect]), "{effects:?}");
        refused(&mut app, SpendReason::Denied, now);
        assert_no_session(&app, Text::SpentYouDisconnected);
    }

    #[test]
    fn no_answer_says_not_answered_in_time() {
        let now = Instant::now();
        let mut app = at_approval(now);
        let over = now + APPROVAL_TIMEOUT;
        app.tick(over);
        refused(&mut app, SpendReason::Denied, over);
        assert_no_session(&app, Text::SpentNotAnswered);
    }

    /// The host core's time began before the request arrived here, so it is over
    /// there while a little is left on this screen.
    #[test]
    fn the_time_can_be_over_a_little_before_it_is_here() {
        let now = Instant::now();
        let slack = now + APPROVAL_TIMEOUT.saturating_sub(EVENT_SEND_TIMEOUT);
        for (at, sentence) in [
            (slack, Text::SpentNotAnswered),
            (slack - Duration::from_millis(1), Text::SpentRefused),
        ] {
            let mut app = at_approval(now);
            refused(&mut app, SpendReason::Denied, at);
            assert_no_session(&app, sentence);
        }
    }

    /// A code that was sent is no cause of a refusal that is not a wrong code.
    #[test]
    fn a_code_sent_too_late_says_not_answered_in_time() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        let last = now + APPROVAL_TIMEOUT - Duration::from_millis(1);
        let effects = app.action(Action::Allow, last);
        assert!(matches!(effects[..], [Effect::Decide(_)]), "{effects:?}");
        refused(&mut app, SpendReason::Denied, last);
        assert_no_session(&app, Text::SpentNotAnswered);
    }

    #[test]
    fn what_is_pressed_after_the_time_ran_out_refused_nothing() {
        let now = Instant::now();
        let over = now + APPROVAL_TIMEOUT;
        for presses in [1, 2] {
            let mut app = at_approval(now);
            for _ in 0..presses {
                assert_eq!(app.action(Action::Deny, over).len(), 1);
            }
            refused(&mut app, SpendReason::Denied, over);
            assert_no_session(&app, Text::SpentNotAnswered);
        }
    }

    /// Between the two events the button is still there.
    #[test]
    fn what_is_pressed_after_the_request_was_withdrawn_refused_nothing() {
        let now = Instant::now();
        let mut app = at_approval(now);
        app.event(session_ended(EndReason::HostDisconnected), now);
        assert!(matches!(
            app.action(Action::Deny, now)[..],
            [Effect::Disconnect]
        ));
        // Judged by when the request ended, not by when the invite was spent.
        app.event(spent(SpendReason::Denied), now + APPROVAL_TIMEOUT);
        assert_no_session(&app, Text::SpentRefused);
    }

    #[test]
    fn a_refusal_nobody_here_caused_says_refused() {
        let now = Instant::now();
        let mut app = at_approval(now);
        refused(&mut app, SpendReason::Denied, now);
        assert_no_session(&app, Text::SpentRefused);
    }

    #[test]
    fn what_was_done_about_one_request_is_not_said_of_the_next() {
        let now = Instant::now();
        let mut app = at_approval(now);
        app.action(Action::Deny, now);
        app.event(request("ben"), now);
        refused(&mut app, SpendReason::Denied, now);
        assert_no_session(&app, Text::SpentRefused);
    }

    #[test]
    fn too_many_failures() {
        let now = Instant::now();
        let mut app = at_invite(now);
        app.event(spent(SpendReason::TooManyFailures), now);
        assert_no_session(&app, Text::SpentTooManyFailures);
    }

    #[test]
    fn expiry() {
        let now = Instant::now();
        let mut app = at_invite(now);
        app.event(spent(SpendReason::Expired), now + secs(900));
        assert_no_session(&app, Text::SpentExpired);
    }

    /// Whatever was answered: the code can be on its way when the helper goes.
    #[test]
    fn a_helper_who_leaves_while_asked_ended_no_session() {
        let now = Instant::now();
        for (end, sentence) in [
            (EndReason::HelperDisconnected, Text::SpentHelperLeft),
            (EndReason::ConnectionLost, Text::SpentConnectionLost),
        ] {
            for answer in [None, Some(Action::Allow), Some(Action::Deny)] {
                let mut app = at_approval(now);
                type_digits(&mut app, "123456", now);
                if let Some(answer) = answer {
                    app.action(answer, now);
                }
                finish(&mut app, end, SpendReason::SessionEnded, now);
                assert_no_session(&app, sentence);
            }
        }
    }

    #[test]
    fn a_window_that_takes_nothing_before_a_session_ended_none() {
        let now = Instant::now();
        // The request was never taken; the begin of the session was not.
        for mut app in [at_invite(now), at_approval(now)] {
            let end = EndReason::HostClosed;
            finish(&mut app, end, SpendReason::HostClosed, now);
            assert_no_session(&app, Text::SpentWindowCouldNotShow);
        }
        // The invite was not taken, or nothing after it.
        let mut app = at_invite(now);
        app.event(spent(SpendReason::HostClosed), now);
        assert_no_session(&app, Text::SpentWindowCouldNotShow);
        let mut app = connecting(now);
        app.event(spent(SpendReason::HostClosed), now);
        app.report(closed(true), now);
        assert_no_session(&app, Text::SpentWindowCouldNotShow);
    }

    #[test]
    fn audit_failed_after_unavailable_says_no_log_with_the_reason_on_its_row() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        let reason = "No space left\u{1b}[2J".to_owned();
        app.event(HostEvent::AuditLogUnavailable { reason }, now);
        let end = EndReason::AuditFailed;
        finish(&mut app, end, SpendReason::SessionEnded, now);
        assert_no_session(&app, Text::EndNoLog);
        assert_eq!(rows(ended(&app)), ["No space left\u{fffd}[2J"]);
    }

    /// The window did not take that the session is active, or that there is no
    /// log.
    #[test]
    fn audit_failed_without_a_session_and_without_a_reason() {
        let now = Instant::now();
        for why in [SpendReason::HostClosed, SpendReason::SessionEnded] {
            let mut app = at_approval(now);
            finish(&mut app, EndReason::AuditFailed, why, now);
            assert_no_session(&app, Text::SpentLogFailed);
            assert!(ended(&app).detail.is_empty());
        }
    }

    #[test]
    fn a_relay_that_refuses_access_offers_settings() {
        let now = Instant::now();
        let mut app = connecting(now);
        let error = ConnectorError::Unauthorized;
        app.event(HostEvent::RelayFailed { error }, now);
        assert!(ended(&app).offers_settings);
        // The last event and the close change nothing.
        app.event(spent(SpendReason::HostClosed), now);
        app.report(closed(true), now);
        assert_no_session(&app, Text::RelayRefusedAccess);
        assert_eq!(ended(&app).reason, None);
        assert!(ended(&app).offers_settings);
    }

    #[test]
    fn other_relay_failure_names_its_kind() {
        let now = Instant::now();
        let away = ConnectorError::Unavailable(Trouble::NoAnswer, "words".into());
        for (error, reason) in [
            (away, Text::TroubleNoAnswer),
            (ConnectorError::Conflict, Text::RelayConflict),
            (ConnectorError::Closed, Text::RelayClosed),
        ] {
            let mut app = connecting(now);
            app.event(HostEvent::RelayFailed { error }, now);
            app.event(spent(SpendReason::HostClosed), now);
            assert_no_session(&app, Text::RelayNotReached);
            assert_eq!(ended(&app).reason, Some(reason));
            assert!(!ended(&app).offers_settings);
        }
    }

    #[test]
    fn cancel_returns_to_start_without_an_end_screen() {
        let now = Instant::now();
        let mut app = at_invite(now);
        app.action(Action::Cancel, now);
        app.event(spent(SpendReason::HostClosed), now);
        app.report(closed(true), now);
        assert!(matches!(app.screen(), Screen::Start(_)));
    }

    #[test]
    fn start_failures_have_their_sentences() {
        let now = Instant::now();
        let other = |text: &str| io::Error::other(text.to_owned());
        let runner = |error| HostError::Runner(error);
        for (error, sentence, detail) in [
            // The folder of `start()`, as the host core puts it before the words.
            (
                HostError::AuditDir(other("/logs: denied\u{202e}")),
                Text::StartAuditDir,
                vec!["/logs", "denied\u{fffd}"],
            ),
            // Another folder than is known here: nothing is said of ours.
            (
                HostError::AuditDir(other("/other: denied")),
                Text::StartAuditDir,
                vec!["/other: denied"],
            ),
            (
                runner(RunError::CommandFiles(other("/run: denied"))),
                Text::StartRunner,
                vec!["/run: denied"],
            ),
            (
                runner(RunError::Closed),
                Text::StartRunner,
                vec!["the session has ended"],
            ),
            (HostError::Randomness, Text::StartRandomness, vec![]),
            // No start fails with it.
            (HostError::AuthTimedOut, Text::EndProgramError, vec![]),
        ] {
            let mut app = starting(now);
            app.report(Report::StartFailed(error), now);
            assert_no_session(&app, sentence);
            assert_eq!(rows(ended(&app)), detail);
            assert_eq!(offer(&app, Control::NewInvite), Some(true));
        }
    }

    // After a session.

    #[test]
    fn a_session_ends_with_its_reason_and_its_summary() {
        let now = Instant::now();
        let over = SpendReason::SessionEnded;
        for (end, why, sentence) in [
            (EndReason::HostDisconnected, over, Text::EndYouDisconnected),
            (EndReason::HelperDisconnected, over, Text::EndHelperEnded),
            (EndReason::ConnectionLost, over, Text::EndConnectionLost),
            (EndReason::HelperStalled, over, Text::EndHelperStalled),
            (EndReason::TooManyRefusals, over, Text::EndTooManyRefusals),
            (EndReason::HostFailed, over, Text::EndProgramError),
            (EndReason::AuditFailed, over, Text::EndLogFailed),
            (
                EndReason::HostClosed,
                SpendReason::HostClosed,
                Text::EndWindowCouldNotShow,
            ),
        ] {
            let mut app = at_live(now);
            if end == EndReason::HostDisconnected {
                app.action(Action::Disconnect, now);
            }
            command(&mut app, 1, Some(Exit::Code(1)), now);
            command(&mut app, 2, Some(Exit::TimedOut), now);
            command(&mut app, 3, Some(Exit::Killed), now);
            // Still running at the end, which stops it.
            command(&mut app, 4, None, now);
            let whole = TransferResult::Done;
            transfer(&mut app, 5, Direction::FromHost, whole.clone(), now);
            transfer(&mut app, 6, Direction::ToHost, whole, now);
            transfer(
                &mut app,
                7,
                Direction::ToHost,
                TransferResult::Replaced,
                now,
            );
            let failed = TransferResult::Failed(Failure::Io);
            transfer(&mut app, 8, Direction::FromHost, failed, now);
            app.event(session_ended(end), now + secs(252));
            assert!(matches!(app.screen(), Screen::Live(_)));
            // What the end itself takes is no part of the session.
            app.event(spent(why), now + secs(255));
            let ended = ended(&app);
            assert_eq!(ended.sentence, sentence);
            assert_eq!(ended.heading, Text::EndedHeading);
            assert_eq!(ended.access, Some(Text::NobodyHasAccess));
            assert_eq!(
                ended.summary,
                Some(Summary {
                    label: shown_label("anna"),
                    duration: secs(252),
                    commands: 4,
                    stopped: 3,
                    sent: 1,
                    broken_off: 1,
                    received: 2,
                    audit_log: Some(shown_line("/logs/one.jsonl")),
                })
            );
        }
    }

    /// The bar above the rows and the end say the same: a transfer counts once it is
    /// whole, whichever way it went. One that failed has its row.
    #[test]
    fn the_live_view_counts_the_files_that_the_summary_does() {
        let now = Instant::now();
        let mut app = at_live(now);
        let failed = || TransferResult::Failed(Failure::Io);
        let mut seq = 0;
        for (way, result, files) in [
            (Direction::FromHost, TransferResult::Done, 1),
            (Direction::ToHost, TransferResult::Done, 2),
            (Direction::ToHost, TransferResult::Replaced, 3),
            (Direction::ToHost, failed(), 3),
            (Direction::FromHost, failed(), 3),
        ] {
            seq += 1;
            let before = live(&app).files;
            app.event(began(seq, way), now);
            assert_eq!(live(&app).files, before, "it is on its way");
            app.event(finished(seq, result), now);
            assert_eq!(live(&app).files, files);
        }
        // The end of one that never began.
        app.event(finished(99, TransferResult::Done), now);
        assert_eq!(live(&app).files, 3);
        app.event(session_ended(EndReason::HelperDisconnected), now);
        app.event(spent(SpendReason::SessionEnded), now);
        let summary = ended(&app).summary.as_ref().unwrap();
        assert_eq!((summary.sent, summary.received), (1, 2));
    }

    fn command(app: &mut App, seq: u64, exit: Option<Exit>, now: Instant) {
        let shell = reach_proto::exec::Shell::Bash;
        let text = "ls".into();
        app.event(HostEvent::CommandStarted { seq, shell, text }, now);
        if let Some(exit) = exit {
            let output_skipped = 0;
            app.event(
                HostEvent::CommandFinished {
                    seq,
                    exit,
                    output_skipped,
                },
                now,
            );
        }
    }

    fn began(seq: u64, direction: Direction) -> HostEvent {
        HostEvent::TransferStarted {
            seq,
            direction,
            path: "/a".into(),
            size: None,
            force: false,
        }
    }

    fn finished(seq: u64, result: TransferResult) -> HostEvent {
        finished_after(seq, result, 1)
    }

    fn finished_after(seq: u64, result: TransferResult, size: u64) -> HostEvent {
        HostEvent::TransferFinished {
            seq,
            result,
            size,
            sha256: "00".into(),
        }
    }

    fn transfer(app: &mut App, seq: u64, way: Direction, result: TransferResult, now: Instant) {
        app.event(began(seq, way), now);
        app.event(finished(seq, result), now);
    }

    /// The helper chooses the numbers. Two transfers under one must not make a
    /// file that left this computer one that came.
    #[test]
    fn a_file_that_was_sent_is_never_counted_as_received() {
        let now = Instant::now();
        let failed = || TransferResult::Failed(Failure::Io);
        let (from, to) = (Direction::FromHost, Direction::ToHost);
        for (ways, results, counts) in [
            ([from, to], [failed(), TransferResult::Done], (1, 0)),
            ([to, from], [failed(), TransferResult::Done], (1, 0)),
            ([to, from], [TransferResult::Done, failed()], (1, 0)),
            // Only a file that came replaces one.
            (
                [from, to],
                [TransferResult::Replaced, TransferResult::Done],
                (1, 1),
            ),
        ] {
            let mut app = at_live(now);
            for way in ways {
                app.event(began(1, way), now);
            }
            for result in results {
                app.event(finished(1, result), now);
            }
            let (end, why) = (EndReason::HelperDisconnected, SpendReason::SessionEnded);
            finish(&mut app, end, why, now);
            let summary = ended(&app).summary.as_ref().unwrap();
            assert_eq!((summary.sent, summary.received), counts);
        }
    }

    /// A helper that breaks off can have the whole file. One that was cut short
    /// or stood still counts also at a size of 0, to be on the safe side.
    #[test]
    fn what_may_have_left_is_never_left_out() {
        let now = Instant::now();
        let (from, to) = (Direction::FromHost, Direction::ToHost);
        for (way, end, broken_off) in [
            (from, Some((Failure::Overrun, 1 << 20)), 1),
            (from, Some((Failure::Io, 1)), 1),
            (from, Some((Failure::Mismatch, 0)), 1),
            (from, Some((Failure::Stalled, 0)), 1),
            // Not known how far it got.
            (from, None, 1),
            // Nothing was read of it.
            (from, Some((Failure::NotFound, 0)), 0),
            (from, Some((Failure::Denied, 0)), 0),
            (to, Some((Failure::Mismatch, 1)), 0),
            (to, None, 0),
        ] {
            let mut app = at_live(now);
            app.event(began(1, way), now);
            if let Some((failure, size)) = end {
                let result = TransferResult::Failed(failure);
                app.event(finished_after(1, result, size), now);
            }
            let (end, why) = (EndReason::HelperDisconnected, SpendReason::SessionEnded);
            finish(&mut app, end, why, now);
            let summary = ended(&app).summary.as_ref().unwrap();
            assert_eq!((summary.sent, summary.received), (0, 0));
            assert_eq!(summary.broken_off, broken_off, "{way:?} {end:?}");
        }
    }

    /// A signal, or the program itself.
    #[test]
    fn a_disconnect_nobody_pressed_is_not_called_yours() {
        let now = Instant::now();
        let (end, why) = (EndReason::HostDisconnected, SpendReason::SessionEnded);
        let mut app = at_live(now);
        finish(&mut app, end, why, now);
        assert_eq!(ended(&app).sentence, Text::EndDisconnectedHere);
        // Nor one that was pressed when it was over.
        let mut app = at_live(now);
        app.event(session_ended(end), now);
        app.action(Action::Disconnect, now);
        app.event(spent(why), now);
        assert_eq!(ended(&app).sentence, Text::EndDisconnectedHere);
    }

    // A window that could not show what happens.

    #[test]
    fn a_session_the_watch_ended_says_so() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        // Files move, and what may have left is told.
        app.event(sending(1), now);
        let late = now + secs(10);
        only_disconnects(&ticks(&mut app, now, late));
        refused(&mut app, SpendReason::SessionEnded, late);
        let shown = ended(&app);
        assert_eq!(shown.sentence, Text::EndWindowCouldNotShow);
        assert_eq!(shown.access, Some(Text::NobodyHasAccess));
        assert_eq!(shown.summary.as_ref().unwrap().broken_off, 1);
        // The last words can be missing.
        let mut app = drawn_live(now);
        app.window_is_full(now);
        app.report(closed(true), now);
        assert_eq!(ended(&app).sentence, Text::EndWindowCouldNotShow);
    }

    #[test]
    fn a_request_the_watch_ended_says_that_no_session_began() {
        let now = Instant::now();
        for (answer, end, why) in [
            (None, None, SpendReason::HostClosed),
            (None, None, SpendReason::Denied),
            // The code was right, and the session had not begun yet.
            (
                Some(Action::Allow),
                Some(EndReason::HostDisconnected),
                SpendReason::SessionEnded,
            ),
        ] {
            let mut app = at_approval(now);
            type_digits(&mut app, "123456", now);
            if let Some(answer) = answer {
                app.action(answer, now);
            }
            only_disconnects(&app.window_is_full(now));
            if let Some(end) = end {
                app.event(session_ended(end), now);
            }
            app.event(spent(why), now);
            assert_no_session(&app, Text::SpentWindowCouldNotShow);
        }
        // Also when the time to answer had run out here, and no word came yet.
        let mut app = at_approval(now);
        only_disconnects(&app.window_is_full(now + APPROVAL_TIMEOUT));
        assert_eq!(ended(&app).sentence, Text::SpentWindowCouldNotShow);
    }

    /// What came first is the cause, also if it is heard of only later.
    #[test]
    fn the_watch_is_not_blamed_for_what_ended_it_before() {
        let now = Instant::now();
        let mut app = at_approval(now);
        app.action(Action::Deny, now);
        only_disconnects(&app.window_is_full(now));
        assert_eq!(ended(&app).sentence, Text::SpentYouRefused);
        app.event(spent(SpendReason::Denied), now);
        app.report(closed(true), now);
        assert_no_session(&app, Text::SpentYouRefused);

        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        app.window_is_full(now);
        app.report(Report::FolderShown(Err("why".to_owned())), now);
        app.event(session_ended(EndReason::HostDisconnected), now);
        app.event(spent(SpendReason::WrongCode), now);
        assert_no_session(&app, Text::SpentWrongCode);
        // The sentence is another, and what the person asked for stays.
        assert!(ended(&app).folder.is_some());

        let mut app = drawn_live(now);
        app.event(session_ended(EndReason::HelperDisconnected), now);
        app.window_is_full(now);
        app.event(spent(SpendReason::SessionEnded), now);
        assert_eq!(ended(&app).sentence, Text::EndHelperEnded);

        let mut app = drawn_live(now);
        app.action(Action::Disconnect, now);
        ticks(&mut app, now, now + secs(29));
        refused(&mut app, SpendReason::SessionEnded, now);
        assert_eq!(ended(&app).sentence, Text::EndYouDisconnected);
    }

    /// The watch put up the end screen, and what ended the host is heard after it.
    /// That is on the screen at once, whether the last word comes or not.
    #[test]
    fn a_cause_that_is_heard_after_the_watch_is_told_without_a_last_word() {
        let now = Instant::now();
        for (end, without, with) in [
            (
                EndReason::HelperDisconnected,
                Text::SpentHelperLeft,
                Text::EndHelperEnded,
            ),
            (
                EndReason::ConnectionLost,
                Text::SpentConnectionLost,
                Text::EndConnectionLost,
            ),
        ] {
            for base in [at_approval, allowed] {
                let mut app = base(now);
                only_disconnects(&app.window_is_full(now));
                assert_eq!(ended(&app).sentence, Text::SpentWindowCouldNotShow);
                app.report(Report::FolderShown(Err("why".to_owned())), now);
                app.event(session_ended(end), now);
                assert_eq!(says(&app), none(without));
                // The host is not known to be over.
                assert_eq!(ended(&app).access, None);
                assert!(ended(&app).folder.is_some());
                app.report(closed(true), now);
                assert_no_session(&app, without);
            }

            let mut app = allowed(now);
            only_disconnects(&app.window_is_full(now));
            app.event(active(), now);
            app.event(session_ended(end), now);
            assert_eq!(says(&app), one(with, true));
            assert_eq!(ended(&app).access, None);
            app.report(closed(true), now);
            assert_eq!(says(&app), one(with, true));
        }

        let mut app = allowed(now);
        only_disconnects(&app.window_is_full(now));
        let reason = "No space left".to_owned();
        app.event(HostEvent::AuditLogUnavailable { reason }, now);
        assert_eq!(ended(&app).access, None);
        app.report(closed(true), now);
        assert_no_session(&app, Text::EndNoLog);
        assert_eq!(rows(ended(&app)), ["No space left"]);
    }

    /// The same where something else than the watch was the first cause known
    /// here: the screen it put up came before the last word all the same.
    #[test]
    fn a_full_window_after_another_cause_keeps_no_last_word_from_the_screen() {
        let now = Instant::now();
        let mut app = at_approval(now);
        app.action(Action::Deny, now);
        only_disconnects(&app.window_is_full(now));
        assert_eq!(ended(&app).sentence, Text::SpentYouRefused);
        app.event(session_ended(EndReason::HelperDisconnected), now);
        assert_eq!(says(&app), none(Text::SpentHelperLeft));
        assert_eq!(ended(&app).access, None);
        app.event(spent(SpendReason::SessionEnded), now);
        assert_no_session(&app, Text::SpentHelperLeft);

        let mut app = allowed(now);
        app.event(session_ended(EndReason::HostDisconnected), now);
        only_disconnects(&app.window_is_full(now));
        assert_eq!(ended(&app).sentence, Text::SpentRefused);
        app.event(spent(SpendReason::WrongCode), now);
        assert_no_session(&app, Text::SpentWrongCode);
    }

    #[test]
    fn a_full_channel_after_the_relay_failed_changes_no_sentence() {
        let now = Instant::now();
        // Also after a host whose end screen the watch did put up.
        let mut second = at_invite(now);
        only_disconnects(&second.window_is_full(now));
        second.event(spent(SpendReason::HostClosed), now);
        second.report(closed(true), now);
        second.action(Action::NewInvite, now);
        second.event(invite_ready(), now);
        for mut app in [at_invite(now), second] {
            let error = ConnectorError::Unauthorized;
            app.event(HostEvent::RelayFailed { error }, now);
            only_disconnects(&app.window_is_full(now));
            app.event(session_ended(EndReason::HostDisconnected), now);
            app.event(spent(SpendReason::HostClosed), now);
            app.report(closed(true), now);
            assert_no_session(&app, Text::RelayRefusedAccess);
        }
    }

    /// The code was right, and the begin of the session was on its way.
    #[test]
    fn a_session_that_begins_after_the_watch_ended_it_is_told() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        app.window_is_full(now);
        app.event(active(), now);
        assert_eq!(ended(&app).sentence, Text::EndWindowCouldNotShow);
        assert_eq!(ended(&app).heading, Text::EndedHeading);
        assert_eq!(ended(&app).access, None);
        // Not closed in time: a last event takes nothing back.
        app.report(closed(false), now);
        app.event(spent(SpendReason::SessionEnded), now);
        assert_eq!(ended(&app).sentence, Text::NotClosedInTime);
        assert_eq!(ended(&app).access, None);
        assert!(ended(&app).summary.is_some());
    }

    /// The host core puts this in place of the reason there was.
    #[test]
    fn a_log_that_failed_is_not_called_the_reason() {
        for text in [Text::EndLogFailed, Text::SpentLogFailed] {
            let english = text.in_language(crate::Language::En);
            assert!(!english.contains("because"), "{english}");
            let german = text.in_language(crate::Language::De);
            assert!(!german.contains("weil"), "{german}");
        }
    }

    /// After a stray report the host goes on for a moment, and its session can
    /// begin then.
    #[test]
    fn a_session_that_begins_behind_the_end_screen_is_told() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        app.report(closed(true), now);
        assert_eq!(ended(&app).heading, Text::NoSessionHeading);
        app.event(active(), now + secs(1));
        assert_eq!(ended(&app).heading, Text::EndedHeading);
        assert_eq!(ended(&app).access, None);
        command(&mut app, 1, None, now + secs(2));
        app.event(began(2, Direction::FromHost), now + secs(2));
        app.event(finished(2, TransferResult::Done), now + secs(2));
        app.event(session_ended(EndReason::HostDisconnected), now + secs(3));
        app.event(spent(SpendReason::SessionEnded), now + secs(4));
        assert_eq!(ended(&app).access, None);
        app.report(closed(true), now + secs(5));
        let ended = ended(&app);
        assert_eq!(ended.heading, Text::EndedHeading);
        assert_eq!(ended.sentence, Text::EndProgramError);
        assert_eq!(ended.access, Some(Text::NobodyHasAccess));
        assert_eq!(
            ended.summary,
            Some(Summary {
                label: shown_label("anna"),
                duration: secs(2),
                commands: 1,
                stopped: 1,
                sent: 1,
                broken_off: 0,
                received: 0,
                audit_log: Some(shown_line("/logs/one.jsonl")),
            })
        );
    }

    /// The first begin counts, for the time and for the log.
    #[test]
    fn a_session_that_begins_twice_began_the_first_time() {
        let now = Instant::now();
        let again = || HostEvent::SessionActive {
            audit_log: Some("/logs/two.jsonl".into()),
        };
        let mut app = at_live(now);
        app.event(again(), now + secs(10));
        let (end, why) = (EndReason::HelperDisconnected, SpendReason::SessionEnded);
        finish(&mut app, end, why, now + secs(30));
        let screen = ended(&app).clone();
        let summary = screen.summary.as_ref().unwrap();
        assert_eq!(summary.duration, secs(30));
        assert_eq!(summary.audit_log, Some(shown_line("/logs/one.jsonl")));

        // What the end screen says of the session is not taken back.
        app.event(again(), now + secs(40));
        let after = ended(&app);
        assert_eq!(after.sentence, Text::EndHelperEnded);
        assert_eq!(after.access, Some(Text::NobodyHasAccess));
        assert_eq!(after.summary, screen.summary);
    }

    /// Nothing that was said of an end without one is left standing.
    #[test]
    fn a_session_after_any_end_screen_takes_its_claims_back() {
        let now = Instant::now();
        let mut refused_first = at_approval(now);
        refused(&mut refused_first, SpendReason::Denied, now);
        refused_first.report(closed(true), now);
        let mut late = at_approval(now);
        late.action(Action::Deny, now);
        late.action(Action::Deny, now);
        late.report(closed(false), now);
        for (mut app, sentence, heading) in [
            (refused_first, Text::EndProgramError, Text::EndedHeading),
            (late, Text::NotClosedInTime, Text::NotClosedHeading),
        ] {
            app.event(active(), now);
            let ended = ended(&app);
            assert_eq!(ended.sentence, sentence);
            assert_eq!(ended.heading, heading);
            assert_eq!(ended.access, None);
            assert!(ended.summary.is_some());
        }
    }

    /// Of the two last events one can be missing. What it would have said is not
    /// guessed.
    #[test]
    fn a_last_word_that_is_missing_is_not_made_up() {
        let now = Instant::now();
        // This spend reason is no refusal.
        for why in [SpendReason::SessionEnded, SpendReason::HostClosed] {
            for end in [None, Some(EndReason::HostDisconnected)] {
                let mut app = at_approval(now);
                app.action(Action::Deny, now);
                if let Some(end) = end {
                    app.event(session_ended(end), now);
                }
                app.event(spent(why), now);
                let sentence = match (why, end) {
                    (SpendReason::HostClosed, None) => Text::SpentWindowCouldNotShow,
                    _ => Text::EndProgramError,
                };
                assert_no_session(&app, sentence);
            }
        }
        // It may have been a wrong code.
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        let at = now + APPROVAL_TIMEOUT - secs(3);
        app.action(Action::Allow, at);
        app.event(session_ended(EndReason::HostDisconnected), at);
        app.report(closed(true), at);
        assert_eq!(ended(&app).sentence, Text::SpentRefused);
    }

    /// The host ends as told, whichever it is told first.
    #[test]
    fn a_session_that_begins_after_a_disconnect_is_a_session() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        app.action(Action::Deny, now);
        app.event(active(), now);
        assert!(live(&app).disconnecting);
        let end = EndReason::HostDisconnected;
        finish(&mut app, end, SpendReason::SessionEnded, now);
        assert_eq!(ended(&app).sentence, Text::EndYouDisconnected);
        assert!(ended(&app).summary.is_some());
    }

    #[test]
    fn nothing_of_the_host_before_is_told_of_the_next() {
        let now = Instant::now();
        let mut app = at_live(now);
        command(&mut app, 1, Some(Exit::Code(0)), now);
        let reason = "old".to_owned();
        app.event(HostEvent::AuditLogUnavailable { reason }, now);
        app.action(Action::Disconnect, now);
        let end = EndReason::HostDisconnected;
        finish(&mut app, end, SpendReason::SessionEnded, now);
        app.report(closed(true), now);
        app.action(Action::NewInvite, now);
        app.event(invite_ready(), now);
        app.event(request("ben"), now);
        app.event(active(), now);
        command(&mut app, 1, None, now);
        let end = EndReason::AuditFailed;
        finish(&mut app, end, SpendReason::SessionEnded, now);
        let ended = ended(&app);
        assert_eq!(ended.sentence, Text::EndLogFailed);
        assert!(ended.detail.is_empty());
        let summary = ended.summary.as_ref().unwrap();
        assert_eq!((summary.commands, summary.stopped), (1, 1));
    }

    // What is not known.

    /// Nothing on the screen says that nobody has access, before or after.
    #[test]
    fn not_closed_in_time_says_so() {
        let now = Instant::now();
        let mut cancelled = at_invite(now);
        cancelled.action(Action::Cancel, now);
        let mut asked = at_approval(now);
        asked.action(Action::Deny, now);
        asked.action(Action::Deny, now);
        let mut disconnected = at_live(now);
        disconnected.action(Action::Disconnect, now);
        let mut over = at_live(now);
        let end = EndReason::HelperDisconnected;
        finish(&mut over, end, SpendReason::SessionEnded, now);
        let mut failed = connecting(now);
        let error = ConnectorError::Unauthorized;
        failed.event(HostEvent::RelayFailed { error }, now);
        for (mut app, session) in [
            (cancelled, false),
            (asked, false),
            (disconnected, true),
            (over, true),
            (failed, false),
        ] {
            // The second is of a host that is closed after all.
            for in_time in [false, true] {
                app.report(closed(in_time), now);
                let ended = ended(&app);
                assert_eq!(ended.sentence, Text::NotClosedInTime);
                assert_eq!(ended.heading, Text::NotClosedHeading);
                assert_eq!(ended.access, None);
                assert_eq!(ended.reason, None);
                assert!(ended.detail.is_empty() && !ended.offers_settings);
                assert_eq!(ended.summary.is_some(), session);
                assert_eq!(offer(&app, Control::NewInvite), Some(in_time));
            }
        }
    }

    /// Until the answer to the disconnect it is not known that nobody has
    /// access.
    #[test]
    fn an_unexpected_close_claims_nothing_until_it_is_confirmed() {
        let now = Instant::now();
        for (mut app, access) in [
            (starting(now), Text::NobodyHadAccess),
            (at_approval(now), Text::NobodyHadAccess),
            (at_live(now), Text::NobodyHasAccess),
        ] {
            app.report(closed(true), now);
            assert_eq!(ended(&app).sentence, Text::EndProgramError);
            assert_eq!(ended(&app).access, None);
            app.report(closed(true), now);
            assert_eq!(ended(&app).sentence, Text::EndProgramError);
            assert_eq!(ended(&app).access, Some(access));
        }
    }

    /// The last events can be missing: the host core waits for them only so long.
    #[test]
    fn a_disconnect_without_a_last_word_is_still_yours() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.action(Action::Disconnect, now);
        app.report(closed(true), now);
        assert_eq!(ended(&app).sentence, Text::EndYouDisconnected);
        assert_eq!(ended(&app).access, Some(Text::NobodyHasAccess));
        let mut app = at_approval(now);
        app.action(Action::Deny, now);
        app.action(Action::Deny, now);
        app.report(closed(true), now);
        assert_no_session(&app, Text::SpentYouRefused);
    }

    /// The host core gives neither without a session. A sentence that speaks of
    /// one would be untrue.
    #[test]
    fn an_end_that_cannot_be_is_an_error_of_the_program() {
        let now = Instant::now();
        for end in [
            EndReason::TooManyRefusals,
            EndReason::HelperStalled,
            EndReason::HostFailed,
        ] {
            let mut app = at_approval(now);
            finish(&mut app, end, SpendReason::SessionEnded, now);
            assert_no_session(&app, Text::EndProgramError);
        }
    }

    #[test]
    fn an_end_without_an_active_session_has_no_summary_and_says_so() {
        let now = Instant::now();
        let (end, why) = (EndReason::HelperDisconnected, SpendReason::SessionEnded);
        let mut app = at_approval(now);
        finish(&mut app, end, why, now);
        assert_no_session(&app, Text::SpentHelperLeft);
        let mut app = at_approval(now);
        app.event(active(), now);
        finish(&mut app, end, why, now);
        assert_eq!(ended(&app).heading, Text::EndedHeading);
        assert_eq!(ended(&app).access, Some(Text::NobodyHasAccess));
        assert!(ended(&app).summary.is_some());
    }

    #[test]
    fn new_invite_is_offered_and_starts_a_host() {
        let now = Instant::now();
        let mut app = at_live(now);
        let (end, why) = (EndReason::HelperDisconnected, SpendReason::SessionEnded);
        finish(&mut app, end, why, now);
        assert_eq!(offer(&app, Control::NewInvite), Some(false));
        app.report(closed(true), now);
        assert_eq!(offer(&app, Control::NewInvite), Some(true));
        let effects = app.action(Action::NewInvite, now);
        assert!(matches!(effects[..], [Effect::StartHost]), "{effects:?}");
        assert!(matches!(app.screen(), Screen::Starting));
    }

    #[test]
    fn a_folder_that_could_not_be_shown_is_named() {
        let now = Instant::now();
        let folder = |app: &App| match app.screen() {
            Screen::Live(live) => live.folder.clone(),
            Screen::Ended(ended) => ended.folder.clone(),
            other => panic!("{other:?}"),
        };
        let failed = || Report::FolderShown(Err("denied\u{202e}".into()));
        let assert_named = |app: &App| {
            let note = folder(app).unwrap();
            assert_eq!(note.sentence, Text::FolderNotShown);
            let rows: Vec<_> = note.rows.iter().map(Shown::as_str).collect();
            assert_eq!(rows, ["/logs", "denied\u{fffd}"]);
        };
        let mut app = at_live(now);
        let before = app.revision();
        app.report(Report::FolderShown(Ok(())), now);
        assert!(folder(&app).is_none());
        assert_eq!(app.revision(), before);
        app.report(failed(), now);
        assert_named(&app);
        // It is still wanted when the session ends, and until the folder shows.
        let (end, why) = (EndReason::HelperDisconnected, SpendReason::SessionEnded);
        finish(&mut app, end, why, now);
        assert_named(&app);
        app.report(closed(false), now);
        assert_named(&app);
        app.report(Report::FolderShown(Ok(())), now);
        assert!(folder(&app).is_none());
        app.report(failed(), now);
        assert_named(&app);
    }

    /// Once a helper has asked, the host core spends the invite as closed only if
    /// its events were not taken; a disconnect is spent as a refusal.
    #[test]
    fn events_nobody_took_are_not_called_your_disconnect() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        only_disconnects(&app.action(Action::Deny, now));
        app.event(spent(SpendReason::HostClosed), now);
        assert_no_session(&app, Text::SpentWindowCouldNotShow);
    }

    // What a failed driver leaves of a cause that was known.

    /// Why "New invite" is disabled stands beside the cause and takes the place of
    /// none of it, also where the cause has a second sentence or rows.
    #[test]
    fn a_failed_driver_adds_why_there_is_no_other_invite() {
        let now = Instant::now();
        let mut relay = at_invite(now);
        let error = ConnectorError::Conflict;
        relay.event(HostEvent::RelayFailed { error }, now);
        let mut no_log = allowed(now);
        let reason = "No space left".to_owned();
        no_log.event(HostEvent::AuditLogUnavailable { reason }, now);
        finish(
            &mut no_log,
            EndReason::AuditFailed,
            SpendReason::SessionEnded,
            now,
        );
        let mut late = at_live(now);
        late.action(Action::Disconnect, now);
        late.report(closed(false), now);
        for mut app in [relay, no_log, late] {
            let cause = |app: &App| {
                let ended = ended(app);
                format!("{:?}", (ended.sentence, ended.reason, &ended.detail))
            };
            let before = cause(&app);
            assert_eq!(ended(&app).no_other_invite, None);
            let revision = app.revision();
            app.driver_has_failed(now);
            assert!(app.revision() > revision);
            assert_eq!(ended(&app).no_other_invite, Some(Text::NoOtherInvite));
            assert_eq!(cause(&app), before);
            // Nothing comes after a failure. If a session did, the line stays.
            app.event(active(), now);
            assert_eq!(ended(&app).no_other_invite, Some(Text::NoOtherInvite));
        }
    }

    /// The watch told a host to end whose helper had left already, and the driver
    /// fails before the last word of the host core. The screen of the watch was
    /// made before the reason was heard, so it is made again.
    #[test]
    fn a_failed_driver_does_not_leave_the_watch_blamed_for_another_cause() {
        let now = Instant::now();
        for (end, without, with) in [
            (
                EndReason::HelperDisconnected,
                Text::SpentHelperLeft,
                Text::EndHelperEnded,
            ),
            (
                EndReason::ConnectionLost,
                Text::SpentConnectionLost,
                Text::EndConnectionLost,
            ),
            (
                EndReason::AuditFailed,
                Text::SpentLogFailed,
                Text::EndLogFailed,
            ),
        ] {
            let mut app = allowed(now);
            only_disconnects(&app.window_is_full(now));
            app.event(session_ended(end), now);
            app.driver_has_failed(now);
            assert_eq!(ended(&app).access, None);
            app.report(closed(true), now);
            assert_no_session(&app, without);

            let mut app = allowed(now);
            only_disconnects(&app.window_is_full(now));
            app.event(active(), now);
            app.event(session_ended(end), now);
            app.driver_has_failed(now);
            assert_eq!(ended(&app).access, None);
            app.report(closed(true), now);
            assert_eq!(says(&app), one(with, true));
            assert_eq!(ended(&app).access, Some(Text::NobodyHasAccess));
        }
    }

    /// With the last word heard the screen of the watch was made again already, and
    /// says that nobody had access. A failure after that takes nothing back.
    #[test]
    fn a_failed_driver_leaves_the_screen_the_last_word_made() {
        let now = Instant::now();
        let mut app = at_approval(now);
        only_disconnects(&app.window_is_full(now));
        app.event(session_ended(EndReason::HelperDisconnected), now);
        app.event(spent(SpendReason::SessionEnded), now);
        assert_no_session(&app, Text::SpentHelperLeft);
        app.driver_has_failed(now);
        assert_no_session(&app, Text::SpentHelperLeft);
    }

    /// A host that is told to end before a helper signed in says that it closed,
    /// as one does whose events nobody takes. Who told it is known here.
    #[test]
    fn a_cancel_is_not_blamed_on_the_window_when_the_driver_fails() {
        let now = Instant::now();
        for closes_first in [false, true] {
            let mut app = at_invite(now);
            app.action(Action::Cancel, now);
            app.event(spent(SpendReason::HostClosed), now);
            if closes_first {
                app.report(closed(true), now);
            }
            app.driver_has_failed(now);
            app.report(closed(true), now);
            assert_no_session(&app, Text::SpentYouDisconnected);
        }
    }

    /// The host core says that the session does not become active. That is no
    /// less known for the end reason that would have followed.
    #[test]
    fn a_log_that_could_not_be_made_is_the_reason_when_the_driver_fails() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        let reason = "No space left".to_owned();
        app.event(HostEvent::AuditLogUnavailable { reason }, now);
        app.driver_has_failed(now);
        assert_eq!(ended(&app).access, None);
        app.report(closed(true), now);
        assert_no_session(&app, Text::EndNoLog);
        assert_eq!(rows(ended(&app)), ["No space left"]);
    }

    /// Nothing the host core does: it says that the session is active before it
    /// looks at whether it was told to end. If that word is not heard, the invite
    /// is spent as by a session, and what ended the host was done here.
    #[test]
    fn a_disconnect_before_the_session_began_is_yours() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        only_disconnects(&app.action(Action::Deny, now));
        refused(&mut app, SpendReason::SessionEnded, now);
        assert_no_session(&app, Text::SpentYouDisconnected);
    }

    /// Cancelled before an invite was on the screen: there is none to speak of.
    /// One that was shown cannot be used again, and the screen says so.
    #[test]
    fn an_invite_nobody_saw_is_not_spoken_of() {
        let now = Instant::now();
        for (mut app, sentence) in [
            (starting(now), Text::EndYouDisconnected),
            (connecting(now), Text::EndYouDisconnected),
            (at_invite(now), Text::SpentYouDisconnected),
        ] {
            app.action(Action::Cancel, now);
            app.driver_has_failed(now);
            app.report(closed(true), now);
            assert_no_session(&app, sentence);
        }
        // A request came of an invite, whether that was seen here or not.
        let mut app = starting(now);
        app.event(request("anna"), now);
        app.action(Action::ClickInWindow, now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        only_disconnects(&app.action(Action::Deny, now));
        refused(&mut app, SpendReason::Denied, now);
        assert_no_session(&app, Text::SpentYouDisconnected);
    }

    // The table of ends: every kind of end, with the driver failing before,
    // between and after what is heard of it.

    /// What the driver brings of one host, in the order it happens.
    enum Step {
        /// Made anew for each app: an event is no copy.
        Said(Box<dyn Fn() -> HostEvent>),
        Does(Action),
        /// The window takes nothing any more.
        Full,
        StartFailed,
        Closed,
    }

    /// What an end screen says. The line about access follows from the heading.
    #[derive(Clone, Copy, PartialEq, Debug)]
    struct Says {
        heading: Text,
        sentence: Text,
        summary: bool,
    }

    /// No session took place.
    fn none(sentence: Text) -> Says {
        Says {
            heading: Text::NoSessionHeading,
            sentence,
            summary: false,
        }
    }

    /// A session is spoken of, with its counts or without.
    fn one(sentence: Text, summary: bool) -> Says {
        Says {
            heading: Text::EndedHeading,
            sentence,
            summary,
        }
    }

    fn says(app: &App) -> Says {
        let ended = ended(app);
        Says {
            heading: ended.heading,
            sentence: ended.sentence,
            summary: ended.summary.is_some(),
        }
    }

    /// Where the app is before the steps of a kind of end.
    type Base = fn(Instant) -> App;

    /// One kind of end: where the app is, what happens then, and what the screen
    /// says if the driver fails after none, one, two of the steps and so on.
    struct Kind {
        name: &'static str,
        base: Base,
        /// How long after the base the steps and the failure come.
        after: Duration,
        steps: Vec<Step>,
        cells: Vec<Says>,
    }

    fn kind(name: &'static str, base: Base, steps: Vec<Step>, cells: &[Says]) -> Kind {
        assert_eq!(cells.len(), steps.len() + 1, "{name}");
        Kind {
            name,
            base,
            after: Duration::ZERO,
            steps,
            cells: cells.to_vec(),
        }
    }

    /// The code was typed and sent: a session can come of it.
    fn allowed(now: Instant) -> App {
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        app
    }

    fn said(event: impl Fn() -> HostEvent + 'static) -> Step {
        Step::Said(Box::new(event))
    }

    fn the_end_of(end: EndReason, why: SpendReason) -> Vec<Step> {
        vec![said(move || session_ended(end)), said(move || spent(why))]
    }

    fn every_kind_of_end() -> Vec<Kind> {
        use Step::{Closed, Does, Full, StartFailed};
        let error = none(Text::EndProgramError);
        // A session there was, or can have been, and nothing of how it ended.
        let unknown = one(Text::EndProgramError, false);
        let ended = |reason| said(move || session_ended(reason));
        let spend = |why| said(move || spent(why));
        let over = SpendReason::SessionEnded;
        let by_host = EndReason::HostDisconnected;
        let no_log = || {
            said(|| HostEvent::AuditLogUnavailable {
                reason: "why".to_owned(),
            })
        };
        let relay = |refuses: bool| {
            said(move || HostEvent::RelayFailed {
                error: if refuses {
                    ConnectorError::Unauthorized
                } else {
                    ConnectorError::Conflict
                },
            })
        };
        let mut kinds = vec![
            // Nothing was heard of an end.
            kind("nothing, at the start", at_start, vec![], &[error]),
            kind("nothing, starting", starting, vec![], &[error]),
            kind("nothing, connecting", connecting, vec![], &[error]),
            kind("nothing, at the invite", at_invite, vec![], &[error]),
            kind("nothing, asked", at_approval, vec![], &[error]),
            kind("nothing, the code sent", allowed, vec![], &[unknown]),
            kind("nothing, in a session", at_live, vec![], &[unknown]),
            kind(
                "the start failed",
                starting,
                vec![StartFailed],
                &[error, none(Text::StartRandomness)],
            ),
            // The helper, or the way to it.
            kind(
                "the helper left while asked",
                at_approval,
                the_end_of(EndReason::HelperDisconnected, over),
                &[
                    error,
                    none(Text::SpentHelperLeft),
                    none(Text::SpentHelperLeft),
                ],
            ),
            kind(
                "the helper left with the code on its way",
                allowed,
                the_end_of(EndReason::HelperDisconnected, over),
                &[
                    unknown,
                    none(Text::SpentHelperLeft),
                    none(Text::SpentHelperLeft),
                ],
            ),
            kind(
                "the connection was lost while asked",
                at_approval,
                the_end_of(EndReason::ConnectionLost, over),
                &[
                    error,
                    none(Text::SpentConnectionLost),
                    none(Text::SpentConnectionLost),
                ],
            ),
            // The answer.
            kind(
                "a wrong code",
                allowed,
                the_end_of(by_host, SpendReason::WrongCode),
                &[
                    unknown,
                    none(Text::SpentRefused),
                    none(Text::SpentWrongCode),
                ],
            ),
            kind(
                "denied",
                at_approval,
                vec![
                    Does(Action::Deny),
                    ended(by_host),
                    spend(SpendReason::Denied),
                ],
                &[
                    error,
                    none(Text::SpentYouRefused),
                    none(Text::SpentYouRefused),
                    none(Text::SpentYouRefused),
                ],
            ),
            kind(
                "denied, then disconnected",
                at_approval,
                vec![
                    Does(Action::Deny),
                    Does(Action::Deny),
                    ended(by_host),
                    spend(SpendReason::Denied),
                ],
                &[
                    error,
                    none(Text::SpentYouRefused),
                    none(Text::SpentYouRefused),
                    none(Text::SpentYouRefused),
                    none(Text::SpentYouRefused),
                ],
            ),
            kind(
                "refused by nobody here",
                at_approval,
                the_end_of(by_host, SpendReason::Denied),
                &[error, none(Text::SpentRefused), none(Text::SpentRefused)],
            ),
            Kind {
                after: APPROVAL_TIMEOUT,
                ..kind(
                    "not answered in time",
                    at_approval,
                    the_end_of(by_host, SpendReason::Denied),
                    &[
                        error,
                        none(Text::SpentRefused),
                        none(Text::SpentNotAnswered),
                    ],
                )
            },
            kind(
                "expired",
                at_invite,
                vec![spend(SpendReason::Expired)],
                &[error, none(Text::SpentExpired)],
            ),
            kind(
                "too many failures",
                at_invite,
                vec![spend(SpendReason::TooManyFailures)],
                &[error, none(Text::SpentTooManyFailures)],
            ),
            // The relay.
            kind(
                "the relay refused access",
                connecting,
                vec![relay(true), spend(SpendReason::HostClosed)],
                &[
                    error,
                    none(Text::RelayRefusedAccess),
                    none(Text::RelayRefusedAccess),
                ],
            ),
            kind(
                "the relay did not take the host",
                at_invite,
                vec![relay(false), spend(SpendReason::HostClosed)],
                &[
                    error,
                    none(Text::RelayNotReached),
                    none(Text::RelayNotReached),
                ],
            ),
            // A window that could not show what happens.
            kind(
                "the watch, at the invite",
                at_invite,
                vec![Full, spend(SpendReason::HostClosed)],
                &[
                    error,
                    none(Text::SpentWindowCouldNotShow),
                    none(Text::SpentWindowCouldNotShow),
                ],
            ),
            kind(
                "the watch, while asked",
                at_approval,
                vec![Full, ended(by_host), spend(SpendReason::Denied)],
                &[
                    error,
                    none(Text::SpentWindowCouldNotShow),
                    none(Text::SpentWindowCouldNotShow),
                    none(Text::SpentWindowCouldNotShow),
                ],
            ),
            // The host core looks at the answer before it looks at whether it
            // was told to end, or the other way round.
            kind(
                "the watch, before the code was looked at",
                allowed,
                vec![Full, ended(by_host), spend(SpendReason::Denied)],
                &[
                    unknown,
                    one(Text::EndWindowCouldNotShow, false),
                    none(Text::SpentWindowCouldNotShow),
                    none(Text::SpentWindowCouldNotShow),
                ],
            ),
            kind(
                "the watch, with the right code on its way",
                allowed,
                vec![Full, said(active), ended(by_host), spend(over)],
                &[
                    unknown,
                    one(Text::EndWindowCouldNotShow, false),
                    one(Text::EndWindowCouldNotShow, false),
                    one(Text::EndWindowCouldNotShow, true),
                    one(Text::EndWindowCouldNotShow, true),
                ],
            ),
            // The watch first, and then the host core names another cause.
            kind(
                "the watch, and no log for the session",
                allowed,
                vec![Full, no_log(), ended(EndReason::AuditFailed), spend(over)],
                &[
                    unknown,
                    one(Text::EndWindowCouldNotShow, false),
                    none(Text::EndNoLog),
                    none(Text::EndNoLog),
                    none(Text::EndNoLog),
                ],
            ),
            kind(
                "the watch, a wrong code",
                allowed,
                vec![Full, ended(by_host), spend(SpendReason::WrongCode)],
                &[
                    unknown,
                    one(Text::EndWindowCouldNotShow, false),
                    none(Text::SpentWindowCouldNotShow),
                    none(Text::SpentWrongCode),
                ],
            ),
            kind(
                "denied, then the watch, and the helper had left",
                at_approval,
                vec![
                    Does(Action::Deny),
                    Full,
                    ended(EndReason::HelperDisconnected),
                    spend(over),
                ],
                &[
                    error,
                    none(Text::SpentYouRefused),
                    none(Text::SpentYouRefused),
                    none(Text::SpentHelperLeft),
                    none(Text::SpentHelperLeft),
                ],
            ),
            kind(
                "a wrong code, and the watch before the last word",
                allowed,
                vec![ended(by_host), Full, spend(SpendReason::WrongCode)],
                &[
                    unknown,
                    none(Text::SpentRefused),
                    none(Text::SpentRefused),
                    none(Text::SpentWrongCode),
                ],
            ),
            kind(
                "the watch, in a session",
                drawn_live,
                vec![Full, ended(by_host), spend(over)],
                &[
                    unknown,
                    one(Text::EndWindowCouldNotShow, false),
                    one(Text::EndWindowCouldNotShow, true),
                    one(Text::EndWindowCouldNotShow, true),
                ],
            ),
            kind(
                "events nobody took, at the invite",
                at_invite,
                vec![spend(SpendReason::HostClosed)],
                &[error, none(Text::SpentWindowCouldNotShow)],
            ),
            kind(
                "events nobody took, while asked",
                at_approval,
                the_end_of(EndReason::HostClosed, SpendReason::HostClosed),
                &[
                    error,
                    none(Text::SpentWindowCouldNotShow),
                    none(Text::SpentWindowCouldNotShow),
                ],
            ),
            // The audit log.
            kind(
                "no log for the session",
                allowed,
                vec![no_log(), ended(EndReason::AuditFailed), spend(over)],
                &[
                    unknown,
                    none(Text::EndNoLog),
                    none(Text::EndNoLog),
                    none(Text::EndNoLog),
                ],
            ),
            kind(
                "the log failed and the window did not take why",
                at_approval,
                the_end_of(EndReason::AuditFailed, over),
                &[
                    error,
                    none(Text::SpentLogFailed),
                    none(Text::SpentLogFailed),
                ],
            ),
            // The person.
            kind(
                "disconnected in a session",
                at_live,
                vec![Does(Action::Disconnect), ended(by_host), spend(over)],
                &[
                    unknown,
                    one(Text::EndYouDisconnected, false),
                    one(Text::EndYouDisconnected, true),
                    one(Text::EndYouDisconnected, true),
                ],
            ),
            kind(
                "disconnected with the code on its way",
                allowed,
                vec![
                    Does(Action::Deny),
                    ended(by_host),
                    spend(SpendReason::Denied),
                ],
                &[
                    unknown,
                    one(Text::EndYouDisconnected, false),
                    none(Text::SpentYouDisconnected),
                    none(Text::SpentYouDisconnected),
                ],
            ),
            kind(
                "disconnected with the right code on its way",
                allowed,
                vec![
                    Does(Action::Deny),
                    said(active),
                    ended(by_host),
                    spend(over),
                ],
                &[
                    unknown,
                    one(Text::EndYouDisconnected, false),
                    one(Text::EndYouDisconnected, false),
                    one(Text::EndYouDisconnected, true),
                    one(Text::EndYouDisconnected, true),
                ],
            ),
            // After a request the host core says this only if nobody took its
            // events, whatever was pressed.
            kind(
                "disconnected, and events nobody took",
                allowed,
                vec![Does(Action::Deny), spend(SpendReason::HostClosed)],
                &[
                    unknown,
                    one(Text::EndYouDisconnected, false),
                    none(Text::SpentWindowCouldNotShow),
                ],
            ),
            kind(
                "cancelled, a helper asked, and events nobody took",
                at_invite,
                vec![
                    Does(Action::Cancel),
                    said(|| request("anna")),
                    spend(SpendReason::HostClosed),
                ],
                &[
                    error,
                    none(Text::SpentYouDisconnected),
                    none(Text::SpentYouDisconnected),
                    none(Text::SpentWindowCouldNotShow),
                ],
            ),
            kind(
                "disconnected with a wrong code on its way",
                allowed,
                vec![
                    Does(Action::Deny),
                    ended(by_host),
                    spend(SpendReason::WrongCode),
                ],
                &[
                    unknown,
                    one(Text::EndYouDisconnected, false),
                    none(Text::SpentYouDisconnected),
                    none(Text::SpentWrongCode),
                ],
            ),
            kind(
                "cancelled before there was an invite",
                starting,
                vec![Does(Action::Cancel), Closed],
                &[
                    error,
                    none(Text::EndYouDisconnected),
                    none(Text::EndYouDisconnected),
                ],
            ),
            kind(
                "cancelled while connecting",
                connecting,
                vec![Does(Action::Cancel), spend(SpendReason::HostClosed), Closed],
                &[
                    error,
                    none(Text::EndYouDisconnected),
                    none(Text::EndYouDisconnected),
                    none(Text::EndYouDisconnected),
                ],
            ),
            kind(
                "cancelled at the invite",
                at_invite,
                vec![Does(Action::Cancel), spend(SpendReason::HostClosed), Closed],
                &[
                    error,
                    none(Text::SpentYouDisconnected),
                    none(Text::SpentYouDisconnected),
                    none(Text::SpentYouDisconnected),
                ],
            ),
            kind(
                "cancelled, and a session behind the start screen",
                at_invite,
                vec![
                    Does(Action::Cancel),
                    said(|| request("anna")),
                    said(active),
                    ended(by_host),
                    spend(over),
                    Closed,
                ],
                &[
                    error,
                    none(Text::SpentYouDisconnected),
                    none(Text::SpentYouDisconnected),
                    one(Text::EndYouDisconnected, false),
                    one(Text::EndYouDisconnected, true),
                    one(Text::EndYouDisconnected, true),
                    one(Text::EndYouDisconnected, true),
                ],
            ),
            // The host by itself.
            kind(
                "disconnected here by nobody",
                at_live,
                the_end_of(by_host, over),
                &[
                    unknown,
                    one(Text::EndDisconnectedHere, true),
                    one(Text::EndDisconnectedHere, true),
                ],
            ),
            kind(
                "closed without a word, at the invite",
                at_invite,
                vec![Closed, Closed],
                &[error, error, error],
            ),
            kind(
                "closed without a word, in a session",
                at_live,
                vec![Closed, Closed],
                // Of a host that is closed all events came.
                &[unknown, unknown, one(Text::EndProgramError, true)],
            ),
        ];
        for (end, why, sentence) in [
            (EndReason::HelperDisconnected, over, Text::EndHelperEnded),
            (EndReason::ConnectionLost, over, Text::EndConnectionLost),
            (EndReason::HelperStalled, over, Text::EndHelperStalled),
            (EndReason::TooManyRefusals, over, Text::EndTooManyRefusals),
            (EndReason::HostFailed, over, Text::EndProgramError),
            (EndReason::AuditFailed, over, Text::EndLogFailed),
            (
                EndReason::HostClosed,
                SpendReason::HostClosed,
                Text::EndWindowCouldNotShow,
            ),
        ] {
            kinds.push(kind(
                "a session that ended",
                at_live,
                the_end_of(end, why),
                &[unknown, one(sentence, true), one(sentence, true)],
            ));
            // The same, and the watch had told the host to end before the
            // session was heard of.
            let watched = one(Text::EndWindowCouldNotShow, false);
            kinds.push(kind(
                "the watch, then a session that ended",
                allowed,
                vec![
                    Step::Full,
                    said(active),
                    said(move || session_ended(end)),
                    said(move || spent(why)),
                ],
                &[
                    unknown,
                    watched,
                    watched,
                    one(sentence, true),
                    one(sentence, true),
                ],
            ));
        }
        // The same before there was a session, with and without a code sent.
        for (end, sentence) in [
            (EndReason::HelperDisconnected, Text::SpentHelperLeft),
            (EndReason::ConnectionLost, Text::SpentConnectionLost),
            (EndReason::AuditFailed, Text::SpentLogFailed),
        ] {
            let bases: [(Base, _, _); 2] = [
                (at_approval, error, none(Text::SpentWindowCouldNotShow)),
                (allowed, unknown, one(Text::EndWindowCouldNotShow, false)),
            ];
            for (base, before, watched) in bases {
                kinds.push(kind(
                    "the watch, then another cause without a session",
                    base,
                    vec![
                        Step::Full,
                        said(move || session_ended(end)),
                        said(move || spent(over)),
                    ],
                    &[before, watched, none(sentence), none(sentence)],
                ));
            }
        }
        kinds
    }

    fn take(app: &mut App, step: &Step, at: Instant) {
        match step {
            Step::Said(event) => drop(app.event(event(), at)),
            Step::Does(action) => drop(app.action(action.clone(), at)),
            Step::Full => only_disconnects(&app.window_is_full(at)),
            Step::StartFailed => drop(app.report(Report::StartFailed(HostError::Randomness), at)),
            Step::Closed => drop(app.report(closed(true), at)),
        }
    }

    fn exits(effects: &[Effect]) -> bool {
        matches!(effects, [Effect::Exit])
    }

    /// What is wrong with one cell: the driver fails after `done` steps.
    fn wrong_in(kind: &Kind, done: usize, now: Instant) -> Vec<String> {
        let at = now + kind.after;
        let cell = kind.cells[done];
        let build = || {
            let mut app = (kind.base)(now);
            for step in &kind.steps[..done] {
                take(&mut app, step, at);
            }
            app
        };
        let nobody = match cell.heading {
            Text::EndedHeading => Text::NobodyHasAccess,
            _ => Text::NobodyHadAccess,
        };
        // Whether the host is known to be closed before the failure.
        let closed_before = exits(&build().action(Action::CloseWindow, at));
        let mut wrong = Vec::new();
        let mut check = |what: &str, fine: bool, app: &App| {
            if !fine {
                let (name, screen) = (kind.name, ended(app));
                wrong.push(format!(
                    "{name}, failed after {done}, {what}: {:?} {:?} {:?} summary {}",
                    screen.heading,
                    screen.sentence,
                    screen.access,
                    screen.summary.is_some(),
                ));
            }
        };
        let late = Says {
            heading: Text::NotClosedHeading,
            sentence: Text::NotClosedInTime,
            summary: cell.summary,
        };

        // The driver fails, and the host closes in time.
        let mut app = build();
        app.driver_has_failed(at);
        check("at once", says(&app) == cell, &app);
        let access = ended(&app).access;
        check(
            "access at once",
            access.is_none_or(|said| said == nobody),
            &app,
        );
        check(
            "the detail",
            ended(&app).detail.is_empty() == (cell.sentence != Text::EndNoLog),
            &app,
        );
        let line = Some(Text::NoOtherInvite);
        check("the line", ended(&app).no_other_invite == line, &app);
        app.report(closed(true), at);
        check("the line closed", ended(&app).no_other_invite == line, &app);
        check("closed", says(&app) == cell, &app);
        check("access closed", ended(&app).access == Some(nobody), &app);
        check(
            "new invite",
            offer(&app, Control::NewInvite) == Some(false),
            &app,
        );
        check("exit", exits(&app.action(Action::CloseWindow, at)), &app);

        // It does not close in time, after the failure and before it. One that
        // was closed already, or was not told to end, is not late.
        for late_first in [false, true] {
            let mut app = build();
            // Whether it is taken for late: not one that is closed, nor one that
            // nobody told to end.
            let is_late = if late_first {
                app.report(closed(false), at);
                let taken = matches!(app.screen(), Screen::Ended(screen)
                    if screen.heading == Text::NotClosedHeading);
                app.driver_has_failed(at);
                taken
            } else {
                app.driver_has_failed(at);
                app.report(closed(false), at);
                !closed_before
            };
            if is_late {
                for _ in 0..2 {
                    check("late", says(&app) == late, &app);
                    check("access late", ended(&app).access.is_none(), &app);
                    check("line late", ended(&app).no_other_invite == line, &app);
                    app.report(closed(true), at);
                }
            } else {
                check("not late", says(&app) == cell, &app);
            }
        }

        // The window is closed, before the failure and after it.
        for close_first in [false, true] {
            for in_time in [true, false] {
                let mut app = build();
                let closing = if close_first {
                    let effects = app.action(Action::CloseWindow, at);
                    app.driver_has_failed(at);
                    effects
                } else {
                    app.driver_has_failed(at);
                    app.action(Action::CloseWindow, at)
                };
                if closed_before {
                    assert!(exits(&closing), "{}", kind.name);
                    continue;
                }
                assert!(matches!(app.screen(), Screen::Closing), "{}", kind.name);
                let effects = app.report(closed(in_time), at);
                if in_time {
                    assert!(exits(&effects), "{}", kind.name);
                } else {
                    check("closing late", says(&app) == late, &app);
                    check("access closing late", ended(&app).access.is_none(), &app);
                    check(
                        "line closing late",
                        ended(&app).no_other_invite == line,
                        &app,
                    );
                    let effects = app.action(Action::CloseWindow, at);
                    check("exit closing late", exits(&effects), &app);
                }
            }
        }
        wrong
    }

    /// The whole table. After a failure of the driver the screen says only what
    /// was heard, wherever in the life of a host the failure comes.
    #[test]
    fn after_a_failed_driver_every_kind_of_end_says_only_what_was_heard() {
        let now = Instant::now();
        let mut wrong = Vec::new();
        for kind in every_kind_of_end() {
            for done in 0..=kind.steps.len() {
                wrong.extend(wrong_in(&kind, done, now));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    // The table of events.

    fn every_event() -> Vec<HostEvent> {
        let error = || ConnectorError::Unavailable(Trouble::NoAnswer, "why".into());
        let events = vec![
            HostEvent::LeftoversRemain {
                directory: "/run".into(),
                entry: "/run/a".into(),
                reason: "why".into(),
            },
            HostEvent::CleanUpUnavailable {
                directory: "/run".into(),
            },
            HostEvent::RelayConnecting {
                relay: "relay.example:443".into(),
            },
            HostEvent::RelayUnreachable { error: error() },
            HostEvent::RelayRestored,
            invite_ready(),
            request("ben"),
            active(),
            HostEvent::CommandStarted {
                seq: 1,
                shell: reach_proto::exec::Shell::Bash,
                text: "ls".into(),
            },
            HostEvent::CommandOutput {
                seq: 1,
                stderr: false,
                bytes: "out".into(),
            },
            HostEvent::CommandFinished {
                seq: 1,
                exit: Exit::Code(0),
                output_skipped: 0,
            },
            began(2, Direction::ToHost),
            finished(2, TransferResult::Done),
            HostEvent::InfoSent { seq: 3 },
            HostEvent::RelayFailed { error: error() },
            HostEvent::AuditLogUnavailable {
                reason: "why".into(),
            },
            session_ended(EndReason::HelperDisconnected),
            spent(SpendReason::SessionEnded),
        ];
        let kinds: Vec<_> = events.iter().map(std::mem::discriminant).collect();
        for (at, kind) in kinds.iter().enumerate() {
            assert!(!kinds[..at].contains(kind), "{:?}", events[at]);
        }
        assert_eq!(kinds.len(), 18);
        events
    }

    fn name(screen: &Screen) -> &'static str {
        match screen {
            Screen::Setup(_) => "setup",
            Screen::Settings(_) => "settings",
            Screen::Start(_) => "start",
            Screen::Starting => "starting",
            Screen::Invite(_) => "invite",
            Screen::Approval(_) => "approval",
            Screen::Live(_) => "live",
            Screen::Closing => "closing",
            Screen::Ended(_) => "ended",
            Screen::HelperRelay(_) => "helper's relay",
            Screen::Prepare(_) => "prepare",
            Screen::Connecting(_) => "connecting",
            Screen::Code(_) => "code",
            Screen::Work(_) => "work",
            Screen::HelperEnded(_) => "helper's end",
            Screen::SessionEnding(_) => "session ending",
            Screen::LeaveRunning(_) => "leave running",
            Screen::AlreadyOpen => "already open",
        }
    }

    #[test]
    fn every_event_in_every_screen() {
        let now = Instant::now();
        let screens = on_every_screen(now).len();
        for at in 0..screens {
            for event in every_event() {
                let mut app = on_every_screen(now).remove(at);
                let before = name(app.screen());
                let said = format!("{event:?} on {before}");
                let expected = match (before, &event) {
                    (
                        "starting",
                        HostEvent::RelayConnecting { .. }
                        | HostEvent::RelayUnreachable { .. }
                        | HostEvent::InviteReady { .. },
                    ) => "invite",
                    ("starting" | "invite" | "approval", HostEvent::ApprovalRequested { .. }) => {
                        "approval"
                    }
                    ("starting" | "invite" | "approval", HostEvent::SessionActive { .. }) => "live",
                    ("starting" | "invite", HostEvent::RelayFailed { .. }) => "ended",
                    ("invite" | "approval" | "live", HostEvent::InviteSpent { .. }) => "ended",
                    _ => before,
                };
                app.event(event, now);
                assert_eq!(name(app.screen()), expected, "{said}");
            }
        }
    }

    /// Without a host nothing is heard, so an app that was just started and hears
    /// of an end shows none.
    #[test]
    fn an_end_without_a_host_is_not_shown() {
        let now = Instant::now();
        let mut app = at_start(now);
        app.event(session_ended(EndReason::HelperDisconnected), now);
        app.event(spent(SpendReason::SessionEnded), now);
        assert!(matches!(app.screen(), Screen::Start(_)));
    }
}
