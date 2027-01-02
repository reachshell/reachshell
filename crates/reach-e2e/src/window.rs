//! Someone who sits at the app, host or helper: its real driver, model and host core,
//! and in the place of the window a task that takes what a window is handed.
//!
//! What that task does not show: it is on the runtime of the driver and no thread
//! of its own, so it never holds a lock while the driver wants it, and no call of
//! it can hang; it takes every effect at once and carries out none, so that nothing
//! is copied, raised or stored; and it reports each frame as one the system asked
//! for. A window that hangs or is away is played by the tests of `reach-app`, and
//! here only by one that stops drawing.
//!
//! For a helper's app that task does keep what is to be stored, in the settings of the
//! test, and remembers what is to be copied.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use reach_app::{
    Action, App, Control, Driver, Effect, EndedScreen, FRAME_ROWS, Frame, HelperEndedScreen,
    Helpers, Hosts, InviteState, Language, LiveScreen, NoHelpers, NoHosts, Presence, RealHelpers,
    RealHosts, Report, RowText, Screen, SessionName, SetupAtStart, Shipped, Source, Start, Store,
    Text, fill, relay_of,
};
use reach_client::{ActiveSession, DeviceKey, PendingSession, open};
use reach_host::{Host, HostConfig, HostError, HostEvents, HostHandle};
use reach_proto::code::VerificationCode;
use reach_proto::ids::{AccessToken, RelayUrl};
use reach_proto::invite::Invite;
use reach_proto::setup::RelaySetup;
use reach_tunnel::TunnelStream;
use tempfile::TempDir;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

use crate::helper::HelperComputer;
use crate::raw_ssh::{AuthReply, RawSsh};
use crate::rig::{LABEL, PATIENCE, password, tunnel, within};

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
    pub dir: Arc<TempDir>,
    woken: watch::Receiver<()>,
    draws: Arc<AtomicBool>,
    seen: Arc<Mutex<Vec<String>>>,
    told: watch::Receiver<Told>,
    /// That of a helper's app, whose tasks end with it. Any other runs on that of the test.
    own: Option<OwnRuntime>,
}

/// A thread with the tasks of one app. Once it is dropped they are gone, and what they had
/// open is closed.
struct OwnRuntime {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl OwnRuntime {
    fn runs(runtime: Runtime) -> Self {
        let (stop, stopped) = oneshot::channel::<()>();
        let thread = std::thread::spawn(move || {
            let _ = runtime.block_on(stopped);
            // What reads the disk right now is waited for, but not for ever.
            runtime.shutdown_timeout(PATIENCE);
        });
        Self {
            stop: Some(stop),
            thread: Some(thread),
        }
    }
}

impl Drop for OwnRuntime {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The effects the window was handed.
#[derive(Default)]
struct Told {
    raises: usize,
    exits: usize,
    /// How often the window has drawn since it was first woken.
    drawn: usize,
    /// What a helper's app put on the clipboard.
    copied: Vec<String>,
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

    /// The app of this helper as it starts: with what is kept there, and the sessions that
    /// run there. It starts more of them with the built `reachshell`.
    pub fn of_a_helper(computer: &HelperComputer) -> Self {
        let store = computer.store();
        let found = store.find();
        let start = Start {
            setup: found.at_start().0,
            helper_name: store.helper_name(),
            program: Shipped::At(computer.program.clone()),
            runtime_dir: (!cfg!(windows)).then(|| computer.run_dir()),
            default_label: reach_app::default_label(),
            ..start(SetupAtStart::Missing, &computer.logs())
        };
        let helpers = RealHelpers::for_tests(
            computer.program.clone(),
            &computer.run_dir(),
            &computer.device_key(),
            &computer.logs(),
        );
        let app = App::new(start, Instant::now().into_std());
        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        let mut window = {
            let _inside = runtime.enter();
            let (setup, dir) = (found.into_setup(), computer.dir.clone());
            Self::runs(app, NoHosts, helpers, setup, dir, Some(store))
        };
        window.own = Some(OwnRuntime::runs(runtime));
        window
    }

    /// The app is gone, as after a crash of it: its driver and the helper's task, and
    /// whatever they had open. What it has started is not told.
    pub fn gone(self) {
        assert!(
            self.own.is_some(),
            "only a helper's app has tasks of its own"
        );
    }

    fn with_hosts<H: Hosts>(
        relay: &str,
        token: Option<&str>,
        hosts: impl FnOnce(&App, &Path) -> H,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let setup = RelaySetup {
            relay: RelayUrl::parse(relay).unwrap(),
            access_token: token.map(|token| AccessToken::parse(token).unwrap()),
        };
        let ready = SetupAtStart::Ready(relay_of(&setup, Source::Stored));
        let start = start(ready, &dir.path().join("host"));
        let app = App::new(start, Instant::now().into_std());
        let hosts = hosts(&app, dir.path());
        Self::runs(app, hosts, NoHelpers, Some(setup), Arc::new(dir), None)
    }

    fn runs<H: Hosts, P: Helpers>(
        app: App,
        hosts: H,
        helpers: P,
        setup: Option<RelaySetup>,
        dir: Arc<TempDir>,
        store: Option<Store>,
    ) -> Self {
        let (to_window, effects) = mpsc::channel(16);
        let (wake, woken) = watch::channel(());
        let wake = move || wake.send_replace(());
        let driver = Driver::spawn(app, hosts, helpers, setup, to_window, wake);
        let (tell, told) = watch::channel(Told::default());
        let window = Self {
            driver,
            dir,
            woken,
            draws: Arc::new(AtomicBool::new(true)),
            seen: Arc::default(),
            told,
            own: None,
        };
        draw(&window.driver, &window.seen);
        tokio::spawn(play_window(
            window.driver.clone(),
            window.woken.clone(),
            effects,
            window.draws.clone(),
            window.seen.clone(),
            tell,
            store,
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

    /// From Start to the verification code of a session with this person: the name of the
    /// session, and the code as the helper reads it.
    pub async fn connects(&self, person: &str, invite: &str) -> (SessionName, VerificationCode) {
        self.driver.act(Action::GiveHelp);
        self.connects_from_prepare(person, invite).await
    }

    /// The same with the screen for it open.
    pub async fn connects_from_prepare(
        &self,
        person: &str,
        invite: &str,
    ) -> (SessionName, VerificationCode) {
        self.driver.act(Action::PersonIs(person.to_owned()));
        let invite = invite.to_owned().into();
        self.driver.act(Action::Connect { invite });
        let frame = self.until("the verification code", |frame| match &frame.screen {
            Screen::Code(code) => code.digits.is_some(),
            Screen::Connecting(_) => false,
            Screen::Prepare(_) => true,
            _ => panic!("another screen comes after \"Connect\""),
        });
        match &frame.await.screen {
            Screen::Code(code) => {
                let digits = code.digits.unwrap().map(|digit| char::from(b'0' + digit));
                let digits = String::from_iter(digits);
                (code.name, digits.parse().unwrap())
            }
            Screen::Prepare(why) => panic!("no session: {:?} {:?}", why.above, why.reason),
            _ => unreachable!(),
        }
    }

    /// The person opens a session from the list, once the list takes a press.
    pub async fn shows(&self, name: SessionName) {
        self.until_offered(Control::ShowSession(name)).await;
        within("the list to take a press", async {
            // A press right after its rows have moved is for nobody.
            while matches!(self.driver.frame(0..0).screen, Screen::Start(_)) {
                self.driver.act(Action::ShowSession(name));
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await;
    }

    /// Waits until this can be pressed.
    pub async fn until_offered(&self, control: Control) -> Frame {
        self.until(&format!("{control:?} to be offered"), |frame| {
            let mut offers = frame.offers.iter();
            offers.any(|offer| offer.control == control && offer.enabled)
        })
        .await
    }

    /// Waits for the end of the helper's session in view, and for its reason.
    pub async fn help_ended(&self) -> HelperEndedScreen {
        let frame = self.until("the end of the session, and why", |frame| {
            matches!(&frame.screen, Screen::HelperEnded(ended)
                if ended.why.0 != Text::HelpEndedUnknown)
        });
        match frame.await.screen {
            Screen::HelperEnded(ended) => ended,
            _ => unreachable!(),
        }
    }

    /// Waits until the helper's app has put a text on the clipboard, and gives the last.
    pub async fn copied(&self) -> String {
        let mut told = self.told.clone();
        let copied = told.wait_for(|told| !told.copied.is_empty());
        let copied = within("a text on the clipboard", copied).await;
        copied.unwrap().copied.last().unwrap().clone()
    }

    /// Waits until the window has drawn a frame with this in its `Debug`. What
    /// [`until`](Self::until) sees can be gone before that.
    pub async fn until_drawn(&self, wanted: &str) {
        let is_drawn = |_: &Told| {
            let seen = self.seen.lock().unwrap();
            seen.iter().any(|text| text.contains(wanted))
        };
        let mut told = self.told.clone();
        let drawn = told.wait_for(is_drawn);
        assert!(
            within(&format!("{wanted} to be drawn"), drawn)
                .await
                .is_ok()
        );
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
    store: Option<Store>,
) {
    while woken.changed().await.is_ok() {
        while let Ok(effect) = effects.try_recv() {
            let effect = match &store {
                Some(store) => keeps(&driver, store, effect),
                None => Some(effect),
            };
            tell.send_modify(|told| match effect {
                Some(Effect::RaiseWindow) => told.raises += 1,
                Some(Effect::Exit) => told.exits += 1,
                Some(Effect::CopySentence(text)) => told.copied.push(text),
                Some(Effect::CopySetupText(text)) => told.copied.push(text.to_string()),
                _ => {}
            });
        }
        if !draws.load(Ordering::SeqCst) {
            continue;
        }
        draw(&driver, &seen);
        tell.send_modify(|told| told.drawn += 1);
    }
}

/// What the app is when it starts.
fn start(setup: SetupAtStart, log_folder: &Path) -> Start {
    Start {
        language: Language::En,
        setup,
        beside: Vec::new(),
        elevated: false,
        can_elevate: false,
        shows_folder: reach_app::ShowsFolder::Yes,
        log_folder: log_folder.to_owned(),
        command_line: reach_app::CommandLine::NotShipped,
        search_path: reach_app::SearchPath::Changed,
        version: env!("CARGO_PKG_VERSION"),
        watch_frames: true,
        helper_name: None,
        program: Shipped::Missing,
        runtime_dir: None,
        default_label: String::new(),
    }
}

/// Keeps what the app wants kept, as the window does. Gives back any other effect.
fn keeps(driver: &Driver, store: &Store, effect: Effect) -> Option<Effect> {
    let report = match effect {
        Effect::StoreSetup(text) => {
            let stored = store.store(&text).map(|setup| {
                let relay = relay_of(&setup, Source::Stored);
                driver.set_setup(Some(setup));
                relay
            });
            Report::SetupStored(stored.map_err(|error| error.to_string()))
        }
        Effect::StoreHelperName(name) => {
            let stored = store.set_helper_name(name.as_deref());
            Report::HelperNameStored(stored.map_err(|error| error.to_string()))
        }
        other => return Some(other),
    };
    driver.report(report);
    None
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
