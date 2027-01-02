//! The driver over real hosts of the host core whose helpers, and whose events,
//! come from the test. The clock is paused, and no process is started.
#![allow(clippy::disallowed_methods)] // A panic in such a task is what fails a test.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc as std_mpsc;
use std::task::Poll;
use std::thread;

use reach_client::ipc::frame::State;
use reach_client::{DeviceKey, open};
use reach_host::{Connector, ConnectorError, Host, HostConfig, HostEvents};
use reach_proto::ids::{AccessToken, HostKeyFingerprint, OneTimeSecret, RelayUrl, SessionId};
use reach_proto::invite::Invite;
use reach_proto::limits::{APPROVAL_TIMEOUT, INVITE_TTL};
use tempfile::TempDir;
use tokio::io::DuplexStream;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::time::{advance, sleep};
use zeroize::Zeroizing;

use super::*;
use crate::helping::tests::{CODE, Play, played};
use crate::helping::{HELPER_ORDERS, NOT_FOR_ENDS};
use crate::model::tests::{
    active, at_approval, at_live, drawn_live, invite_ready, request, secs, start, started,
};
use crate::{
    Control, EndFailed, EndedScreen, FRAME_ROWS, InviteState, Language, LiveScreen, NoHelpers,
    Screen, Text, VIEW_DEADLINE,
};

/// Longest a test waits in real time for another thread.
const PATIENCE: Duration = Duration::from_secs(30);

struct Streams(mpsc::Receiver<DuplexStream>);

impl Connector for Streams {
    type Stream = DuplexStream;

    async fn next(&mut self) -> Result<DuplexStream, ConnectorError> {
        self.0.recv().await.ok_or(ConnectorError::Closed)
    }
}

/// What the test puts before the events of the host.
enum Said {
    Event(HostEvent),
    /// One event after the other, never a wait, until it gives none.
    Flood(Box<dyn FnMut() -> Option<HostEvent> + Send>),
    /// The events are over, whatever the host does.
    NoMore,
}

struct TestEvents {
    host: HostEvents,
    said: mpsc::UnboundedReceiver<Said>,
    flood: Option<Box<dyn FnMut() -> Option<HostEvent> + Send>>,
}

impl Events for TestEvents {
    async fn next_event(&mut self) -> Option<HostEvent> {
        loop {
            if let Some(flood) = &mut self.flood {
                if let Some(event) = flood() {
                    return Some(event);
                }
                self.flood = None;
            }
            tokio::select! {
                biased;
                Some(said) = self.said.recv() => match said {
                    Said::Event(event) => return Some(event),
                    Said::Flood(flood) => self.flood = Some(flood),
                    Said::NoMore => return None,
                },
                event = self.host.recv() => return event,
            }
        }
    }
}

/// A host that was started.
struct Started {
    host: HostHandle,
    said: mpsc::UnboundedSender<Said>,
    helpers: mpsc::Sender<DuplexStream>,
}

impl Started {
    fn says(&self, event: HostEvent) {
        self.said.send(Said::Event(event)).ok().unwrap();
    }

    async fn is_closed(&self) {
        // More than the host core takes for its end.
        tokio::time::timeout(secs(60), self.host.closed())
            .await
            .expect("the host is closed");
    }
}

/// What comes of a start.
#[derive(Clone, Copy, PartialEq)]
enum Starts {
    Well,
    Fails,
    /// The driver's task with it.
    Panics,
}

struct TestHosts {
    dir: Arc<TempDir>,
    started: mpsc::UnboundedSender<Started>,
    /// A start waits until this is true.
    may_start: watch::Receiver<bool>,
    starts: Starts,
}

impl Hosts for TestHosts {
    type Events = TestEvents;

    async fn start(&mut self, setup: &RelaySetup) -> Result<(HostHandle, TestEvents), HostError> {
        self.may_start.wait_for(|may| *may).await.unwrap();
        match self.starts {
            Starts::Well => {}
            Starts::Fails => return Err(HostError::Randomness),
            Starts::Panics => panics(),
        }
        let config = HostConfig {
            relay: setup.relay.clone(),
            access_token: None,
            audit_dir: self.dir.path().join("logs"),
            command_files: Some(self.dir.path().join("command_files")),
        };
        let (helpers, streams) = mpsc::channel(4);
        let (host, events) = Host::start_with(config, Streams(streams)).await?;
        let (said, says) = mpsc::unbounded_channel();
        let started = Started {
            host: host.clone(),
            said,
            helpers,
        };
        self.started.send(started).ok().unwrap();
        let events = TestEvents {
            host: events,
            said: says,
            flood: None,
        };
        Ok((host, events))
    }
}

/// Without a word on the output of the test.
fn panics() -> ! {
    std::panic::resume_unwind(Box::new("in a test"))
}

fn setup() -> RelaySetup {
    RelaySetup {
        relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
        access_token: None,
    }
}

struct Rig {
    driver: Driver,
    window: mpsc::Receiver<Effect>,
    started: mpsc::UnboundedReceiver<Started>,
    may_start: watch::Sender<bool>,
    dir: Arc<TempDir>,
}

impl Rig {
    fn new() -> Self {
        Self::with(8, Starts::Well, || {})
    }

    /// `room` is how many effects the window's channel holds.
    fn with(room: usize, how: Starts, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let app = App::new(start(), tokio::time::Instant::now().into_std());
        Self::of_app(app, NoHelpers, room, how, wake)
    }

    fn of_app(
        app: App,
        helpers: impl Helpers,
        room: usize,
        how: Starts,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let dir = Arc::new(tempfile::tempdir().unwrap());
        let (to_window, window) = mpsc::channel(room);
        let (started, starts) = mpsc::unbounded_channel();
        let (may_start, may) = watch::channel(true);
        let hosts = TestHosts {
            dir: dir.clone(),
            started,
            may_start: may,
            starts: how,
        };
        Self {
            driver: Driver::spawn(app, hosts, helpers, Some(setup()), to_window, wake),
            window,
            started: starts,
            may_start,
            dir,
        }
    }

    fn frame(&self) -> Frame {
        self.driver.frame(0..FRAME_ROWS)
    }

    /// Waits, in the paused time, for a frame that shows this.
    async fn until(&self, what: &str, shows: impl Fn(&Frame) -> bool) -> Frame {
        for _ in 0..20_000 {
            let frame = self.frame();
            if shows(&frame) {
                return frame;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("never on the screen: {what}");
    }

    async fn host(&mut self) -> Started {
        self.started.recv().await.expect("a host is started")
    }

    /// Up to the invite.
    async fn invited(&mut self) -> Started {
        self.driver.act(Action::GetHelp);
        let host = self.host().await;
        self.until("the invite", |frame| invite(frame).is_some())
            .await;
        host
    }

    /// Up to a session that was drawn.
    async fn live(&mut self) -> Started {
        let host = self.invited().await;
        host.says(request("anna"));
        host.says(active());
        self.until("the live view", |frame| live(frame).is_some())
            .await;
        while self.window.try_recv().is_ok() {}
        self.draws();
        host
    }

    fn draws(&self) {
        self.driver.drawn(self.frame().revision, Presence::Asked);
    }

    async fn over(&self) -> EndedScreen {
        self.until("that the host is closed", |frame| {
            offers(frame, Control::NewInvite) == Some(true)
        })
        .await;
        assert!(!self.driver.has_host());
        ended(&self.frame()).expect("the end screen")
    }
}

fn invite(frame: &Frame) -> Option<String> {
    match &frame.screen {
        Screen::Invite(screen) => match &screen.state {
            InviteState::Ready { invite, .. } => Some(invite.to_string()),
            _ => None,
        },
        _ => None,
    }
}

fn live(frame: &Frame) -> Option<LiveScreen> {
    match &frame.screen {
        Screen::Live(live) => Some(live.clone()),
        _ => None,
    }
}

fn ended(frame: &Frame) -> Option<EndedScreen> {
    match &frame.screen {
        Screen::Ended(ended) => Some(ended.clone()),
        _ => None,
    }
}

fn offers(frame: &Frame, control: Control) -> Option<bool> {
    let mut offers = frame.offers.iter();
    offers
        .find(|offer| offer.control == control)
        .map(|offer| offer.enabled)
}

fn info(seq: u64) -> HostEvent {
    HostEvent::InfoSent { seq }
}

/// The model of an app without its task, for what a test has to do in between.
fn alone(app: App) -> (Driver, mpsc::Receiver<Order>, mpsc::Receiver<Effect>) {
    let (to_window, window) = mpsc::channel(8);
    let (shared, orders) = Shared::new(app, Some(setup()), to_window, || {});
    (Driver(Arc::new(shared)), orders, window)
}

/// A thread that holds the model's lock until this is dropped.
struct Held(Option<(std_mpsc::Sender<()>, thread::JoinHandle<()>)>);

impl Held {
    fn model(driver: &Driver) -> Self {
        let driver = driver.clone();
        let (release, released) = std_mpsc::channel();
        let (told, holds) = std_mpsc::channel();
        let thread = thread::spawn(move || {
            let _model = lock(&driver.0.model);
            told.send(()).unwrap();
            let _ = released.recv();
        });
        holds.recv_timeout(PATIENCE).unwrap();
        Self(Some((release, thread)))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some((release, thread)) = self.0.take() {
            drop(release);
            thread.join().unwrap();
        }
    }
}

// Events, frames and ticks, whatever the window does.

#[tokio::test(start_paused = true)]
async fn events_are_taken_while_nobody_draws() {
    let mut rig = Rig::with(1, Starts::Well, || {});
    let host = rig.invited().await;
    let began = tokio::time::Instant::now();
    let before = rig.frame().revision;
    // Each of them raises the window, which takes nothing.
    for _ in 0..1000 {
        host.says(request("anna"));
    }
    host.says(active());
    rig.until("the live view", |frame| live(frame).is_some())
        .await;
    assert!(rig.frame().revision > before + 1000);
    for seq in 1..=1000 {
        host.says(info(seq));
    }
    rig.until("every row", |frame| frame.total_rows == 1000)
        .await;
    assert!(began.elapsed() < TICK, "something was waited for");
}

#[tokio::test(start_paused = true)]
async fn a_frame_is_a_copy_and_the_lock_is_free_while_it_is_drawn() {
    let mut rig = Rig::new();
    let host = rig.live().await;
    let driver = rig.driver.clone();
    let (done, until_done) = std_mpsc::channel::<()>();
    let (told, has_one) = std_mpsc::channel();
    let window = thread::spawn(move || {
        let frame = driver.frame(0..FRAME_ROWS);
        told.send(()).unwrap();
        let _ = until_done.recv();
        frame.total_rows
    });
    has_one.recv_timeout(PATIENCE).unwrap();

    let began = tokio::time::Instant::now();
    host.says(started(1));
    rig.until("the command", |frame| frame.total_rows > 0).await;
    // Nothing is drawn any more, so the watch ends the session.
    rig.until("the end", |frame| {
        live(frame).is_none_or(|live| live.disconnecting)
    })
    .await;
    assert!(began.elapsed() <= VIEW_DEADLINE + TICK * 2);
    assert_eq!(rig.over().await.sentence, Text::EndWindowCouldNotShow);
    host.is_closed().await;
    drop(done);
    assert_eq!(window.join().unwrap(), 0, "a copy does not change");
}

/// The function that wakes it never returns, and its channel is full.
#[tokio::test(start_paused = true)]
async fn ticks_go_on_while_the_window_thread_hangs() {
    let (release, released) = std_mpsc::channel::<()>();
    let released = Mutex::new(released);
    let went_on = Arc::new(AtomicBool::new(false));
    let gave_up = went_on.clone();
    let mut rig = Rig::with(1, Starts::Well, move || {
        // Not for ever, and only once, or a driver that waits for it would hang the
        // test. Everything else here takes no real time.
        if gave_up.load(Ordering::SeqCst) {
            return;
        }
        let hung = lock(&released).recv_timeout(PATIENCE);
        gave_up.store(
            hung == Err(std_mpsc::RecvTimeoutError::Timeout),
            Ordering::SeqCst,
        );
    });
    rig.driver.act(Action::SetLanguage(Language::De));
    let host = rig.invited().await;
    host.says(request("anna"));
    host.says(active());
    rig.until("the live view", |frame| live(frame).is_some())
        .await;
    let began = tokio::time::Instant::now();
    for second in 1..VIEW_DEADLINE.as_secs() - 1 {
        rig.until("the next second", |frame| {
            live(frame).is_some_and(|live| live.since >= secs(second))
        })
        .await;
    }
    rig.until("the end", |frame| {
        live(frame).is_none_or(|live| live.disconnecting)
    })
    .await;
    assert!(began.elapsed() <= VIEW_DEADLINE + TICK * 2);
    host.is_closed().await;
    assert!(!went_on.load(Ordering::SeqCst), "the driver waited for it");
    drop(release);
}

#[tokio::test(start_paused = true)]
async fn a_window_that_was_away_gets_the_newest_frame_only() {
    let (release, released) = std_mpsc::channel::<()>();
    let released = Mutex::new(released);
    let wakes = Arc::new(AtomicUsize::new(0));
    let (woken, wakes_seen) = std_mpsc::channel();
    let counted = wakes.clone();
    let mut rig = Rig::with(8, Starts::Well, move || {
        counted.fetch_add(1, Ordering::SeqCst);
        let _ = woken.send(());
        let _ = lock(&released).recv();
    });
    rig.driver.act(Action::Window(Presence::Away));
    let host = rig.invited().await;
    host.says(request("anna"));
    host.says(active());
    for seq in 1..=1000 {
        host.says(info(seq));
    }
    let newest = rig
        .until("every row", |frame| frame.total_rows == 1000)
        .await;
    wakes_seen.recv_timeout(PATIENCE).unwrap();
    assert_eq!(wakes.load(Ordering::SeqCst), 1, "it did not return yet");
    // Nothing was kept for it but what it has to do.
    assert!(matches!(rig.window.try_recv(), Ok(Effect::RaiseWindow)));
    assert!(rig.window.try_recv().is_err());
    assert_eq!(newest.revision, rig.frame().revision);
    // All it missed is one wake.
    drop(release);
    wakes_seen.recv_timeout(PATIENCE).unwrap();
    assert!(wakes_seen.recv_timeout(Duration::from_millis(50)).is_err());
}

#[tokio::test(start_paused = true)]
async fn ticks_come_once_a_second() {
    let mut rig = Rig::new();
    let _host = rig.live().await;
    let shown = || live(&rig.frame()).unwrap().since;
    let first = shown();
    for second in 1..=8 {
        sleep(TICK).await;
        let passed = shown() - first;
        assert!(
            passed + TICK > secs(second) && passed <= secs(second),
            "{passed:?}"
        );
    }
}

/// Counted in events, since the time a machine takes for them is its own.
#[tokio::test(start_paused = true)]
async fn a_flood_holds_up_neither_a_tick_nor_a_disconnect() {
    const EACH: Duration = Duration::from_millis(100);
    const ALL: usize = 10_000;
    for person_disconnects_at in [None, Some(50)] {
        let mut rig = Rig::new();
        let host = rig.live().await;
        host.says(started(1));
        rig.until("the command", |frame| frame.total_rows > 0).await;
        let driver = rig.driver.clone();
        let ended_at = Arc::new(AtomicUsize::new(0));
        let (told, mut taken) = (ended_at.clone(), 0);
        let flood = move || {
            // The time goes on, and nothing waits for it.
            let mut passing = pin!(advance(EACH));
            let mut nobody = std::task::Context::from_waker(std::task::Waker::noop());
            let _: Poll<()> = passing.as_mut().poll(&mut nobody);
            taken += 1;
            if person_disconnects_at == Some(taken) {
                driver.act(Action::Disconnect);
            }
            let over = live(&driver.frame(0..0)).is_none_or(|live| live.disconnecting);
            if over || taken == ALL {
                told.store(taken, Ordering::SeqCst);
                return None;
            }
            Some(HostEvent::CommandOutput {
                seq: 1,
                stderr: false,
                bytes: vec![b'\r'; 64 * 1024].into(),
            })
        };
        host.said.send(Said::Flood(Box::new(flood))).ok().unwrap();
        host.is_closed().await;
        let ended_at = ended_at.load(Ordering::SeqCst);
        let at_most = match person_disconnects_at {
            Some(at) => at,
            None => ((VIEW_DEADLINE + TICK * 2).as_millis() / EACH.as_millis()) as usize,
        };
        assert!((1..=at_most).contains(&ended_at), "after {ended_at} events");
    }
}

#[test]
fn whoever_waits_for_the_model_is_next() {
    const HOLDS: usize = 2000;
    let (driver, _orders, _window) = alone(at_live(Instant::now()));
    let (enough, held) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicUsize::new(0)),
    );
    let task = thread::spawn({
        let (driver, enough, held) = (driver.clone(), enough.clone(), held.clone());
        move || {
            while !enough.load(Ordering::SeqCst) && held.load(Ordering::SeqCst) < HOLDS {
                driver.0.change(|_, _| {
                    held.fetch_add(1, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(1));
                    Vec::new()
                });
            }
        }
    });
    while held.load(Ordering::SeqCst) == 0 {
        thread::yield_now();
    }
    for _ in 0..20 {
        let _ = driver.frame(0..1);
    }
    let holds = held.load(Ordering::SeqCst);
    enough.store(true, Ordering::SeqCst);
    task.join().unwrap();
    // About one for each. The rest is for a machine that is busy.
    assert!(holds < HOLDS / 2, "20 frames waited for {holds} holds");
}

/// Or a report that waited would be older than what the model has seen, and time
/// that was counted would be lost.
#[tokio::test(start_paused = true)]
async fn a_time_is_taken_only_once_the_model_is_there() {
    type Call = (&'static str, fn(&Driver));
    let calls: [Call; 4] = [
        ("act", |driver| driver.act(Action::ClickInWindow)),
        ("report", |driver| {
            driver.report(Report::LanguageStored(Ok(())))
        }),
        ("tick", |driver| driver.0.tick()),
        ("drawn", |driver| driver.drawn(0, Presence::Asked)),
    ];
    for (name, call) in calls {
        let began = tokio::time::Instant::now().into_std();
        let (driver, _orders, _window) = alone(drawn_live(began));
        let held = Held::model(&driver);
        let (caller, runtime) = (driver.clone(), Handle::current());
        let waiting = thread::spawn(move || {
            // For the paused clock.
            let _entered = runtime.enter();
            call(&caller);
        });
        let since = Instant::now();
        while driver.0.gate.try_lock().is_ok() {
            assert!(since.elapsed() < PATIENCE, "{name} does not wait its turn");
            thread::yield_now();
        }
        advance(secs(4)).await;
        drop(held);
        waiting.join().unwrap();
        if name == "drawn" {
            // The next frame is owed from then on.
            let mut model = lock(&driver.0.model);
            for second in 5..14 {
                assert!(model.app.tick(began + secs(second)).is_empty(), "{second}");
            }
            assert!(!model.app.tick(began + secs(14)).is_empty());
        } else {
            let since = live(&driver.frame(0..0)).unwrap().since;
            assert_eq!(since, secs(4), "{name}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_frame_has_a_bounded_part_of_the_rows() {
    let mut rig = Rig::new();
    let host = rig.live().await;
    assert_eq!(rig.frame().total_rows, 0);
    let many = FRAME_ROWS * 2;
    for seq in 0..many {
        host.says(info(seq as u64));
    }
    rig.until("every row", |frame| frame.total_rows == many)
        .await;
    for (asked, first, count) in [
        (0..usize::MAX, 0, FRAME_ROWS),
        (many - 3..usize::MAX, many - 3, 3),
        (7..9, 7, 2),
        (many + 5..many + 9, many, 0),
        #[allow(clippy::reversed_empty_ranges)]
        (9..7, 9, 0),
    ] {
        let frame = rig.driver.frame(asked.clone());
        assert_eq!((frame.first_row, frame.rows.len()), (first, count));
        assert!(frame.follows_end && frame.top.is_none());
    }
    // Where it stands still, from the same moment as the rows.
    let top = rig.driver.frame(5..6).rows.first().map(|row| row.id);
    rig.driver.act(Action::Scrolled { at_end: false, top });
    let frame = rig.driver.frame(0..1);
    assert_eq!((frame.follows_end, frame.top), (false, Some(5)));
}

// The effects of the window.

#[tokio::test(start_paused = true)]
async fn a_raise_that_finds_no_place_is_offered_until_it_is_taken() {
    let mut rig = Rig::with(1, Starts::Well, || {});
    let host = rig.invited().await;
    rig.driver.act(Action::SetLanguage(Language::De));
    host.says(request("anna"));
    rig.until("the request", |frame| {
        matches!(frame.screen, Screen::Approval(_))
    })
    .await;
    // Of what a person asked for since, the newest of each kind waits as well.
    rig.driver.act(Action::SetLanguage(Language::En));
    rig.driver.act(Action::SetLanguage(Language::De));
    sleep(TICK * 3).await;
    let mut taken = Vec::new();
    for _ in 0..3 {
        taken.push(rig.window.try_recv().expect("something for the window"));
        assert!(rig.window.try_recv().is_err());
        sleep(TICK).await;
    }
    assert!(
        matches!(
            taken[..],
            [
                Effect::StoreLanguage(Language::De),
                Effect::RaiseWindow,
                Effect::StoreLanguage(Language::De)
            ]
        ),
        "{taken:?}"
    );
    assert!(rig.window.try_recv().is_err(), "each of them once");
}

#[tokio::test(start_paused = true)]
async fn an_invite_that_is_spent_is_not_copied_any_more() {
    let mut rig = Rig::with(1, Starts::Well, || {});
    let _host = rig.invited().await;
    rig.driver.act(Action::SetLanguage(Language::De));
    rig.driver.act(Action::CopyInvite);
    rig.driver.act(Action::Cancel);
    assert!(matches!(
        rig.window.try_recv(),
        Ok(Effect::StoreLanguage(_))
    ));
    sleep(TICK * 2).await;
    assert!(
        rig.window.try_recv().is_err(),
        "a spent invite was handed on"
    );
}

/// Whoever comes back to another screen has something of their own on the clipboard.
#[test]
fn a_path_is_not_copied_once_its_screen_is_gone() {
    let live = Screen::Live(crate::LiveScreen {
        label: reach_text::Shown::new(),
        since: Duration::ZERO,
        commands: 0,
        files: 0,
        disconnecting: false,
        audit_log: None,
        folder: None,
        folder_copied: true,
    });
    let settings = Screen::Settings(crate::SettingsScreen {
        relay: None,
        beside: Vec::new(),
        log_folder: reach_text::Shown::new(),
        folder_copied: true,
        version: "1.2.3",
        frames_watched: true,
        command_line: crate::CommandLine::NotShipped,
        problems: Vec::new(),
    });
    // The path, and the line for the command line.
    for (screen, is_copied) in [
        (live, [true, false]),
        (settings, [true, true]),
        (Screen::Closing, [false, false]),
    ] {
        let effects = [
            Effect::CopyPath("/logs".to_owned()),
            Effect::CopyText("a line"),
        ];
        for (effect, is_copied) in effects.into_iter().zip(is_copied) {
            let mut kept = super::for_window::ForWindow::default();
            kept.keep(effect);
            kept.shows(&screen);
            let (to_window, mut window) = mpsc::channel(1);
            assert_eq!(kept.offer(&to_window).sent, is_copied);
            assert_eq!(window.try_recv().is_ok(), is_copied);
        }
    }
}

/// A token is for the field of one screen, and for no other that comes later.
#[test]
fn a_token_for_a_field_goes_with_its_screen() {
    let relay = Screen::HelperRelay(crate::HelperRelayScreen {
        address: "wss://own.example".to_owned(),
        state: crate::RelayEntry::Entering { wrong: None },
        came_from: crate::CameFrom::Start,
        problems: Vec::new(),
    });
    for (screen, is_sent) in [(relay, true), (Screen::Closing, false)] {
        let mut kept = super::for_window::ForWindow::default();
        kept.keep(Effect::FillToken(AccessToken::parse("a-token").unwrap()));
        kept.shows(&screen);
        let (to_window, mut window) = mpsc::channel(1);
        assert_eq!(kept.offer(&to_window).sent, is_sent);
        assert_eq!(window.try_recv().is_ok(), is_sent);
    }
}

/// It holds the access token, and the press was on Prepare.
#[test]
fn the_setup_text_for_the_window_is_dropped_when_prepare_is_left() {
    let now = Instant::now();
    let mut prepare = App::new(start(), now);
    prepare.action(Action::GiveHelp, now);
    assert!(matches!(prepare.screen(), Screen::Prepare(_)));
    let name = crate::SessionName::parse("anna").unwrap();
    let work = Screen::Work(crate::WorkScreen {
        name,
        since: None,
        counts: None,
        sentence: Err(crate::NoSentence),
        log: crate::LogShown::Looking,
    });
    // The setup text is on the first of them alone, and the sentence on the second.
    for (screen, copies, raises, tells) in [
        (prepare.screen(), true, false, false),
        (&work, false, true, true),
        (&Screen::Closing, false, false, false),
    ] {
        for (effect, is_sent) in [
            (Effect::CopySetupText("made up".to_owned().into()), copies),
            (Effect::RaiseWindow, raises),
            (Effect::CopySentence("made up".to_owned()), tells),
        ] {
            let mut kept = super::for_window::ForWindow::default();
            kept.keep(effect);
            kept.shows(screen);
            let (to_window, mut window) = mpsc::channel(1);
            assert_eq!(kept.offer(&to_window).sent, is_sent);
            assert_eq!(window.try_recv().is_ok(), is_sent);
        }
    }
}

/// The helper's task is gone. The person is told at once that it came to nothing, and not
/// after the time that an answer has.
#[tokio::test(start_paused = true)]
async fn an_end_that_the_task_cannot_take_is_told_as_not_answered() {
    let app = App::new(start(), tokio::time::Instant::now().into_std());
    let (driver, _orders, _window) = alone(app);
    driver.0.for_helpers.closes();
    let name = crate::SessionName::parse("anna").unwrap();
    let listed = vec![crate::Listed {
        name,
        state: crate::SessionState::Active,
    }];
    let now = tokio::time::Instant::now().into_std();
    let effects = lock(&driver.0.model)
        .app
        .helper(HelperReport::Listed(listed), now);
    assert!(effects.is_empty(), "{effects:?}");
    advance(secs(2)).await;
    driver.act(Action::ShowSession(name));
    assert!(matches!(driver.frame(0..0).screen, Screen::Work(_)));
    driver.act(Action::Disconnect);
    let Screen::SessionEnding(ending) = driver.frame(0..0).screen else {
        panic!("it is not being ended");
    };
    assert_eq!(ending.failed, Some(EndFailed::NoAnswer));
    assert!(ending.may_go_back);
}

#[tokio::test(start_paused = true)]
async fn a_channel_that_filled_while_away_ends_nothing_when_the_window_comes_back() {
    let mut rig = Rig::with(1, Starts::Well, || {});
    let host = rig.invited().await;
    rig.draws();
    rig.driver.act(Action::Window(Presence::Away));
    rig.driver.act(Action::SetLanguage(Language::De));
    host.says(request("anna"));
    rig.until("the request", |frame| {
        matches!(frame.screen, Screen::Approval(_))
    })
    .await;
    rig.driver.act(Action::Window(Presence::Asked));
    sleep(TICK * 5).await;
    let asked = matches!(rig.frame().screen, Screen::Approval(_));
    assert!(asked, "ended without its 10 seconds");
    // It drew, and took nothing all the same: that is a window that hangs.
    rig.draws();
    sleep(TICK * 2).await;
    assert_eq!(rig.over().await.sentence, Text::SpentWindowCouldNotShow);
}

#[tokio::test(start_paused = true)]
async fn a_window_that_dropped_its_channel_has_no_host() {
    let mut rig = Rig::new();
    let host = rig.live().await;
    // Not for want of a frame.
    rig.driver.act(Action::Window(Presence::Away));
    let (_, nobody) = mpsc::channel(1);
    drop(std::mem::replace(&mut rig.window, nobody));
    host.is_closed().await;
    sleep(TICK).await;
    assert!(!rig.driver.has_host());
}

/// Only the driver knows that.
#[tokio::test(start_paused = true)]
async fn the_window_cannot_say_that_a_host_is_closed() {
    let mut rig = Rig::new();
    let _host = rig.live().await;
    rig.driver.act(Action::Disconnect);
    rig.driver.report(Report::HostClosed { in_time: true });
    rig.driver
        .report(Report::StartFailed(HostError::Randomness));
    assert_ne!(offers(&rig.frame(), Control::NewInvite), Some(true));
    assert!(rig.driver.has_host());
    rig.over().await;
}

// Starting and ending hosts.

#[tokio::test(start_paused = true)]
async fn cancel_while_starting_drops_the_start() {
    for starts in [Starts::Well, Starts::Fails] {
        let mut rig = Rig::with(8, starts, || {});
        rig.may_start.send_replace(false);
        rig.driver.act(Action::GetHelp);
        sleep(TICK).await;
        rig.driver.act(Action::Cancel);
        assert_eq!(offers(&rig.frame(), Control::GetHelp), Some(false));
        sleep(TICK).await;
        assert_eq!(offers(&rig.frame(), Control::GetHelp), Some(false));
        rig.may_start.send_replace(true);
        if starts == Starts::Well {
            rig.host().await.is_closed().await;
        }
        rig.until("that another can be started", |frame| {
            assert!(matches!(frame.screen, Screen::Start(_)), "it was shown");
            offers(frame, Control::GetHelp) == Some(true)
        })
        .await;
        assert!(!rig.driver.has_host());
    }
}

#[tokio::test(start_paused = true)]
async fn disconnect_now_while_starting_ends_the_host_that_arrives_later() {
    let mut rig = Rig::new();
    rig.may_start.send_replace(false);
    rig.driver.act(Action::GetHelp);
    sleep(TICK).await;
    assert!(rig.driver.has_host());
    rig.driver.disconnect_now();
    rig.driver.disconnect_now();
    rig.may_start.send_replace(true);
    let host = rig.host().await;
    host.is_closed().await;
    rig.over().await;
}

#[tokio::test(start_paused = true)]
async fn a_start_that_fails_says_why() {
    let rig = Rig::with(8, Starts::Fails, || {});
    rig.driver.act(Action::GetHelp);
    assert_eq!(rig.over().await.sentence, Text::StartRandomness);
}

/// It has its end screen already, which must not wait for a host for ever.
#[tokio::test(start_paused = true)]
async fn a_start_that_was_given_up_and_fails_makes_room_for_the_next() {
    let mut rig = Rig::with(1, Starts::Fails, || {});
    rig.may_start.send_replace(false);
    rig.driver.act(Action::GetHelp);
    rig.draws();
    // The second finds no place in the channel of a window that draws.
    rig.driver.act(Action::SetLanguage(Language::De));
    rig.driver.act(Action::SetLanguage(Language::En));
    assert!(ended(&rig.frame()).is_some());
    while rig.window.try_recv().is_ok() {}
    rig.may_start.send_replace(true);
    rig.over().await;
}

#[tokio::test(start_paused = true)]
async fn without_a_setup_text_no_host_is_started() {
    let mut rig = Rig::new();
    rig.driver.set_setup(None);
    rig.driver.act(Action::GetHelp);
    assert!(!rig.driver.has_host());
    rig.over().await;
    rig.driver.set_setup(Some(setup()));
    rig.driver.act(Action::NewInvite);
    rig.host().await;
}

/// The panic happens while the lock of the model is held.
#[tokio::test(start_paused = true)]
async fn a_panic_inside_the_model_still_disconnects() {
    let mut rig = Rig::new();
    let host = rig.live().await;
    let driver = rig.driver.clone();
    let panics = thread::spawn(move || {
        driver.0.change(|_, _| panics());
    });
    assert!(panics.join().is_err());
    assert!(rig.driver.0.model.is_poisoned());
    rig.driver.disconnect_now();
    host.is_closed().await;
    // And the screen goes on.
    rig.over().await;
}

/// A panic hook runs while the panicking thread still holds what it held.
#[tokio::test(start_paused = true)]
async fn disconnect_now_waits_for_no_lock_of_the_model() {
    let mut rig = Rig::new();
    let host = rig.live().await;
    let held = Held::model(&rig.driver);
    let (told, returned) = std_mpsc::channel();
    let driver = rig.driver.clone();
    let exits = thread::spawn(move || {
        driver.disconnect_now();
        told.send(()).unwrap();
    });
    let returned = returned.recv_timeout(PATIENCE);
    drop(held);
    exits.join().unwrap();
    assert!(returned.is_ok(), "it waited for the model");
    host.is_closed().await;
}

#[tokio::test(start_paused = true)]
async fn a_new_invite_waits_for_the_old_host_to_close() {
    let mut rig = Rig::new();
    let host = rig.live().await;
    // Its last word, while it runs still.
    host.says(HostEvent::InviteSpent {
        reason: reach_host::SpendReason::SessionEnded,
    });
    rig.until("the end", |frame| ended(frame).is_some()).await;
    assert_eq!(offers(&rig.frame(), Control::NewInvite), Some(false));
    rig.driver.act(Action::NewInvite);
    sleep(TICK * 2).await;
    assert!(rig.started.try_recv().is_err(), "a second host beside it");
    host.host.disconnect_now();
    rig.over().await;
    rig.driver.act(Action::NewInvite);
    rig.host().await;
    rig.until("the next invite", |frame| invite(frame).is_some())
        .await;
}

/// Whatever is said late of a host that is over, or that was dropped, is not
/// taken for the one after it.
#[tokio::test(start_paused = true)]
async fn a_late_word_of_an_old_host_changes_nothing_for_a_new_one() {
    let mut rig = Rig::new();
    let first = rig.invited().await;
    let old = lock(&rig.driver.0.place).number;
    rig.driver.act(Action::Cancel);
    first.is_closed().await;
    rig.until("Start", |frame| {
        offers(frame, Control::GetHelp) == Some(true)
    })
    .await;
    rig.may_start.send_replace(false);
    rig.driver.act(Action::GetHelp);
    assert!(!rig.driver.0.arrived(old, &first.host), "while it starts");
    rig.may_start.send_replace(true);
    let second = rig.host().await;
    second.says(request("anna"));
    second.says(active());
    rig.until("the live view", |frame| live(frame).is_some())
        .await;
    let before = rig.frame().revision;
    rig.driver.0.closed(old, None);
    rig.driver.0.closed(old, Some(HostError::Randomness));
    rig.driver.0.not_closed(old);
    rig.driver.0.event(old, started(1));
    assert!(!rig.driver.0.arrived(old, &first.host));
    let frame = rig.frame();
    assert_eq!(frame.revision, before);
    assert!(rig.driver.has_host());
    assert_eq!(offers(&frame, Control::Disconnect), Some(true));
}

/// Told to end right before it was closed anyway, the next host would have less
/// than its time to close.
#[tokio::test(start_paused = true)]
async fn the_time_to_close_of_an_old_host_does_not_run_for_a_new_one() {
    let (driver, orders, _window) = alone(at_live(Instant::now()));
    let mut task = Task::new(driver.0.clone(), orders);
    let (old, new) = (HostNumber(1), HostNumber(2));
    for at in [None, Some(new)] {
        task.number = at;
        task.take(Step::Order(Order::Closing(old))).await;
        assert!(task.closed_by.is_none());
    }
    task.take(Step::Order(Order::Closing(new))).await;
    assert!(task.closed_by.is_some());
}

/// The model never asks for it. If it did, the first would run without a screen.
#[tokio::test(start_paused = true)]
async fn a_host_never_loses_its_place_to_another() {
    let (driver, mut orders, _window) = alone(at_live(Instant::now()));
    let setup = Some(Arc::new(setup()));
    assert!(driver.0.start(setup.clone()));
    assert!(!driver.0.start(setup.clone()));
    assert!(matches!(orders.try_recv(), Ok(Order::Start(..))));
    assert!(orders.try_recv().is_err());
    // Nor is there one that nobody starts.
    let (driver, orders, _window) = alone(at_live(Instant::now()));
    drop(orders);
    assert!(!driver.0.start(setup));
    assert!(!driver.has_host());
}

#[tokio::test(start_paused = true)]
async fn a_disconnect_is_answered_after_the_last_event() {
    let mut rig = Rig::new();
    let host = rig.live().await;
    // They wait when the person disconnects.
    for seq in 1..=500 {
        host.says(started(seq));
    }
    rig.driver.act(Action::Disconnect);
    rig.until("that the host is closed", |frame| {
        offers(frame, Control::NewInvite) == Some(true)
    })
    .await;
    let end = ended(&rig.frame()).unwrap();
    assert_eq!(end.summary.unwrap().commands, 500);
    assert_eq!(end.access, Some(Text::NobodyHasAccess));
    assert_eq!(end.sentence, Text::EndYouDisconnected);
}

/// Its events end and nothing says why, as when the host core panics.
#[tokio::test(start_paused = true)]
async fn a_host_that_dies_without_a_word_is_over_on_the_screen_too() {
    for closes in [false, true] {
        let mut rig = Rig::new();
        let host = rig.live().await;
        host.said.send(Said::NoMore).ok().unwrap();
        if closes {
            rig.driver.act(Action::CloseWindow);
            sleep(TICK).await;
            assert!(!rig.driver.has_host());
            assert!(matches!(rig.window.try_recv(), Ok(Effect::Exit)));
            assert!(rig.window.try_recv().is_err(), "closed more than once");
        } else {
            let end = rig.over().await;
            assert_eq!(end.sentence, Text::EndProgramError);
            assert_eq!(end.access, Some(Text::NobodyHasAccess));
        }
        host.is_closed().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_host_that_does_not_close_in_time_is_said_and_blocks_the_next() {
    let mut rig = Rig::new();
    rig.may_start.send_replace(false);
    rig.driver.act(Action::GetHelp);
    rig.driver.act(Action::Cancel);
    sleep(CLOSE_TIMEOUT - TICK).await;
    assert!(matches!(rig.frame().screen, Screen::Start(_)));
    sleep(TICK * 2).await;
    let end = ended(&rig.frame()).expect("that it is not closed");
    assert_eq!(end.sentence, Text::NotClosedInTime);
    assert_eq!(offers(&rig.frame(), Control::NewInvite), Some(false));
    rig.may_start.send_replace(true);
    rig.host().await.is_closed().await;
    rig.over().await;
}

#[tokio::test(start_paused = true)]
async fn closing_the_window_exits_once_the_host_is_closed() {
    let mut rig = Rig::new();
    let host = rig.live().await;
    rig.driver.act(Action::CloseWindow);
    assert!(rig.window.try_recv().is_err(), "before the host is closed");
    host.is_closed().await;
    sleep(TICK).await;
    assert!(matches!(rig.window.try_recv(), Ok(Effect::Exit)));
}

#[tokio::test]
async fn wait_closed_says_whether_the_host_is() {
    let mut rig = Rig::new();
    assert!(rig.driver.wait_closed(Duration::ZERO), "there is none");
    let _host = rig.invited().await;
    assert!(!rig.driver.wait_closed(Duration::from_millis(10)));
    let driver = rig.driver.clone();
    let main = tokio::task::spawn_blocking(move || {
        driver.disconnect_now();
        driver.wait_closed(PATIENCE)
    });
    assert!(main.await.unwrap());
    assert!(!rig.driver.has_host());
}

// The task of the driver is over. Nothing ticks then, and nobody takes events.

/// Has the task panic in the model, as it would over an event.
fn panics_at_the_next_event(driver: &Driver, host: &Started) {
    let driver = driver.clone();
    let event = move || -> Option<HostEvent> {
        driver.0.change(|_, _| panics());
        None
    };
    host.said.send(Said::Flood(Box::new(event))).ok().unwrap();
}

/// Neither a host nor a way to one is left, and the window closes.
async fn only_closing_is_left(rig: &mut Rig) {
    assert!(!rig.driver.has_host());
    assert!(rig.driver.wait_closed(Duration::ZERO));
    let frame = rig.frame();
    assert_eq!(offers(&frame, Control::NewInvite), Some(false));
    rig.driver.act(Action::NewInvite);
    sleep(TICK).await;
    assert_eq!(rig.frame().revision, frame.revision);
    assert!(
        rig.started.try_recv().is_err(),
        "a host that nobody watches"
    );
    while rig.window.try_recv().is_ok() {}
    rig.driver.act(Action::CloseWindow);
    assert!(matches!(rig.window.try_recv(), Ok(Effect::Exit)));
}

async fn closed_for_good(rig: &Rig) -> EndedScreen {
    let frame = rig.until("the end", |frame| {
        ended(frame).is_some_and(|end| end.access.is_some())
    });
    ended(&frame.await).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_panic_of_the_task_ends_a_live_session_on_the_screen_too() {
    for (person_disconnects, sentence) in [
        (false, Text::EndProgramError),
        (true, Text::EndYouDisconnected),
    ] {
        let mut rig = Rig::new();
        let host = rig.live().await;
        panics_at_the_next_event(&rig.driver, &host);
        if person_disconnects {
            rig.driver.act(Action::Disconnect);
        }
        let end = closed_for_good(&rig).await;
        assert!(rig.driver.0.model.is_poisoned());
        assert_eq!(end.sentence, sentence);
        assert_eq!(end.heading, Text::EndedHeading);
        assert_eq!(end.access, Some(Text::NobodyHasAccess));
        // Events were lost, so the counts would be too low.
        assert!(end.summary.is_none());
        host.is_closed().await;
        only_closing_is_left(&mut rig).await;
    }
}

/// The session that comes of the code would be among the events that are lost.
#[tokio::test(start_paused = true)]
async fn after_a_panic_with_the_code_sent_nothing_says_that_nobody_had_access() {
    let mut rig = Rig::new();
    let host = rig.invited().await;
    host.says(request("anna"));
    rig.until("the request", |frame| {
        matches!(frame.screen, Screen::Approval(_))
    })
    .await;
    rig.driver.act(Action::ClickInWindow);
    for digit in 1..=6 {
        rig.driver.act(Action::Digit(digit));
    }
    rig.driver.act(Action::Allow);
    panics_at_the_next_event(&rig.driver, &host);
    let end = closed_for_good(&rig).await;
    assert_eq!(end.sentence, Text::EndProgramError);
    assert_eq!(end.heading, Text::EndedHeading);
    assert_eq!(end.access, Some(Text::NobodyHasAccess));
    only_closing_is_left(&mut rig).await;
}

#[tokio::test(start_paused = true)]
async fn a_panic_of_the_task_ends_a_start_on_the_screen_too() {
    for cancelled in [false, true] {
        let mut rig = Rig::with(8, Starts::Panics, || {});
        rig.may_start.send_replace(false);
        rig.driver.act(Action::GetHelp);
        sleep(TICK).await;
        if cancelled {
            rig.driver.act(Action::Cancel);
        }
        rig.may_start.send_replace(true);
        let end = closed_for_good(&rig).await;
        // Without a word of an invite, which there never was.
        let sentence = if cancelled {
            Text::EndYouDisconnected
        } else {
            Text::EndProgramError
        };
        assert_eq!(end.sentence, sentence);
        assert_eq!(end.heading, Text::NoSessionHeading);
        assert_eq!(end.access, Some(Text::NobodyHadAccess));
        only_closing_is_left(&mut rig).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_panic_of_the_task_while_closing_exits_all_the_same() {
    let mut rig = Rig::new();
    let host = rig.live().await;
    panics_at_the_next_event(&rig.driver, &host);
    rig.driver.act(Action::CloseWindow);
    host.is_closed().await;
    sleep(TICK).await;
    assert!(matches!(rig.window.try_recv(), Ok(Effect::Exit)));
    assert!(rig.window.try_recv().is_err(), "closed more than once");
    assert!(!rig.driver.has_host());
}

#[test]
fn a_runtime_that_is_gone_leaves_no_session_on_the_screen() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    let mut rig = runtime.block_on(async { Rig::new() });
    let _host = runtime.block_on(rig.live());
    drop(runtime);
    assert!(!rig.driver.has_host());
    let end = ended(&rig.frame()).expect("the end");
    assert_eq!(end.access, Some(Text::NobodyHasAccess));
}

/// Nothing ticks any more, so a second close would be the only way to it.
#[tokio::test(start_paused = true)]
async fn an_exit_that_finds_no_place_after_a_panic_is_offered_again() {
    let mut rig = Rig::with(1, Starts::Well, || {});
    let host = rig.live().await;
    rig.driver.act(Action::SetLanguage(Language::De));
    panics_at_the_next_event(&rig.driver, &host);
    closed_for_good(&rig).await;
    rig.driver.act(Action::CloseWindow);
    assert!(matches!(
        rig.window.try_recv(),
        Ok(Effect::StoreLanguage(_))
    ));
    sleep(TICK * 2).await;
    assert!(matches!(rig.window.try_recv(), Ok(Effect::Exit)));
    sleep(TICK * 2).await;
    assert!(rig.window.try_recv().is_err(), "more than once");
}

/// The window can be closed all the same, and the next close ends the program.
#[tokio::test(start_paused = true)]
async fn without_the_task_a_host_that_does_not_close_is_said_too() {
    let (driver, _orders, mut window) = alone(at_live(tokio::time::Instant::now().into_std()));
    lock(&driver.0.place).slot = Slot::Starting;
    driver.0.task_ended();
    let shared = driver.0.clone();
    let after = tokio::spawn(async move {
        shared.wait_without_task(sleep(CLOSE_TIMEOUT * 2)).await;
        shared.nobody_is_left();
    });
    sleep(CLOSE_TIMEOUT - TICK).await;
    assert_eq!(ended(&driver.frame(0..0)).unwrap().access, None);
    sleep(TICK * 2).await;
    let end = ended(&driver.frame(0..0)).unwrap();
    assert_eq!(end.sentence, Text::NotClosedInTime);
    assert!(driver.has_host());
    driver.act(Action::CloseWindow);
    assert!(matches!(window.try_recv(), Ok(Effect::Exit)));
    after.await.unwrap();
    assert!(!driver.has_host());
}

/// The panic can come between the two, and then nobody but the driver knows.
#[test]
fn a_task_that_failed_once_the_place_was_empty_is_answered_too() {
    let (driver, _orders, mut window) = alone(at_live(Instant::now()));
    driver.0.task_ended();
    driver.0.nobody_is_left();
    let end = ended(&driver.frame(0..0)).expect("the end");
    assert_eq!(end.access, Some(Text::NobodyHasAccess));
    driver.act(Action::CloseWindow);
    assert!(matches!(window.try_recv(), Ok(Effect::Exit)));
}

/// Or nobody could wait for it, or disconnect it again, once the task is over.
#[tokio::test(start_paused = true)]
async fn a_host_that_arrives_too_late_has_its_place_until_it_is_closed() {
    let mut rig = Rig::new();
    let host = rig.invited().await;
    let (driver, _orders, _window) = alone(at_live(Instant::now()));
    lock(&driver.0.place).slot = Slot::Ended;
    assert!(!driver.0.arrived(HostNumber(0), &host.host));
    assert!(matches!(lock(&driver.0.place).slot, Slot::Running(_)));
}

/// Pressed again and again before the task comes to it.
#[test]
fn a_host_is_told_to_close_once_however_often_the_person_presses() {
    let began = Instant::now();
    let (driver, mut orders, _window) = alone(at_approval(began));
    lock(&driver.0.place).slot = Slot::Starting;
    driver.act(Action::Deny);
    for _ in 0..20 {
        driver.act(Action::Deny);
    }
    assert!(matches!(orders.try_recv(), Ok(Order::Decide(_))));
    assert!(matches!(orders.try_recv(), Ok(Order::Closing(_))));
    assert!(orders.try_recv().is_err(), "places other orders need");
}

#[tokio::test(start_paused = true)]
async fn a_raise_is_worth_nothing_once_its_request_is_gone() {
    let mut rig = Rig::with(1, Starts::Well, || {});
    let host = rig.invited().await;
    rig.driver.act(Action::SetLanguage(Language::De));
    host.says(request("anna"));
    rig.until("the request", |frame| {
        matches!(frame.screen, Screen::Approval(_))
    })
    .await;
    host.host.disconnect_now();
    rig.over().await;
    assert!(matches!(
        rig.window.try_recv(),
        Ok(Effect::StoreLanguage(_))
    ));
    sleep(TICK * 2).await;
    assert!(rig.window.try_recv().is_err(), "raised for nothing");
}

// What the host core says by its own clocks.

#[tokio::test(start_paused = true)]
async fn no_answer_says_so() {
    let mut rig = Rig::new();
    let host = rig.invited().await;
    // It owes no frame, so that only the time to answer runs.
    rig.driver.act(Action::Window(Presence::Away));
    let text = invite(&rig.frame()).unwrap();
    let decoded = Invite::decode(&text).ok().unwrap();
    let key = DeviceKey::load_or_create(&rig.dir.path().join("device_key")).unwrap();
    let (near, far) = tokio::io::duplex(64 * 1024);
    host.helpers.send(far).await.unwrap();
    let helper = open(near, &decoded, &key, "anna@laptop").await;
    assert!(helper.is_ok(), "the helper did not sign in");
    rig.until("the request", |frame| {
        matches!(frame.screen, Screen::Approval(_))
    })
    .await;
    let began = tokio::time::Instant::now();
    assert_eq!(rig.over().await.sentence, Text::SpentNotAnswered);
    assert!(began.elapsed() >= APPROVAL_TIMEOUT - TICK);
}

#[tokio::test(start_paused = true)]
async fn an_invite_that_expires_says_so() {
    let mut rig = Rig::new();
    let _host = rig.invited().await;
    let began = tokio::time::Instant::now();
    assert_eq!(rig.over().await.sentence, Text::SpentExpired);
    assert!(began.elapsed() >= INVITE_TTL - TICK);
}

/// It is what a failed test prints.
#[test]
fn debug_of_a_frame_does_not_show_the_invite() {
    let now = Instant::now();
    let mut app = crate::model::tests::starting(now);
    app.event(invite_ready(), now);
    let frame = Frame::of(&app, 0..1);
    let secret = invite(&frame).unwrap();
    assert!(!format!("{frame:?}").contains(&secret), "the invite shows");
}

// The helper's task, behind the real model.

/// The app over sessions that the test plays, for an app that has its program.
fn helping(play: &Play) -> Rig {
    let start = crate::Start {
        program: crate::Shipped::At("/made/up/reachshell".into()),
        ..start()
    };
    let app = App::new(start, tokio::time::Instant::now().into_std());
    Rig::of_app(app, play.clone(), 8, Starts::Well, || {})
}

/// What the window has to do now, of what these tests are about.
fn for_the_window(rig: &mut Rig) -> Vec<Effect> {
    let mut effects = Vec::new();
    while let Ok(effect) = rig.window.try_recv() {
        if !matches!(effect, Effect::LookAtCommandLine) {
            effects.push(effect);
        }
    }
    effects
}

fn relay_entry(rig: &Rig) -> crate::RelayEntry {
    match rig.frame().screen {
        Screen::HelperRelay(screen) => screen.state,
        other => panic!("{other:?}"),
    }
}

const NEW_RELAY: &str = "ws://127.0.0.1:7";

fn enters_a_relay(rig: &Rig) {
    rig.driver.act(Action::GiveHelp);
    rig.driver.act(Action::ChangeRelay);
    rig.driver.act(Action::ContinueRelay {
        address: NEW_RELAY.to_owned(),
        token: Zeroizing::new("made-up".to_owned()),
    });
}

#[tokio::test(start_paused = true)]
async fn a_right_check_stores_the_setup_text_and_a_wrong_one_stores_nothing() {
    let play = Play::new();
    let mut rig = helping(&play);
    enters_a_relay(&rig);
    assert_eq!(relay_entry(&rig), crate::RelayEntry::Checking);
    play.change(|world| world.checks.push_back(Checked::Unauthorized));
    sleep(secs(1)).await;
    let refused = crate::RelayEntry::Refused(Text::CheckTokenRefused);
    assert_eq!(relay_entry(&rig), refused);
    assert!(for_the_window(&mut rig).is_empty());

    play.change(|world| world.checks.push_back(Checked::Registered));
    rig.driver.act(Action::ContinueRelay {
        address: NEW_RELAY.to_owned(),
        token: Zeroizing::new("made-up".to_owned()),
    });
    sleep(secs(1)).await;
    let effects = for_the_window(&mut rig);
    let [Effect::StoreSetup(text)] = &effects[..] else {
        panic!("{effects:?}");
    };
    let stored = RelaySetup::decode(text).unwrap();
    assert_eq!(stored.relay.as_str(), NEW_RELAY);
    assert_eq!(stored.access_token.unwrap().expose(), "made-up");
}

/// One thing at a time: what was asked first is answered first.
#[tokio::test(start_paused = true)]
async fn a_store_waits_until_the_disk_has_answered_another_order() {
    let play = Play::new();
    let mut rig = helping(&play);
    rig.driver.act(Action::OpenSettings);
    rig.driver.act(Action::ForgetSetup);
    // It is late, and the person goes on without the answer.
    sleep(crate::DISK_ANSWERS_WITHIN + TICK).await;
    rig.driver.act(Action::LeaveSettings);
    let effects = for_the_window(&mut rig);
    assert!(matches!(effects[..], [Effect::ForgetSetup]), "{effects:?}");
    rig.driver.act(Action::GiveHelp);
    if matches!(rig.frame().screen, Screen::Prepare(_)) {
        rig.driver.act(Action::ChangeRelay);
    }
    play.change(|world| world.checks.push_back(Checked::Registered));
    rig.driver.act(Action::ContinueRelay {
        address: NEW_RELAY.to_owned(),
        token: Zeroizing::new("made-up".to_owned()),
    });
    sleep(secs(2)).await;
    assert!(for_the_window(&mut rig).is_empty(), "two at a time");
    rig.driver.report(Report::SetupForgotten {
        failed: None,
        setup: crate::SetupAtStart::Missing,
        beside: Vec::new(),
    });
    sleep(secs(1)).await;
    let effects = for_the_window(&mut rig);
    assert!(
        matches!(effects[..], [Effect::StoreSetup(_)]),
        "{effects:?}"
    );
    let setup = RelaySetup {
        relay: RelayUrl::parse(NEW_RELAY).unwrap(),
        access_token: None,
    };
    let relay = crate::relay_of(&setup, crate::Source::Stored);
    rig.driver.report(Report::SetupStored(Ok(relay)));
    assert!(matches!(rig.frame().screen, Screen::Prepare(_)));
}

#[tokio::test(start_paused = true)]
async fn copy_setup_text_reaches_the_window_and_the_model_never_had_it() {
    let mut rig = helping(&Play::new());
    rig.driver.act(Action::GiveHelp);
    rig.driver.act(Action::CopySetupText);
    let effects = for_the_window(&mut rig);
    let [Effect::CopySetupText(text)] = &effects[..] else {
        panic!("{effects:?}");
    };
    assert_eq!(**text, *setup().encode());
    assert!(!format!("{:?}", rig.frame().screen).contains(text.as_str()));
    // There is none to copy once it is forgotten.
    rig.driver.set_setup(None);
    rig.driver.act(Action::CopySetupText);
    assert!(for_the_window(&mut rig).is_empty());
}

fn made_up_invite() -> Zeroizing<String> {
    let invite = Invite {
        relay: setup().relay,
        access_token: None,
        session_id: SessionId::from_bytes([0x5a; 16]),
        host_key: HostKeyFingerprint([2; 32]),
        secret: OneTimeSecret::from_bytes([0xab; 32]),
    };
    invite.encode()
}

fn connects(rig: &Rig) {
    rig.driver.act(Action::GiveHelp);
    rig.driver.act(Action::Connect {
        invite: made_up_invite(),
    });
    let screen = rig.frame().screen;
    assert!(matches!(screen, Screen::Connecting(_)), "{screen:?}");
}

#[tokio::test(start_paused = true)]
async fn a_program_that_cannot_be_started_leads_back_to_prepare_with_the_reason() {
    let play = Play::new();
    let rig = helping(&play);
    let why = std::io::Error::other("no such program");
    let failed = Err(reach_client::start::StartError::Program(why));
    play.change(|world| world.starts.push_back(failed));
    connects(&rig);
    sleep(secs(1)).await;
    let Screen::Prepare(screen) = rig.frame().screen else {
        panic!("{:?}", rig.frame().screen);
    };
    assert_eq!(screen.above.unwrap().0, Text::ConnectFailed);
    assert_eq!(screen.reason.unwrap().as_str(), "no such program");
    // Nothing else is held up.
    play.has("other", played(State::Active));
    sleep(secs(3)).await;
    rig.driver.act(Action::LeaveSettings);
    let listed = rig
        .until(
            "the list",
            |frame| matches!(&frame.screen, Screen::Start(start) if start.sessions.len() == 1),
        )
        .await;
    assert!(listed.revision > 0);
}

/// From the invite to the end, as the person sees it.
#[tokio::test(start_paused = true)]
async fn a_session_of_a_helper_goes_from_the_code_to_the_work_view_and_its_end() {
    let play = Play::new();
    let rig = helping(&play);
    play.change(|world| world.starts.push_back(Ok(CODE)));
    connects(&rig);
    sleep(secs(1)).await;
    let Screen::Code(screen) = rig.frame().screen else {
        panic!("{:?}", rig.frame().screen);
    };
    assert_eq!(screen.digits, Some([4, 8, 3, 9, 2, 1]));
    let one = screen.name;
    play.of(one.as_str(), |one| one.state = State::Active);
    rig.until("the work view", |frame| {
        matches!(&frame.screen, Screen::Work(_))
    })
    .await;
    rig.driver.act(Action::Disconnect);
    sleep(secs(3)).await;
    let Screen::HelperEnded(screen) = rig.frame().screen else {
        panic!("{:?}", rig.frame().screen);
    };
    assert_eq!(screen.why.0, Text::HelpEndedHere);
}

/// A person who waits for what comes of an order hears that nothing does, and the host's
/// side goes on.
#[tokio::test(start_paused = true)]
async fn a_helpers_task_that_failed_leaves_nobody_waiting() {
    // What was ordered before.
    let play = Play::new();
    let mut rig = helping(&play);
    connects(&rig);
    sleep(secs(1)).await;
    play.change(|world| world.list_panics = true);
    sleep(secs(3)).await;
    let Screen::Prepare(screen) = rig.frame().screen else {
        panic!("{:?}", rig.frame().screen);
    };
    assert_eq!(screen.above.unwrap().0, Text::ConnectNoReason);
    assert_eq!(play.count("gave up host-5a5a"), 1, "its child goes on");
    // And after it.
    rig.driver.act(Action::ChangeRelay);
    rig.driver.act(Action::ContinueRelay {
        address: NEW_RELAY.to_owned(),
        token: Zeroizing::new("made-up".to_owned()),
    });
    let not_asked = relay_entry(&rig);
    assert!(
        matches!(not_asked, crate::RelayEntry::NotAsked(_)),
        "{not_asked:?}"
    );
    rig.driver.act(Action::StoreAnyway);
    let not_stored = relay_entry(&rig);
    assert!(
        matches!(not_stored, crate::RelayEntry::NotStored(_)),
        "{not_stored:?}"
    );
    assert!(for_the_window(&mut rig).is_empty());
    rig.driver.act(Action::LeaveSettings);
    rig.driver.act(Action::LeaveSettings);
    assert_eq!(offers(&rig.frame(), Control::GetHelp), Some(true));
    rig.invited().await;
}

/// The same for a relay that is being asked.
#[tokio::test(start_paused = true)]
async fn a_check_that_the_failed_task_had_is_answered() {
    let play = Play::new();
    let rig = helping(&play);
    enters_a_relay(&rig);
    sleep(secs(1)).await;
    play.change(|world| world.list_panics = true);
    sleep(secs(3)).await;
    let not_asked = relay_entry(&rig);
    assert!(
        matches!(not_asked, crate::RelayEntry::NotAsked(_)),
        "{not_asked:?}"
    );
    assert_eq!(play.count(&format!("gave up {NEW_RELAY}")), 1);
}

/// The task can fail while the order to store waits for it. Without an answer nothing
/// could be pressed any more but the language, and no host be started.
#[tokio::test(start_paused = true)]
async fn a_store_that_the_failed_task_never_took_is_answered() {
    let now = tokio::time::Instant::now().into_std();
    let (driver, _orders, mut window) = alone(App::new(start(), now));
    driver.act(Action::GiveHelp);
    driver.act(Action::ChangeRelay);
    driver.act(Action::ContinueRelay {
        address: NEW_RELAY.to_owned(),
        token: Zeroizing::new("made-up".to_owned()),
    });
    driver.0.report(HelperReport::Checked {
        number: 1,
        outcome: Checked::NotAsked(reach_client::Trouble::NoAnswer),
    });
    driver.act(Action::StoreAnyway);
    let frame = driver.frame(0..FRAME_ROWS);
    assert_ne!(offers(&frame, Control::Back), Some(true), "it is stored");
    drop(AfterHelpers(driver.0.clone()));
    let frame = driver.frame(0..FRAME_ROWS);
    let Screen::HelperRelay(screen) = &frame.screen else {
        panic!("{:?}", frame.screen);
    };
    let is_answered = matches!(screen.state, crate::RelayEntry::NotStored(_));
    assert!(is_answered, "{:?}", screen.state);
    assert_eq!(offers(&frame, Control::Back), Some(true));
    while let Ok(effect) = window.try_recv() {
        assert!(!matches!(effect, Effect::StoreSetup(_)));
    }
    driver.act(Action::LeaveSettings);
    driver.act(Action::LeaveSettings);
    let frame = driver.frame(0..FRAME_ROWS);
    assert_eq!(offers(&frame, Control::GetHelp), Some(true));
}

/// Of many sessions at once the last are told at once that nobody takes the order, and
/// there is room for what else a person does.
#[test]
fn orders_to_end_leave_room_for_the_others() {
    let app = App::new(start(), Instant::now());
    let (to_window, _window) = mpsc::channel(8);
    let (shared, _orders) = Shared::new(app, None, to_window, || {});
    let one = crate::SessionName::parse("anna").unwrap();
    let all = HELPER_ORDERS + 3;
    let ends = (0..all).map(|_| shared.tell_the_helpers(HelperOrder::End(one)));
    let lost = ends.filter(Option::is_some).count();
    assert_eq!(lost, 3 + NOT_FOR_ENDS);
    assert!(shared.tell_the_helpers(HelperOrder::List).is_none());
    let waiting = shared.for_helpers.closes();
    assert_eq!(waiting.len(), HELPER_ORDERS - NOT_FOR_ENDS + 1);
}

/// The person can press "Cancel" just when it has succeeded.
#[test]
fn a_start_that_nobody_waits_for_is_said_to_be_unwanted() {
    let app = App::new(start(), Instant::now());
    let (to_window, _window) = mpsc::channel(8);
    let (shared, _orders) = Shared::new(app, None, to_window, || {});
    let name = crate::SessionName::parse("anna").unwrap();
    assert!(!ToModel::started(&Arc::new(shared), 1, name, [1; 6]));
}

/// Nothing of it can be stored or seen any more.
#[tokio::test(start_paused = true)]
async fn a_failed_driver_has_the_helpers_task_let_go_of_what_was_begun() {
    for starts in [true, false] {
        let play = Play::new();
        let rig = helping(&play);
        if starts {
            connects(&rig);
        } else {
            enters_a_relay(&rig);
        }
        sleep(secs(1)).await;
        rig.driver.0.task_ended();
        sleep(secs(1)).await;
        let given_up = if starts {
            "gave up host-5a5a".to_owned()
        } else {
            format!("gave up {NEW_RELAY}")
        };
        assert_eq!(play.count(&given_up), 1, "{given_up}");
    }
}
