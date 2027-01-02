//! A host whose person sits at the app: its real driver, model and host core,
//! and in the place of the window a task that takes what a window is handed.
//!
//! What that task does not show: it is on the runtime of the driver and no thread
//! of its own, so it never holds a lock while the driver wants it, and no call of
//! it can hang; it takes every effect at once and carries out none, so that nothing
//! is copied, raised or stored; and it reports each frame as one the system asked
//! for. A window that hangs or is away is played by the tests of `reach-app`, and
//! here only by one that stops drawing.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use reach_app::{
    Action, App, Control, Driver, Effect, EndedScreen, FRAME_ROWS, Frame, Helpers, Hosts,
    InviteState, Language, LiveScreen, NoHelpers, Presence, RealHelpers, RealHosts, RowText,
    Screen, SetupAtStart, Source, Start, Text, fill, relay_of,
};
use reach_client::{ActiveSession, DeviceKey, PendingSession, open};
use reach_host::{Host, HostConfig, HostError, HostEvents, HostHandle};
use reach_proto::code::VerificationCode;
use reach_proto::ids::{AccessToken, RelayUrl};
use reach_proto::invite::Invite;
use reach_proto::setup::RelaySetup;
use reach_tunnel::TunnelStream;
use tempfile::TempDir;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::raw_ssh::{AuthReply, RawSsh};
use crate::rig::{LABEL, password, tunnel, within};

/// `Host::start` like the app's own, with directories of the test.
struct RigHosts {
    audit_dir: PathBuf,
    command_files: PathBuf,
}

impl Hosts for RigHosts {
    type Events = HostEvents;

    fn start(
        &mut self,
        setup: &RelaySetup,
    ) -> impl Future<Output = Result<(HostHandle, HostEvents), HostError>> + Send {
        let token = setup.access_token.as_ref();
        Host::start(HostConfig {
            relay: setup.relay.clone(),
            access_token: token.map(|token| AccessToken::parse(token.expose()).unwrap()),
            audit_dir: self.audit_dir.clone(),
            command_files: Some(self.command_files.clone()),
        })
    }
}

pub struct AppWindow {
    pub driver: Driver,
    /// Device keys and audit logs of this test.
    pub dir: TempDir,
    woken: watch::Receiver<()>,
    draws: Arc<AtomicBool>,
    seen: Arc<Mutex<Vec<String>>>,
    told: watch::Receiver<Told>,
}

/// The effects the window was handed.
#[derive(Default)]
struct Told {
    raises: usize,
    exits: usize,
}

impl AppWindow {
    /// The app on its start screen, with a setup text for this relay.
    pub fn new(relay: &str, token: Option<&str>) -> Self {
        Self::with_hosts(relay, token, |_, dir| RigHosts {
            audit_dir: dir.join("host"),
            command_files: dir.join("command_files"),
        })
    }

    /// [`new`](Self::new) with the hosts of the app itself. They keep the files of
    /// commands where the environment says, which is for the test to set.
    pub fn with_its_own_hosts(relay: &str) -> Self {
        Self::with_hosts(relay, None, |app, _| RealHosts::of(app))
    }

    /// The app of a helper, over session processes whose sockets and logs are in its
    /// directory ([`Rig::session_process_in`](crate::Rig::session_process_in)). It starts
    /// none itself.
    pub fn of_a_helper(relay: &str) -> Self {
        let hosts = |app: &App, _: &Path| RealHosts::of(app);
        Self::with(relay, None, hosts, |dir| {
            let (run, key) = (dir.join("run"), dir.join("device_key"));
            RealHelpers::for_tests(dir.join("no-program"), &run, &key, &dir.join("helper"))
        })
    }

    fn with_hosts<H: Hosts>(
        relay: &str,
        token: Option<&str>,
        hosts: impl FnOnce(&App, &Path) -> H,
    ) -> Self {
        Self::with(relay, token, hosts, |_| NoHelpers)
    }

    fn with<H: Hosts, P: Helpers>(
        relay: &str,
        token: Option<&str>,
        hosts: impl FnOnce(&App, &Path) -> H,
        helpers: impl FnOnce(&Path) -> P,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let setup = RelaySetup {
            relay: RelayUrl::parse(relay).unwrap(),
            access_token: token.map(|token| AccessToken::parse(token).unwrap()),
        };
        let start = Start {
            language: Language::En,
            setup: SetupAtStart::Ready(relay_of(&setup, Source::Stored)),
            beside: Vec::new(),
            elevated: false,
            can_elevate: false,
            shows_folder: reach_app::ShowsFolder::Yes,
            log_folder: dir.path().join("host"),
            command_line: reach_app::CommandLine::NotShipped,
            search_path: reach_app::SearchPath::Changed,
            version: env!("CARGO_PKG_VERSION"),
            watch_frames: true,
            helper_name: None,
            program: reach_app::Shipped::Missing,
            runtime_dir: None,
            default_label: String::new(),
        };
        let app = App::new(start, Instant::now().into_std());
        let hosts = hosts(&app, dir.path());
        let (to_window, effects) = mpsc::channel(16);
        let (wake, woken) = watch::channel(());
        let wake = move || wake.send_replace(());
        let driver = Driver::spawn(
            app,
            hosts,
            helpers(dir.path()),
            Some(setup),
            to_window,
            wake,
        );
        let (tell, told) = watch::channel(Told::default());
        let window = Self {
            driver,
            dir,
            woken,
            draws: Arc::new(AtomicBool::new(true)),
            seen: Arc::default(),
            told,
        };
        draw(&window.driver, &window.seen);
        tokio::spawn(play_window(
            window.driver.clone(),
            window.woken.clone(),
            effects,
            window.draws.clone(),
            window.seen.clone(),
            tell,
        ));
        window
    }

    /// [`new`](Self::new), "Get help", and the invite that is on the screen then.
    pub async fn invited(relay: &str, token: Option<&str>) -> (Self, Invite) {
        let window = Self::new(relay, token);
        window.driver.act(Action::GetHelp);
        let invite = window.invite().await;
        (window, invite)
    }

    /// Waits for the invite on the screen.
    pub async fn invite(&self) -> Invite {
        let frame = self.until("the invite", |frame| {
            matches!(&frame.screen, Screen::Invite(screen)
                if matches!(screen.state, InviteState::Ready { .. }))
        });
        let Screen::Invite(screen) = frame.await.screen else {
            unreachable!()
        };
        let InviteState::Ready { invite, .. } = screen.state else {
            unreachable!()
        };
        Invite::decode(&invite).unwrap()
    }

    /// Waits until the window would show this. It counts as no drawn frame.
    pub async fn until(&self, what: &str, shows: impl Fn(&Frame) -> bool) -> Frame {
        let mut woken = self.woken.clone();
        within(what, async {
            loop {
                let frame = self.driver.frame(0..FRAME_ROWS);
                if shows(&frame) {
                    return frame;
                }
                woken.changed().await.expect("the driver runs");
            }
        })
        .await
    }

    pub fn host_logs(&self) -> PathBuf {
        self.dir.path().join("host")
    }

    pub fn helper_logs(&self) -> PathBuf {
        self.dir.path().join("helper")
    }

    /// A helper that has signed in and whose request is on the screen.
    pub async fn helper(&self, invite: &Invite) -> PendingSession {
        let stream = tunnel(invite).await;
        let key = DeviceKey::load_or_create(&self.dir.path().join("device_key")).unwrap();
        let pending = within("the sign-in", open(stream, invite, &key, LABEL))
            .await
            .expect("a pending session");
        self.asked().await;
        pending
    }

    /// The same with a raw SSH client, which has `code`.
    pub async fn raw_helper(
        &self,
        invite: &Invite,
        code: VerificationCode,
    ) -> RawSsh<TunnelStream> {
        let stream = tunnel(invite).await;
        let mut raw = within("the key exchange", RawSsh::handshake(stream))
            .await
            .expect("a key exchange");
        within("the key", raw.prove_key(LABEL)).await.unwrap();
        let password = password(invite, code);
        let admitted = raw.password(LABEL, &password);
        assert_eq!(
            within("the secret", admitted).await.unwrap(),
            AuthReply::Success
        );
        self.asked().await;
        raw
    }

    async fn asked(&self) {
        self.until("the request", |frame| {
            matches!(frame.screen, Screen::Approval(_))
        })
        .await;
    }

    /// The person types these digits.
    pub fn types(&self, digits: &str) {
        self.driver.act(Action::ClickInWindow);
        for digit in digits.bytes() {
            self.driver.act(Action::Digit(digit - b'0'));
        }
    }

    /// An approved session, up to its live view.
    pub async fn session(&self, invite: &Invite) -> ActiveSession {
        let pending = self.helper(invite).await;
        self.types(&pending.code().to_string());
        self.driver.act(Action::Allow);
        let session = within("approval", pending.approved(&self.helper_logs()))
            .await
            .expect("an approved session");
        self.until("the live view", |frame| live(frame).is_some())
            .await;
        session
    }

    /// The window goes on, but draws nothing any more.
    pub fn stops_drawing(&self) {
        self.draws.store(false, Ordering::SeqCst);
    }

    /// Waits until the host is closed, and gives the end screen.
    pub async fn over(&self) -> EndedScreen {
        let frame = self.until("the host to close", |frame| {
            frame
                .offers
                .iter()
                .any(|offer| offer.control == Control::NewInvite && offer.enabled)
        });
        let Screen::Ended(ended) = frame.await.screen else {
            panic!("another screen has the control");
        };
        assert!(!self.driver.has_host());
        ended
    }

    /// Waits until the window was told to close for good.
    pub async fn exited(&self) {
        let mut told = self.told.clone();
        let exited = within("the program to end", told.wait_for(|told| told.exits > 0)).await;
        assert!(exited.is_ok());
    }

    /// Waits until the window was told to come to the front, and gives how often.
    pub async fn raised(&self) -> usize {
        let mut told = self.told.clone();
        let raised = within("a raise", told.wait_for(|told| told.raises > 0)).await;
        raised.unwrap().raises
    }

    /// [`over`](Self::over), or for a window that was closed [`exited`](Self::exited),
    /// which leaves no end screen.
    pub async fn over_or_exited(&self) -> Option<EndedScreen> {
        let frame = self.until("the end", |frame| {
            !self.driver.has_host() && matches!(frame.screen, Screen::Ended(_) | Screen::Closing)
        });
        if matches!(frame.await.screen, Screen::Ended(_)) {
            return Some(self.over().await);
        }
        self.exited().await;
        None
    }

    /// Everything the window was handed so far to draw.
    pub fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

fn live(frame: &Frame) -> Option<&LiveScreen> {
    match &frame.screen {
        Screen::Live(live) => Some(live),
        _ => None,
    }
}

fn draw(driver: &Driver, seen: &Mutex<Vec<String>>) {
    let frame = driver.frame(0..FRAME_ROWS);
    let mut said = words(&frame);
    said.push(format!("{frame:?}"));
    seen.lock().unwrap().extend(said);
    driver.drawn(frame.revision, Presence::Asked);
}

/// The part of a window: whenever it is woken it does what it is told and draws.
async fn play_window(
    driver: Driver,
    mut woken: watch::Receiver<()>,
    mut effects: mpsc::Receiver<Effect>,
    draws: Arc<AtomicBool>,
    seen: Arc<Mutex<Vec<String>>>,
    tell: watch::Sender<Told>,
) {
    while woken.changed().await.is_ok() {
        while let Ok(effect) = effects.try_recv() {
            tell.send_modify(|told| match effect {
                Effect::RaiseWindow => told.raises += 1,
                Effect::Exit => told.exits += 1,
                _ => {}
            });
        }
        if !draws.load(Ordering::SeqCst) {
            continue;
        }
        draw(&driver, &seen);
    }
}

/// Every sentence a frame can put on a screen, in both languages: all there are
/// without their values, and those of its rows with them.
pub fn words(frame: &Frame) -> Vec<String> {
    let of_rows = frame.rows.iter().filter_map(|row| match &row.text {
        RowText::Program(filled) => Some(filled.clone()),
        RowText::Foreign(_) => None,
    });
    let all = Text::ALL.iter().map(|text| (*text, Vec::new()));
    all.chain(of_rows)
        .flat_map(|filled| [Language::En, Language::De].map(|language| fill(&filled, language)))
        .collect()
}
