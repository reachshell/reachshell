//! The watch over the window's frames: whether what happens is drawn in time.
//!
//! A window that should draw and does not is no live view. "Should" is what the
//! system says: a window it does not ask to draw, because it is minimised,
//! covered or on another desktop, owes no frame.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use reach_host::HostEvent;

/// How long what happens may be undrawn by a window that is asked to draw.
/// Terminal mode has the same limit.
pub const VIEW_DEADLINE: Duration = Duration::from_secs(10);

/// Between two ticks further apart than this the program did not run (sleep, a
/// stop signal): nobody could draw, so the time of the watch starts again.
pub const TICK_GAP: Duration = Duration::from_secs(5);

/// How many revisions are kept with a time of their own. How much happens is the
/// helper's to choose.
const MAX_OWED: usize = 1024;

/// Whether the system asks the window to draw.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Presence {
    /// It does, so a frame that does not come is missing.
    Asked,
    /// It does not: the window is minimised, covered or on another desktop.
    Away,
}

/// A revision that says what happens and was not drawn yet.
struct Owed {
    revision: u64,
    /// When it came, or when the time last started again.
    since: Instant,
}

pub(crate) struct Watch {
    /// Not where the system gives no signal to tell the two presences apart.
    on: bool,
    presence: Presence,
    /// Oldest first.
    owed: VecDeque<Owed>,
    ticked: Option<Instant>,
}

impl Watch {
    pub(crate) fn new(on: bool) -> Self {
        Self {
            on,
            presence: Presence::Asked,
            owed: VecDeque::new(),
            ticked: None,
        }
    }

    pub(crate) fn is_on(&self) -> bool {
        self.on
    }

    /// This revision has something the host person has to be able to see.
    pub(crate) fn happened(&mut self, revision: u64, now: Instant) {
        let full = self.owed.len() >= MAX_OWED;
        match self.owed.back_mut() {
            // Counted from an earlier moment than its own, never from a later.
            Some(last) if full => last.revision = revision,
            _ => self.owed.push_back(Owed {
                revision,
                since: now,
            }),
        }
    }

    /// The window drew this revision, and so everything before it.
    pub(crate) fn drew(&mut self, revision: u64) {
        while self
            .owed
            .pop_front_if(|owed| owed.revision <= revision)
            .is_some()
        {}
    }

    pub(crate) fn window(&mut self, presence: Presence, now: Instant) {
        if self.presence == Presence::Away && presence == Presence::Asked {
            self.start_again(now);
        }
        self.presence = presence;
    }

    /// Lets time pass. Whether a frame is missing for too long.
    pub(crate) fn tick(&mut self, now: Instant) -> bool {
        let before = self.ticked.replace(now);
        if before.is_some_and(|before| now.saturating_duration_since(before) > TICK_GAP) {
            self.start_again(now);
        }
        let late = |owed: &Owed| now.saturating_duration_since(owed.since) >= VIEW_DEADLINE;
        self.on && self.presence == Presence::Asked && self.owed.front().is_some_and(late)
    }

    /// Nothing is owed of a host that is over.
    pub(crate) fn forget(&mut self) {
        self.owed.clear();
    }

    fn start_again(&mut self, now: Instant) {
        for owed in &mut self.owed {
            owed.since = now;
        }
    }
}

/// Whether an event says what happens. Output does not: it can come without end,
/// and the command it belongs to does.
pub(crate) fn says_what_happens(event: &HostEvent) -> bool {
    match event {
        HostEvent::ApprovalRequested { .. }
        | HostEvent::SessionActive { .. }
        | HostEvent::CommandStarted { .. }
        | HostEvent::CommandFinished { .. }
        | HostEvent::TransferStarted { .. }
        | HostEvent::TransferFinished { .. }
        | HostEvent::InfoSent { .. } => true,
        HostEvent::LeftoversRemain { .. }
        | HostEvent::CleanUpUnavailable { .. }
        | HostEvent::RelayConnecting { .. }
        | HostEvent::RelayUnreachable { .. }
        | HostEvent::RelayRestored
        | HostEvent::InviteReady { .. }
        | HostEvent::CommandOutput { .. }
        | HostEvent::RelayFailed { .. }
        | HostEvent::AuditLogUnavailable { .. }
        | HostEvent::SessionEnded { .. }
        | HostEvent::InviteSpent { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use reach_audit::{Exit, TransferResult};
    use reach_host::{Decision, EndReason, HostEvent, SpendReason};
    use reach_proto::exec::Shell;
    use reach_proto::transfer::Direction;

    use super::*;
    use crate::model::tests::{
        active, at_approval, at_invite, at_live, at_start, live, offer, request, secs, spent,
        start, starting, type_digits,
    };
    use crate::screen::{EndedScreen, Screen};
    use crate::{Action, App, Control, Effect, Report, Start, Text};

    const SECOND: Duration = Duration::from_secs(1);

    fn started(seq: u64) -> HostEvent {
        HostEvent::CommandStarted {
            seq,
            shell: Shell::Bash,
            text: "ls".into(),
        }
    }

    fn sending(seq: u64) -> HostEvent {
        HostEvent::TransferStarted {
            seq,
            direction: Direction::FromHost,
            path: "/a".into(),
            size: Some(1),
            force: false,
        }
    }

    /// Whatever came of the ticks once a second after `from`, up to `to`.
    fn ticks(app: &mut App, from: Instant, to: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        let mut now = from;
        while now + SECOND <= to {
            now += SECOND;
            effects.extend(app.tick(now));
        }
        effects
    }

    fn draw(app: &mut App, now: Instant) {
        app.drawn(app.revision(), Presence::Asked, now);
    }

    /// A live view whose begin was drawn.
    fn drawn_live(now: Instant) -> App {
        let mut app = at_live(now);
        app.tick(now);
        draw(&mut app, now);
        app
    }

    fn assert_quiet(effects: &[Effect]) {
        assert!(effects.is_empty(), "{effects:?}");
    }

    fn assert_disconnects(effects: &[Effect]) {
        assert!(matches!(effects, [Effect::Disconnect]), "{effects:?}");
    }

    /// Nothing for a second less than the deadline, then one disconnect and no
    /// other.
    fn assert_ends_after(app: &mut App, since: Instant) {
        assert_quiet(&ticks(app, since, since + VIEW_DEADLINE - SECOND));
        assert_disconnects(&app.tick(since + VIEW_DEADLINE));
        let after = since + VIEW_DEADLINE;
        assert_quiet(&ticks(app, after, after + secs(60)));
    }

    /// What the host core says after a disconnect, and that it is closed.
    fn finish(app: &mut App, why: SpendReason, now: Instant) {
        let reason = EndReason::HostDisconnected;
        app.event(HostEvent::SessionEnded { reason }, now);
        app.event(spent(why), now);
        assert_quiet(&app.report(Report::HostClosed { in_time: true }, now));
    }

    fn ended(app: &App) -> &EndedScreen {
        match app.screen() {
            Screen::Ended(ended) => ended,
            other => panic!("not the end: {other:?}"),
        }
    }

    #[test]
    fn a_window_that_draws_nothing_ends_the_session() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        assert_quiet(&ticks(&mut app, now, now + VIEW_DEADLINE - SECOND));
        let late = now + VIEW_DEADLINE + SECOND;
        assert_disconnects(&app.tick(late));
        assert!(live(&app).disconnecting);
        assert_eq!(offer(&app, Control::Disconnect), Some(false));
        finish(&mut app, SpendReason::SessionEnded, late);
        assert_eq!(ended(&app).sentence, Text::EndWindowCouldNotShow);
        assert_eq!(ended(&app).access, Some(Text::NobodyHasAccess));
    }

    /// Each of them alone, and with all before it drawn.
    #[test]
    fn whatever_says_what_happens_has_to_be_drawn() {
        let now = Instant::now();
        let mut app = at_approval(now);
        draw(&mut app, now);
        app.event(active(), now);
        assert_ends_after(&mut app, now);
        for event in [
            started(1),
            HostEvent::CommandFinished {
                seq: 1,
                exit: Exit::Code(0),
                output_skipped: 0,
            },
            sending(2),
            HostEvent::TransferFinished {
                seq: 2,
                result: TransferResult::Done,
                size: 1,
                sha256: "00".into(),
            },
            HostEvent::InfoSent { seq: 3 },
        ] {
            let mut app = drawn_live(now);
            app.event(event, now);
            assert_ends_after(&mut app, now);
        }
    }

    #[test]
    fn a_window_that_draws_keeps_its_session() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        for second in 1..=600 {
            let now = now + secs(second);
            app.event(started(second), now);
            assert_quiet(&app.tick(now));
            draw(&mut app, now);
        }
    }

    #[test]
    fn a_window_the_system_does_not_ask_to_draw_keeps_its_session() {
        let now = Instant::now();
        // Said without a frame, and with the last one.
        let mut without = drawn_live(now);
        assert_quiet(&without.action(Action::Window(Presence::Away), now));
        let mut with = drawn_live(now);
        with.drawn(with.revision(), Presence::Away, now);
        for mut app in [without, with] {
            app.event(started(1), now);
            assert_quiet(&ticks(&mut app, now, now + secs(3600)));
            assert_eq!(offer(&app, Control::Disconnect), Some(true));
        }
    }

    #[test]
    fn coming_back_starts_the_time_again() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.action(Action::Window(Presence::Away), now);
        app.event(started(1), now);
        let back = now + secs(100);
        assert_quiet(&ticks(&mut app, now, back));
        app.action(Action::Window(Presence::Asked), back);
        // Said again it changes nothing.
        app.action(Action::Window(Presence::Asked), back + secs(5));
        assert_ends_after(&mut app, back);
    }

    /// A window that comes back and draws owes nothing more, whichever is
    /// reported first.
    #[test]
    fn a_frame_after_coming_back_is_enough() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.action(Action::Window(Presence::Away), now);
        app.event(started(1), now);
        draw(&mut app, now + secs(1));
        assert_quiet(&ticks(&mut app, now, now + secs(60)));
        // It is watched again.
        app.event(started(2), now + secs(60));
        assert_ends_after(&mut app, now + secs(60));
    }

    #[test]
    fn an_approval_request_nobody_draws_ends_too() {
        let now = Instant::now();
        let mut app = at_invite(now);
        draw(&mut app, now);
        app.event(request("anna"), now);
        assert_ends_after(&mut app, now);
        let late = now + VIEW_DEADLINE;
        finish(&mut app, SpendReason::Denied, late);
        assert_eq!(ended(&app).sentence, Text::SpentWindowCouldNotShow);
        assert_eq!(ended(&app).heading, Text::NoSessionHeading);
        assert_eq!(ended(&app).access, Some(Text::NobodyHadAccess));
        assert!(ended(&app).summary.is_none());
    }

    #[test]
    fn a_request_while_away_waits_until_the_window_is_asked_again() {
        let now = Instant::now();
        let mut app = at_invite(now);
        app.action(Action::Window(Presence::Away), now);
        let effects = app.event(request("anna"), now);
        assert!(matches!(effects[..], [Effect::RaiseWindow]), "{effects:?}");
        let raised = now + secs(60);
        assert_quiet(&ticks(&mut app, now, raised));
        app.action(Action::Window(Presence::Asked), raised);
        assert_ends_after(&mut app, raised);
    }

    #[test]
    fn output_alone_never_trips_the_watch() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        draw(&mut app, now);
        for second in 1..=60 {
            let output = HostEvent::CommandOutput {
                seq: 1,
                stderr: false,
                bytes: "out".into(),
            };
            app.event(output, now + secs(second));
            assert_quiet(&app.tick(now + secs(second)));
        }
    }

    #[test]
    fn a_gap_between_ticks_starts_the_time_again() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        let woken = now + secs(60);
        assert_quiet(&app.tick(woken));
        assert_ends_after(&mut app, woken);
    }

    /// The ticks are the driver's. However rarely the window thread does
    /// something, it makes no gap between them.
    #[test]
    fn a_slow_window_does_not_start_the_time_again() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        // Ticks that are late, but not by more than the gap.
        assert_quiet(&app.tick(now + TICK_GAP));
        app.action(Action::ClickInWindow, now + TICK_GAP);
        assert_disconnects(&app.tick(now + TICK_GAP * 2));
    }

    /// Each frame is of a moment before the last command: the first ones are
    /// drawn, and what came since counts from when it came.
    #[test]
    fn a_frame_pays_only_for_what_was_in_it() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        let copied = app.revision();
        let second = now + secs(4);
        assert_quiet(&ticks(&mut app, now, second));
        app.event(started(2), second);
        app.drawn(copied, Presence::Asked, now + secs(8));
        assert_quiet(&ticks(&mut app, second, second + VIEW_DEADLINE - SECOND));
        // One older still takes nothing back and pays for nothing.
        app.drawn(0, Presence::Asked, second + VIEW_DEADLINE - SECOND);
        assert_disconnects(&app.tick(second + VIEW_DEADLINE));
    }

    #[test]
    fn a_revision_there_never_was_pays_for_nothing() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        app.drawn(app.revision() + 1, Presence::Asked, now);
        app.drawn(u64::MAX, Presence::Asked, now);
        assert_ends_after(&mut app, now);
    }

    #[test]
    fn a_clock_that_stands_still_or_goes_back_ends_nothing() {
        let now = Instant::now() + secs(1000);
        let mut app = drawn_live(now);
        app.event(started(1), now);
        for _ in 0..100 {
            assert_quiet(&app.tick(now));
        }
        assert_quiet(&app.tick(now - secs(500)));
    }

    /// The helper chooses how much happens. The time of the oldest counts, and
    /// what is kept of them is bounded.
    #[test]
    fn a_flood_is_kept_in_little_and_ends_in_time() {
        let now = Instant::now();
        let mut watch = Watch::new(true);
        let many = u64::try_from(MAX_OWED).unwrap() * 3;
        for revision in 1..=many {
            watch.happened(revision, now);
        }
        assert_eq!(watch.owed.len(), MAX_OWED);
        // All but the last are drawn, so something is owed still.
        watch.drew(many - 1);
        assert!(!watch.tick(now + TICK_GAP));
        assert!(watch.tick(now + VIEW_DEADLINE));
    }

    #[test]
    fn a_full_channel_to_the_window_ends_the_session() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        assert_disconnects(&app.window_is_full(now));
        assert_quiet(&app.window_is_full(now));
        finish(&mut app, SpendReason::SessionEnded, now);
        assert_eq!(ended(&app).sentence, Text::EndWindowCouldNotShow);
        // Without a host there is nothing to end.
        assert_quiet(&app.window_is_full(now));
        assert_quiet(&at_start(now).window_is_full(now));
    }

    #[test]
    fn a_full_channel_before_a_session_says_that_none_began() {
        let now = Instant::now();
        for (mut app, why) in [
            (at_invite(now), SpendReason::HostClosed),
            (at_approval(now), SpendReason::Denied),
        ] {
            assert_disconnects(&app.window_is_full(now));
            app.event(spent(why), now);
            assert_eq!(ended(&app).sentence, Text::SpentWindowCouldNotShow);
        }
        // Nothing was heard of the host, not even that it started.
        let mut app = starting(now);
        assert_disconnects(&app.window_is_full(now));
        app.report(Report::HostClosed { in_time: true }, now);
        assert_eq!(ended(&app).sentence, Text::SpentWindowCouldNotShow);
        // The code was right, and the session had not begun yet.
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        assert_disconnects(&app.window_is_full(now));
        finish(&mut app, SpendReason::SessionEnded, now);
        assert_eq!(ended(&app).sentence, Text::SpentWindowCouldNotShow);
    }

    /// A request that was on its way when the host was told to disconnect.
    #[test]
    fn a_request_after_the_watch_ended_the_host_cannot_be_allowed() {
        let now = Instant::now();
        let mut app = at_invite(now);
        app.window_is_full(now);
        app.event(request("anna"), now);
        app.action(Action::ClickInWindow, now);
        assert_eq!(offer(&app, Control::CodeBoxes), Some(false));
        assert_eq!(offer(&app, Control::Deny), Some(true));
        finish(&mut app, SpendReason::Denied, now);
        assert_eq!(ended(&app).sentence, Text::SpentWindowCouldNotShow);
    }

    #[test]
    fn a_request_the_watch_ended_takes_no_code_any_more() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.window_is_full(now);
        assert_eq!(offer(&app, Control::Allow), Some(false));
        assert_quiet(&app.action(Action::Allow, now));
        // The way out stays, and does not become the cause.
        assert_disconnects(&app.action(Action::Deny, now));
        finish(&mut app, SpendReason::Denied, now);
        assert_eq!(ended(&app).sentence, Text::SpentWindowCouldNotShow);
    }

    /// The first cause is the true one.
    #[test]
    fn the_watch_is_not_blamed_for_what_was_decided_before() {
        let now = Instant::now();
        let mut app = at_approval(now);
        let effects = app.action(Action::Deny, now);
        assert!(matches!(effects[..], [Effect::Decide(Decision::Deny)]));
        assert_disconnects(&app.window_is_full(now));
        finish(&mut app, SpendReason::Denied, now);
        assert_eq!(ended(&app).sentence, Text::SpentYouRefused);
        // The end was on its way already.
        let mut app = drawn_live(now);
        let reason = EndReason::HelperDisconnected;
        app.event(HostEvent::SessionEnded { reason }, now);
        app.window_is_full(now);
        app.event(spent(SpendReason::SessionEnded), now);
        assert_eq!(ended(&app).sentence, Text::EndHelperEnded);
    }

    #[test]
    fn a_session_that_ends_so_while_files_move_says_what_may_have_left() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(sending(1), now);
        assert_ends_after(&mut app, now);
        finish(&mut app, SpendReason::SessionEnded, now + VIEW_DEADLINE);
        assert_eq!(ended(&app).sentence, Text::EndWindowCouldNotShow);
        assert_eq!(ended(&app).summary.as_ref().unwrap().broken_off, 1);
    }

    /// A host that was told to end is told once, whoever told it.
    #[test]
    fn a_host_that_is_ending_is_not_disconnected_again() {
        let now = Instant::now();
        for action in [Action::Disconnect, Action::CloseWindow] {
            let mut app = drawn_live(now);
            app.event(started(1), now);
            assert_disconnects(&app.action(action, now));
            assert_quiet(&ticks(&mut app, now, now + secs(29)));
            assert_quiet(&app.window_is_full(now + secs(29)));
        }
        let mut app = drawn_live(now);
        app.event(started(1), now);
        app.action(Action::Disconnect, now);
        ticks(&mut app, now, now + secs(29));
        finish(&mut app, SpendReason::SessionEnded, now + secs(29));
        assert_eq!(ended(&app).sentence, Text::EndYouDisconnected);
    }

    #[test]
    fn what_was_owed_of_one_host_is_not_owed_of_the_next() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        finish(&mut app, SpendReason::SessionEnded, now);
        app.tick(now);
        let effects = app.action(Action::NewInvite, now);
        assert!(matches!(effects[..], [Effect::StartHost]), "{effects:?}");
        assert_quiet(&ticks(&mut app, now, now + secs(60)));
    }

    /// Where the system gives no signal, a window that is away cannot be told
    /// from one that hangs. A channel nobody empties needs no signal.
    #[test]
    fn where_the_watch_is_off_the_settings_will_say_so() {
        let now = Instant::now();
        assert!(at_start(now).watches_frames());
        let watch_frames = false;
        let mut app = App::new(
            Start {
                watch_frames,
                ..start()
            },
            now,
        );
        assert!(!app.watches_frames());
        app.action(Action::GetHelp, now);
        app.event(request("anna"), now);
        app.event(active(), now);
        app.event(started(1), now);
        assert_quiet(&ticks(&mut app, now, now + secs(3600)));
        assert_disconnects(&app.window_is_full(now + secs(3600)));
    }

    /// A frame is drawn because the revision rose. If reporting it raised the
    /// revision again, the window would never come to rest.
    #[test]
    fn a_frame_that_is_reported_asks_for_no_other() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        let before = app.revision();
        app.drawn(before, Presence::Asked, now + SECOND);
        assert_eq!(app.revision(), before);
    }
}
