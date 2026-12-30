//! The watch over the window's frames: whether what happens is drawn in time.
//!
//! A window that should draw and does not is no live view. "Should" is what the
//! system says: a window it does not ask to draw, because it is minimised,
//! covered or on another desktop, owes no frame.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use reach_host::HostEvent;

/// How long a frame may be missing: one with what happened, and any frame at all
/// while a session is active. It is counted as [`App::tick`](crate::App::tick)
/// says. Terminal mode has the same limit and is stricter: there output has to
/// be taken in this time too, here it owes no frame of its own.
pub const VIEW_DEADLINE: Duration = Duration::from_secs(10);

/// Between two ticks further apart than this the program may not have run
/// (sleep, a stop signal), so that nobody could draw. That time does not count
/// for the watch, except for its begin if the window says in the first
/// [`TICK_GAP`] that it goes away: the program ran until then. A gap gives back
/// nothing of what was counted before.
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

/// Since when a frame is owed, in counted time.
struct Debt {
    since: Duration,
    /// Whether it had its whole time again when the window came back. It has that
    /// once, and not if it was late already: a presence that flickers must not
    /// keep a window that hangs.
    renewed: bool,
}

impl Debt {
    fn new(since: Duration) -> Self {
        Self {
            since,
            renewed: false,
        }
    }

    fn renew(&mut self, now: Duration) {
        if !self.renewed && !self.is_late(now) {
            *self = Self {
                since: now,
                renewed: true,
            };
        }
    }

    fn is_late(&self, now: Duration) -> bool {
        now.saturating_sub(self.since) >= VIEW_DEADLINE
    }
}

pub(crate) struct Watch {
    /// Not where the system gives no signal to tell the two presences apart.
    on: bool,
    presence: Presence,
    /// The time in which the program is known to have run while the window was
    /// asked to draw, up to `counted_to`.
    counted: Duration,
    counted_to: Option<Instant>,
    ticked: Option<Instant>,
    /// The revisions that say what happens and were not drawn yet, oldest first.
    owed: VecDeque<(u64, Debt)>,
    /// The next frame, whatever is in it, once a session is active.
    any_frame: Option<Debt>,
}

impl Watch {
    pub(crate) fn new(on: bool) -> Self {
        Self {
            on,
            presence: Presence::Asked,
            counted: Duration::ZERO,
            counted_to: None,
            ticked: None,
            owed: VecDeque::new(),
            any_frame: None,
        }
    }

    pub(crate) fn is_on(&self) -> bool {
        self.on
    }

    /// Whether a window that shows nothing now is no live view.
    pub(crate) fn expects_frames(&self) -> bool {
        self.on && self.presence == Presence::Asked
    }

    /// This revision has something the host person has to be able to see.
    pub(crate) fn happened(&mut self, revision: u64, now: Instant) {
        let since = self.counted_at(now);
        let full = self.owed.len() >= MAX_OWED;
        match self.owed.back_mut() {
            // Counted from an earlier moment than its own, never from a later.
            Some((last, _)) if full => *last = revision,
            _ => self.owed.push_back((revision, Debt::new(since))),
        }
    }

    /// A session is active: from now on frames are owed as such, since what it
    /// shows goes on without anything that says so.
    pub(crate) fn session_began(&mut self, now: Instant) {
        let since = self.counted_at(now);
        self.any_frame.get_or_insert(Debt::new(since));
    }

    /// The window drew this revision, and so everything before it.
    pub(crate) fn drew(&mut self, revision: u64, now: Instant) {
        let since = self.counted_at(now);
        self.any_frame = self.any_frame.take().map(|_| Debt::new(since));
        while self
            .owed
            .pop_front_if(|(owed, _)| *owed <= revision)
            .is_some()
        {}
    }

    pub(crate) fn window(&mut self, presence: Presence, now: Instant) {
        if self.presence == presence {
            return;
        }
        self.count(now);
        self.presence = presence;
        if presence == Presence::Asked {
            let counted = self.counted;
            self.debts().for_each(|debt| debt.renew(counted));
        }
    }

    /// Lets time pass. Whether a frame is missing for too long, also if the
    /// window went away since: only time in which it was asked is counted, so it
    /// was late then.
    pub(crate) fn tick(&mut self, now: Instant) -> bool {
        self.count(now);
        self.ticked = self.ticked.max(Some(now));
        let counted = self.counted;
        // What came in a gap was counted from a time that is not counted now.
        self.debts()
            .for_each(|debt| debt.since = debt.since.min(counted));
        self.on && self.debts().any(|debt| debt.is_late(counted))
    }

    /// Nothing is owed of a host that is over.
    pub(crate) fn forget(&mut self) {
        self.owed.clear();
        self.any_frame = None;
    }

    fn debts(&mut self) -> impl Iterator<Item = &mut Debt> {
        let owed = self.owed.iter_mut().map(|(_, debt)| debt);
        owed.chain(&mut self.any_frame)
    }

    /// Never goes back: a report can be older than the last tick, and what was
    /// counted would count again.
    fn count(&mut self, now: Instant) {
        self.counted = self.counted_at(now);
        self.counted_to = self.counted_to.max(Some(now));
    }

    fn counted_at(&self, now: Instant) -> Duration {
        let since = |then: Option<Instant>| {
            then.map_or(Duration::ZERO, |then| now.saturating_duration_since(then))
        };
        if self.presence == Presence::Away || since(self.ticked) > TICK_GAP {
            return self.counted;
        }
        self.counted.saturating_add(since(self.counted_to))
    }
}

/// Whether an event says what happens. Output does not: it can come faster than
/// a window draws, and a session is owed frames without it.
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
    use reach_audit::{Exit, TransferResult};
    use reach_host::SpendReason;

    use super::*;
    use crate::model::tests::{
        active, at_approval, at_invite, at_live, at_start, draw, drawn_live, live, nothing, offer,
        only_disconnects, request, secs, sending, spent, start, started, ticks,
    };
    use crate::screen::Screen;
    use crate::{Action, App, Control, Effect, Report, Start, Text};

    const SECOND: Duration = Duration::from_secs(1);

    fn window(app: &mut App, presence: Presence, now: Instant) {
        nothing(&app.action(Action::Window(presence), now));
    }

    /// Nothing for a second less than `after`, then one disconnect and no other.
    fn ends_after(app: &mut App, from: Instant, after: Duration) {
        nothing(&ticks(app, from, from + after - SECOND));
        only_disconnects(&app.tick(from + after));
        nothing(&ticks(app, from + after, from + after + secs(60)));
    }

    #[test]
    fn a_window_that_draws_nothing_ends_the_session() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        nothing(&ticks(&mut app, now, now + VIEW_DEADLINE - SECOND));
        only_disconnects(&app.tick(now + VIEW_DEADLINE + SECOND));
        assert!(live(&app).disconnecting);
        assert_eq!(offer(&app, Control::Disconnect), Some(false));
    }

    /// Each of them alone, by a window that goes on drawing what was before it.
    #[test]
    fn whatever_says_what_happens_has_to_be_drawn() {
        let now = Instant::now();
        let asked = at_invite(now);
        let approved = at_approval(now);
        let finished = HostEvent::CommandFinished {
            seq: 1,
            exit: Exit::Code(0),
            output_skipped: 0,
        };
        let sent = HostEvent::TransferFinished {
            seq: 2,
            result: TransferResult::Done,
            size: 1,
            sha256: "00".into(),
        };
        let info = HostEvent::InfoSent { seq: 3 };
        let in_session =
            [started(1), finished, sending(2), sent, info].map(|event| (drawn_live(now), event));
        for (mut app, event) in [(asked, request("anna")), (approved, active())]
            .into_iter()
            .chain(in_session)
        {
            draw(&mut app, now);
            let before = app.revision();
            app.event(event, now);
            for second in 1..10 {
                nothing(&app.tick(now + secs(second)));
                app.drawn(before, Presence::Asked, now + secs(second));
            }
            only_disconnects(&app.tick(now + VIEW_DEADLINE));
        }
    }

    #[test]
    fn a_window_that_draws_keeps_its_session() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        for second in 1..=600 {
            let now = now + secs(second);
            app.event(started(second), now);
            nothing(&app.tick(now));
            draw(&mut app, now);
        }
    }

    #[test]
    fn a_window_the_system_does_not_ask_to_draw_keeps_its_session() {
        let now = Instant::now();
        // Said without a frame, and with the last one.
        let mut without = drawn_live(now);
        window(&mut without, Presence::Away, now);
        let mut with = drawn_live(now);
        with.drawn(with.revision(), Presence::Away, now);
        for mut app in [without, with] {
            app.event(started(1), now);
            nothing(&ticks(&mut app, now, now + secs(3600)));
            assert_eq!(offer(&app, Control::Disconnect), Some(true));
        }
    }

    #[test]
    fn coming_back_starts_the_time_again() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        let left = now + secs(9);
        nothing(&ticks(&mut app, now, left));
        window(&mut app, Presence::Away, left);
        let back = now + secs(100);
        nothing(&ticks(&mut app, left, back));
        window(&mut app, Presence::Asked, back);
        nothing(&ticks(&mut app, back, back + secs(5)));
        // Said again it changes nothing.
        window(&mut app, Presence::Asked, back + secs(5));
        ends_after(&mut app, back + secs(5), secs(5));
    }

    /// The bound of the watch: whenever in the second the window is asked, and
    /// whatever a tick finds, a frame is missing for less than twice the deadline
    /// of the time the window was asked, and the time to the next tick.
    #[test]
    fn a_presence_that_flickers_does_not_keep_a_hung_window() {
        let now = Instant::now();
        // From which millisecond of each second the window is asked, for how
        // many. A tick comes at the begin of each second, before any change.
        for (from, length) in [(0, 900), (100, 100), (400, 200), (500, 700), (900, 900)] {
            // Nothing is drawn; and old frames are, which pay for no command.
            for old_frames in [false, true] {
                let mut app = drawn_live(now);
                let before = app.revision();
                app.event(started(1), now);
                let (mut effects, mut asked) = (Vec::new(), Duration::ZERO);
                for tenth in 0..3000 {
                    let ms = tenth * 100;
                    let now = now + Duration::from_millis(ms);
                    if ms % 1000 == 0 {
                        effects.extend(app.tick(now));
                        if !effects.is_empty() {
                            break;
                        }
                    }
                    let is_asked = (ms + 1000 - from) % 1000 < length;
                    if is_asked {
                        window(&mut app, Presence::Asked, now);
                        asked += Duration::from_millis(100);
                        if old_frames {
                            app.drawn(before, Presence::Asked, now);
                        }
                    } else {
                        window(&mut app, Presence::Away, now);
                    }
                }
                only_disconnects(&effects);
                assert!(asked >= VIEW_DEADLINE, "{from} {length}: {asked:?}");
                assert!(
                    asked < VIEW_DEADLINE * 2 + SECOND,
                    "{from} {length}: {asked:?}"
                );
            }
        }
    }

    /// The next tick says so, whether the window is asked then or not.
    #[test]
    fn a_window_that_was_late_when_it_went_away_ends_its_session() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        let last = now + secs(9);
        nothing(&ticks(&mut app, now, last));
        // Late, and coming back gives nothing back then.
        window(&mut app, Presence::Away, now + VIEW_DEADLINE);
        window(&mut app, Presence::Asked, now + VIEW_DEADLINE);
        window(&mut app, Presence::Away, now + VIEW_DEADLINE);
        only_disconnects(&app.tick(now + VIEW_DEADLINE));
    }

    /// The window thread and the driver each stamp the time themselves, so that a
    /// report can be older than the last tick.
    #[test]
    fn a_report_of_an_earlier_time_counts_nothing_twice() {
        let now = Instant::now();
        let used_up = || {
            let mut app = drawn_live(now);
            app.event(started(1), now);
            window(&mut app, Presence::Away, now);
            window(&mut app, Presence::Asked, now);
            nothing(&ticks(&mut app, now, now + secs(5)));
            app
        };
        let mut reported = used_up();
        window(&mut reported, Presence::Away, now + SECOND);
        window(&mut reported, Presence::Asked, now + SECOND);
        // Nor does an older tick make a gap before the next one.
        let mut ticked = used_up();
        nothing(&ticked.tick(now));
        for mut app in [reported, ticked] {
            ends_after(&mut app, now + secs(5), secs(5));
        }
    }

    /// The window said that it went away, so the program ran until then.
    #[test]
    fn the_time_before_the_window_went_away_counts_although_a_gap_follows() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        window(&mut app, Presence::Away, now);
        window(&mut app, Presence::Asked, now);
        window(&mut app, Presence::Away, now + secs(4));
        let woken = now + secs(60);
        nothing(&app.tick(woken));
        window(&mut app, Presence::Asked, woken);
        ends_after(&mut app, woken, secs(6));
    }

    /// Also when it has had its whole time again already.
    #[test]
    fn the_time_away_is_never_counted() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        window(&mut app, Presence::Away, now);
        window(&mut app, Presence::Asked, now);
        let left = now + secs(4);
        nothing(&ticks(&mut app, now, left));
        window(&mut app, Presence::Away, left);
        let back = left + secs(3600);
        nothing(&ticks(&mut app, left, back));
        window(&mut app, Presence::Asked, back);
        ends_after(&mut app, back, secs(6));
    }

    #[test]
    fn a_session_that_is_said_to_begin_again_owes_its_frame_all_the_same() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        nothing(&ticks(&mut app, now, now + secs(5)));
        app.event(active(), now + secs(5));
        ends_after(&mut app, now + secs(5), secs(5));
    }

    /// Whichever is reported first, the frame or that the window is back.
    #[test]
    fn a_frame_after_coming_back_is_enough() {
        let now = Instant::now();
        let mut app = at_invite(now);
        window(&mut app, Presence::Away, now);
        app.event(request("anna"), now);
        draw(&mut app, now + SECOND);
        nothing(&ticks(&mut app, now, now + secs(60)));
        // It is watched again.
        app.event(request("ben"), now + secs(60));
        ends_after(&mut app, now + secs(60), VIEW_DEADLINE);
    }

    #[test]
    fn an_approval_request_nobody_draws_ends_too() {
        let now = Instant::now();
        let mut app = at_invite(now);
        draw(&mut app, now);
        // Before a request no frame is owed.
        let asked = now + secs(60);
        nothing(&ticks(&mut app, now, asked));
        app.event(request("anna"), asked);
        ends_after(&mut app, asked, VIEW_DEADLINE);
        let Screen::Ended(ended) = app.screen() else {
            panic!("{:?}", app.screen());
        };
        assert_eq!(ended.sentence, Text::SpentWindowCouldNotShow);
    }

    #[test]
    fn a_request_while_away_waits_until_the_window_is_asked_again() {
        let now = Instant::now();
        let mut app = at_invite(now);
        window(&mut app, Presence::Away, now);
        let effects = app.event(request("anna"), now);
        assert!(matches!(effects[..], [Effect::RaiseWindow]), "{effects:?}");
        let raised = now + secs(60);
        nothing(&ticks(&mut app, now, raised));
        window(&mut app, Presence::Asked, raised);
        ends_after(&mut app, raised, VIEW_DEADLINE);
    }

    fn output() -> HostEvent {
        HostEvent::CommandOutput {
            seq: 1,
            stderr: false,
            bytes: "out".into(),
        }
    }

    /// Frames come, each behind the newest output.
    #[test]
    fn output_alone_never_trips_the_watch() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        draw(&mut app, now);
        for second in 1..=60 {
            let now = now + secs(second);
            let before = app.revision();
            app.event(output(), now);
            nothing(&app.tick(now));
            app.drawn(before, Presence::Asked, now);
        }
    }

    /// All of a session can be one command.
    #[test]
    fn a_live_session_without_any_frame_ends_whatever_happens_in_it() {
        let now = Instant::now();
        for with_output in [true, false] {
            let mut app = drawn_live(now);
            app.event(started(1), now);
            let last = now + secs(3);
            nothing(&ticks(&mut app, now, last));
            draw(&mut app, last);
            for second in 1..10 {
                if with_output {
                    app.event(output(), last + secs(second));
                }
                nothing(&app.tick(last + secs(second)));
            }
            only_disconnects(&app.tick(last + VIEW_DEADLINE));
        }
    }

    /// A gap is no time in which the window could draw, and gives none back.
    #[test]
    fn a_gap_between_ticks_counts_nothing_and_gives_nothing_back() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        nothing(&ticks(&mut app, now, now + secs(4)));
        let woken = now + secs(64);
        nothing(&app.tick(woken));
        ends_after(&mut app, woken, secs(6));
    }

    #[test]
    fn gaps_that_come_again_and_again_do_not_keep_a_hung_window() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        let quiet = [1000, 2000, 3000, 4000, 9100, 10100, 11100, 12100, 13100];
        for at in quiet.into_iter().chain([18200, 19200]) {
            nothing(&app.tick(now + Duration::from_millis(at)));
        }
        only_disconnects(&app.tick(now + Duration::from_millis(20200)));
    }

    /// What comes in a gap counts from its end.
    #[test]
    fn what_happens_in_a_gap_has_its_whole_time() {
        let now = Instant::now();
        let mut app = at_invite(now);
        draw(&mut app, now);
        app.event(request("anna"), now + secs(4));
        let woken = now + secs(60);
        nothing(&app.tick(woken));
        ends_after(&mut app, woken, VIEW_DEADLINE);
    }

    /// The ticks are the driver's: what the window thread does is none.
    #[test]
    fn a_slow_window_makes_no_gap() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        // Ticks that are late, but not by more than the gap.
        nothing(&app.tick(now + TICK_GAP));
        app.action(Action::ClickInWindow, now + TICK_GAP);
        only_disconnects(&app.tick(now + TICK_GAP * 2));
    }

    /// The first is drawn, and what came since counts from when it came.
    #[test]
    fn a_frame_pays_only_for_what_was_in_it() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        let copied = app.revision();
        let second = now + secs(4);
        nothing(&ticks(&mut app, now, second));
        app.event(started(2), second);
        app.drawn(copied, Presence::Asked, now + secs(8));
        nothing(&ticks(&mut app, second, second + VIEW_DEADLINE - SECOND));
        // One older still takes nothing back and pays for nothing.
        app.drawn(0, Presence::Asked, second + VIEW_DEADLINE - SECOND);
        only_disconnects(&app.tick(second + VIEW_DEADLINE));
    }

    #[test]
    fn a_revision_there_never_was_pays_for_nothing() {
        let now = Instant::now();
        for mut app in [at_invite(now), drawn_live(now)] {
            app.event(request("anna"), now);
            nothing(&ticks(&mut app, now, now + secs(5)));
            app.drawn(app.revision() + 1, Presence::Asked, now + secs(5));
            app.drawn(u64::MAX, Presence::Asked, now + secs(5));
            ends_after(&mut app, now + secs(5), secs(5));
        }
    }

    #[test]
    fn a_clock_that_stands_still_or_goes_back_ends_nothing() {
        let now = Instant::now() + secs(1000);
        let mut app = drawn_live(now);
        app.event(started(1), now);
        for _ in 0..100 {
            nothing(&app.tick(now));
        }
        nothing(&app.tick(now - secs(500)));
    }

    /// The helper chooses how much happens. The time of the oldest counts, and
    /// what is kept of them is bounded.
    #[test]
    fn a_flood_is_kept_in_little_and_ends_in_time() {
        let now = Instant::now();
        let mut watch = Watch::new(true);
        watch.tick(now);
        let many = u64::try_from(MAX_OWED).unwrap() * 3;
        for revision in 1..=many {
            watch.happened(revision, now);
        }
        assert_eq!(watch.owed.len(), MAX_OWED);
        // All but the last are drawn, so something is owed still.
        watch.drew(many - 1, now);
        assert!(!watch.tick(now + TICK_GAP));
        assert!(watch.tick(now + VIEW_DEADLINE));
    }

    #[test]
    fn what_was_owed_of_one_host_is_not_owed_of_the_next() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.event(started(1), now);
        app.event(spent(SpendReason::SessionEnded), now);
        app.report(Report::HostClosed { in_time: true }, now);
        let effects = app.action(Action::NewInvite, now);
        assert!(matches!(effects[..], [Effect::StartHost]), "{effects:?}");
        nothing(&ticks(&mut app, now, now + secs(60)));
    }

    /// A host that was told to end is told once, whoever told it.
    #[test]
    fn a_host_that_is_ending_is_not_disconnected_again() {
        let now = Instant::now();
        for action in [Action::Disconnect, Action::CloseWindow] {
            let mut app = drawn_live(now);
            app.event(started(1), now);
            only_disconnects(&app.action(action, now));
            nothing(&ticks(&mut app, now, now + secs(29)));
            nothing(&app.window_is_full(now + secs(29)));
        }
    }

    /// Where the system gives no signal, a window that is away cannot be told
    /// from one that hangs, also not by a channel that nobody empties.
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
        nothing(&ticks(&mut app, now, now + secs(3600)));
        nothing(&app.window_is_full(now + secs(3600)));
        assert_eq!(offer(&app, Control::Disconnect), Some(true));
    }

    /// A frame is drawn because the revision rose. If reporting it raised the
    /// revision again, the window would never come to rest.
    #[test]
    fn a_frame_that_is_reported_asks_for_no_other() {
        let now = Instant::now();
        let mut app = at_live(now);
        let before = app.revision();
        app.drawn(before, Presence::Asked, now + SECOND);
        assert_eq!(app.revision(), before);
    }
}
