//! A helper's session from the approval on: the work view, how the session ends, and the
//! question at closing the window.
//!
//! Each of these screens comes only out of another one of the helper's or of Start, and
//! while there is a host neither is there: what is heard of a session then changes what
//! is known and no screen.

use std::time::Instant;

use reach_audit::Record;
use reach_client::Ended;
use reach_text::Shown;

use super::{App, Control, Effect, HostIs, Offer, Shipped, path};
use crate::Text;
use crate::helping::{
    EndFailed, HelperOrder, LogFound, NoSentence, Over, SessionName, Why, agent_sentence,
};
use crate::screen::{
    EndedScreen, HelperEndedScreen, LeaveRunningScreen, LogShown, Problem, Screen,
    SessionEndingScreen, WorkScreen,
};
use crate::view::View;

impl App {
    /// The controls of the work view.
    pub(super) fn offers_at_work(
        &self,
        screen: &WorkScreen,
        can_change: bool,
        log_folder: Offer,
    ) -> Vec<Offer> {
        let offer = |control, enabled| Offer { control, enabled };
        let mut offers = vec![
            offer(Control::CopyAgentSentence, screen.sentence.is_ok()),
            offer(Control::Disconnect, can_change),
            log_folder,
        ];
        if self.view().is_some_and(View::has_news) {
            offers.push(offer(Control::NewActivity, true));
        }
        offers.push(offer(Control::Back, can_change));
        offers
    }

    pub(super) fn show_work(&mut self, name: SessionName, now: Instant) {
        self.helping.is_seen(name);
        let screen = self.work_screen(name, now);
        self.show(Screen::Work(screen));
    }

    /// Everything of it is made afresh, the sentence for the agent too: it has the
    /// language of the app.
    fn work_screen(&self, name: SessionName, now: Instant) -> WorkScreen {
        let log = self.helping.log_of(name);
        WorkScreen {
            name,
            since: log.and_then(|log| log.since(now)),
            counts: log.and_then(|log| log.counts(now)),
            sentence: match &self.start.program {
                Shipped::At(program) => {
                    let directory = self.start.runtime_dir.as_deref();
                    agent_sentence(self.language, name, program, directory)
                }
                Shipped::Missing | Shipped::Translocated => Err(NoSentence),
            },
            log: match log {
                _ if self.start.elevated => LogShown::Elevated,
                None => LogShown::Looking,
                Some(log) => log.shown(),
            },
        }
    }

    /// Brings the work view up to date, if that is the screen.
    pub(super) fn refreshes_work(&mut self, now: Instant) {
        let Screen::Work(screen) = &self.screen else {
            return;
        };
        let fresh = self.work_screen(screen.name, now);
        let is_new = *screen != fresh;
        if let Some(view) = self
            .helping
            .log_mut(fresh.name)
            .and_then(|log| log.view_mut())
        {
            view.set_time(now);
        }
        if is_new {
            self.screen = Screen::Work(fresh);
            self.raise();
        }
    }

    /// "Copy sentence".
    pub(super) fn copies_the_sentence(&self) -> Vec<Effect> {
        match &self.screen {
            Screen::Work(WorkScreen {
                sentence: Ok(text), ..
            }) => vec![Effect::CopySentence(text.clone())],
            _ => Vec::new(),
        }
    }

    /// What the one look for the log of this session came to. Of a session that this run
    /// neither started nor had in view nobody looked for one.
    pub(super) fn log_is(&mut self, name: SessionName, found: LogFound, now: Instant) {
        if let Some(log) = self.helping.log_mut(name) {
            log.is_found(found, now);
            self.log_has_more(name, now);
        }
    }

    pub(super) fn log_says(
        &mut self,
        name: SessionName,
        records: &[(u64, Record)],
        now_ms: u64,
        caught_up: bool,
        now: Instant,
    ) {
        if let Some(log) = self.helping.log_mut(name) {
            log.takes(records, now_ms, caught_up, now);
            self.log_has_more(name, now);
        }
    }

    pub(super) fn log_stops(&mut self, name: SessionName, path: Shown, now: Instant) {
        if let Some(log) = self.helping.log_mut(name) {
            log.stops(path);
            self.log_has_more(name, now);
        }
    }

    /// Shows what has come of the log of this session, if it is the one on the screen.
    fn log_has_more(&mut self, name: SessionName, now: Instant) {
        let counts = self.helping.log_of(name).and_then(|log| log.counts(now));
        match &mut self.screen {
            Screen::Work(screen) if screen.name == name => {
                // Of a row nothing else says that it is new.
                self.raise();
                self.refreshes_work(now);
            }
            // The last of a log can be read after its session has ended.
            Screen::HelperEnded(screen)
                if self.helping.shows_the_end_of(name) && screen.summary != counts =>
            {
                screen.summary = counts;
                self.raise();
            }
            _ => {}
        }
    }

    /// "Disconnect" from the session in view, if there is one. Like every one it asks
    /// nothing. Whether its end was heard of is waited for.
    pub(super) fn ends_the_one_in_view(&mut self, now: Instant) -> Option<Vec<Effect>> {
        let name = self.in_view()?;
        Some(self.ends_these(vec![name], false, now))
    }

    /// "End and close".
    pub(super) fn ends_and_closes(&mut self, now: Instant) -> Vec<Effect> {
        let Screen::LeaveRunning(screen) = &self.screen else {
            return Vec::new();
        };
        let names = screen.names.clone();
        self.ends_these(names, true, now)
    }

    fn ends_these(&mut self, names: Vec<SessionName>, closes: bool, now: Instant) -> Vec<Effect> {
        let orders = names.iter().filter_map(|name| self.told_to_end(*name, now));
        let orders = orders.collect();
        self.counts_from = Some(now);
        self.show(Screen::SessionEnding(SessionEndingScreen {
            names,
            may_go_back: false,
            failed: None,
            closes,
        }));
        orders
    }

    /// The order to end this one, unless it has gone out and is not answered yet.
    fn told_to_end(&mut self, name: SessionName, now: Instant) -> Option<Effect> {
        let is_new = self.helping.ends(name, now);
        is_new.then_some(Effect::Helper(HelperOrder::End(name)))
    }

    /// "Disconnect", of a session on the list. It marks the row, and the person stays.
    pub(super) fn ends_on_start(&mut self, name: SessionName, now: Instant) -> Vec<Effect> {
        let order = self.told_to_end(name, now);
        self.show_sessions();
        order.into_iter().collect()
    }

    /// What came of the order to end this session.
    pub(super) fn end_is_answered(
        &mut self,
        name: SessionName,
        result: Result<(), EndFailed>,
        now: Instant,
    ) {
        let was_waited_for = self.helping.does_not_end(name);
        match result {
            Ok(()) => {
                let here = Why {
                    known: Ended::Here,
                    line: None,
                };
                self.is_over(name, Some(here), now);
            }
            Err(why) => {
                if !self.end_has_failed(&[name], why) && was_waited_for {
                    self.helping.could_not_end(name, why);
                    self.show_sessions();
                    self.says_who_did_not_end(now);
                }
            }
        }
    }

    /// Says on the screen for it that one of these may still run. False if it is not
    /// that screen, or of none of them.
    fn end_has_failed(&mut self, names: &[SessionName], why: EndFailed) -> bool {
        let Screen::SessionEnding(screen) = &mut self.screen else {
            return false;
        };
        if !screen.names.iter().any(|name| names.contains(name)) {
            return false;
        }
        // Of several the one that says more is told.
        if screen.failed.is_none() || why == EndFailed::OtherVersion {
            screen.failed = Some(why);
            screen.may_go_back = true;
            self.raise();
        }
        true
    }

    /// The same on Start, for as long as it is so of any of them, now or when the person
    /// is there. Its row can be pressed again.
    pub(super) fn says_who_did_not_end(&mut self, now: Instant) {
        if self.host != HostIs::Absent {
            return;
        }
        let wanted = self.that_some_did_not_end();
        if let Screen::Start(start) = &mut self.screen {
            let is_of_it = |problem: &Problem| {
                let sentence = problem.sentence;
                sentence == Text::SessionNotEnded || sentence == Text::SessionOfOtherVersion
            };
            if start
                .problems
                .iter()
                .filter(|one| is_of_it(one))
                .eq(&wanted)
            {
                return;
            }
            start.problems.retain(|problem| !is_of_it(problem));
            start.problems.extend(wanted);
            self.helping.moved(now);
            self.raise();
        }
    }

    /// What there is to say of the sessions that did not end. The sentences name none, so
    /// each is there once.
    pub(super) fn that_some_did_not_end(&self) -> Vec<Problem> {
        let mut whys = self.helping.who_did_not_end().peekable();
        if whys.peek().is_none() {
            return Vec::new();
        }
        let other = whys.any(|why| why == EndFailed::OtherVersion);
        let more = other.then_some(Text::SessionOfOtherVersion);
        let sentences = [Text::SessionNotEnded].into_iter().chain(more);
        let said = sentences.map(|sentence| Problem {
            of: None,
            sentence,
            rows: Vec::new(),
        });
        said.collect()
    }

    /// The end screen of a driver that has failed without a host, where a session of the
    /// helper is or was known. It denies none, and says that one may still run only if one
    /// was told to end: for any other there is no sentence. None if nothing is known.
    /// Before [`Helping::lets_go_of_all`](crate::helping::Helping::lets_go_of_all).
    pub(super) fn end_beside_sessions(&self) -> Option<EndedScreen> {
        if self.host != HostIs::Absent || !self.helping.knows_of_any() {
            return None;
        }
        let mut whys: Vec<_> = self.helping.who_did_not_end().collect();
        let mut may_run = self.helping.waits_for_an_end() || !whys.is_empty();
        if let Screen::SessionEnding(screen) = &self.screen {
            may_run = true;
            whys.extend(screen.failed);
        }
        let other = may_run && whys.contains(&EndFailed::OtherVersion);
        let sentence = if may_run {
            Text::SessionNotEnded
        } else {
            Text::EndProgramError
        };
        // A session that was heard of counts, whatever started its host.
        let had_host = self.had_host || self.heard.session.is_some();
        Some(EndedScreen {
            reason: other.then_some(Text::SessionOfOtherVersion),
            folder: self.folder_not_opened(),
            no_other_invite: Some(Text::NoOtherInvite),
            ..EndedScreen::beside_sessions(sentence, had_host)
        })
    }

    /// Puts on Start what was kept for it, if that is the screen and no host is behind
    /// it. It moves the list.
    pub(super) fn says_what_was_kept(&mut self, now: Instant) {
        if self.host != HostIs::Absent || self.for_start.is_empty() {
            return;
        }
        if let Screen::Start(start) = &mut self.screen {
            for problem in std::mem::take(&mut self.for_start) {
                if !start.problems.contains(&problem) {
                    start.problems.push(problem);
                }
            }
            self.helping.moved(now);
            self.raise();
        }
    }

    /// Gives up waiting for the ends that were not answered in time.
    pub(super) fn waits_no_longer_for_an_end(&mut self, now: Instant) {
        let late = self.helping.ends_that_are_late(now);
        if late.is_empty() {
            return;
        }
        // Of some it can be the screen, and of others the list on Start.
        let has = |screen: &Screen, name| matches!(screen, Screen::SessionEnding(screen) if screen.names.contains(name));
        let others = late.iter().filter(|name| !has(&self.screen, name));
        for name in others {
            self.helping.could_not_end(*name, EndFailed::NoAnswer);
        }
        self.end_has_failed(&late, EndFailed::NoAnswer);
        self.show_sessions();
        self.says_who_did_not_end(now);
    }

    /// This session has ended, for this reason if it is known.
    pub(super) fn is_over(&mut self, name: SessionName, why: Option<Why>, now: Instant) {
        let (sentence, line) = said_of(why);
        if self.in_view() == Some(name) {
            self.helper_ended(name, sentence, line, now);
        } else if self.helping.shows_the_end_of(name) {
            self.end_is_explained(sentence, line);
        } else {
            self.helping.is_over(name);
            self.show_sessions();
        }
    }

    /// The end of the session in view.
    pub(super) fn helper_ended(
        &mut self,
        name: SessionName,
        why: Text,
        line: Option<Shown>,
        now: Instant,
    ) {
        let is_unknown = why == Text::HelpEndedUnknown;
        let mut log = self.helping.is_over(name);
        log.is_over(now);
        let summary = log.counts(now);
        self.helping.over = Some(Over {
            name,
            log,
            is_unknown,
            is_undecided: is_unknown && matches!(self.screen, Screen::Code(_)),
        });
        self.show(Screen::HelperEnded(HelperEndedScreen {
            why: (why, Vec::new()),
            line,
            summary,
            log_folder: path(&self.start.log_folder),
        }));
    }

    /// Why the session ended whose end is on the screen. A reason that is known stays.
    pub(super) fn end_is_explained(&mut self, why: Text, line: Option<Shown>) {
        let over = self.helping.over.as_mut();
        if why == Text::HelpEndedUnknown || !over.is_some_and(|over| over.is_unknown) {
            return;
        }
        if let Some(over) = &mut self.helping.over {
            (over.is_unknown, over.is_undecided) = (false, false);
        }
        if let Screen::HelperEnded(screen) = &mut self.screen {
            (screen.why, screen.line) = ((why, Vec::new()), line);
            self.raise();
        }
    }

    /// Closing the window, or the question first, if a session of this run goes on
    /// without it. Only once: closing is never prevented.
    pub(super) fn asks_before_closing(&mut self) -> Option<Vec<Effect>> {
        let is_asked = match &self.screen {
            Screen::LeaveRunning(_) => true,
            Screen::SessionEnding(screen) => screen.closes,
            _ => false,
        };
        let names = self.helping.of_this_run();
        if self.host != HostIs::Absent || is_asked || names.is_empty() {
            return None;
        }
        let effects = self.gives_up_what_is_begun();
        self.show(Screen::LeaveRunning(LeaveRunningScreen { names }));
        Some(effects)
    }

    /// The person wanted to close, and was asked about sessions or has them ended. Goes
    /// on with that once none of them runs.
    pub(super) fn closes_once_all_are_over(&mut self) -> Vec<Effect> {
        let names = match &mut self.screen {
            Screen::LeaveRunning(screen) => &mut screen.names,
            Screen::SessionEnding(screen) if screen.closes => &mut screen.names,
            _ => return Vec::new(),
        };
        let before = names.len();
        names.retain(|name| self.helping.is_of_this_run(*name));
        let (changed, is_last) = (names.len() != before, names.is_empty());
        if changed {
            self.raise();
        }
        if changed && is_last {
            return vec![Effect::Exit];
        }
        Vec::new()
    }
}

/// The sentence for the end of a session, and the row below it. The reason has a
/// sentence of its own, or none and is shown as it was said.
fn said_of(why: Option<Why>) -> (Text, Option<Shown>) {
    let Some(Why { known, line }) = why else {
        return (Text::HelpEndedUnknown, None);
    };
    let sentence = match known {
        Ended::ByHost => Text::HelpEndedThere,
        Ended::ConnectionLost => Text::HelpEndedConnectionLost,
        Ended::Here => Text::HelpEndedHere,
        Ended::LogNotWritten => Text::HelpEndedLogFailed,
        Ended::NotApproved => Text::HelpEndedNoApproval,
        Ended::Unknown if line.is_some() => return (Text::HelpEndedWithReason, line),
        Ended::Unknown => Text::HelpEndedUnknown,
    };
    (sentence, None)
}
