//! A host whose person sits at the app: its real driver, model and host core,
//! and in the place of the window a task that takes what a window is handed.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use reach_app::{
    Action, App, Control, Driver, Effect, EndedScreen, FRAME_ROWS, Frame, Hosts, InviteState,
    Language, LiveScreen, Presence, RowText, Screen, SetupAtStart, Source, Start, Text, fill,
};
use reach_client::{ActiveSession, DeviceKey, PendingSession, open};
use reach_host::{Host, HostConfig, HostError, HostEvents, HostHandle};
use reach_proto::code::VerificationCode;
use reach_proto::ids::{AccessToken, RelayUrl};
use reach_proto::invite::Invite;
use reach_proto::setup::RelaySetup;
use reach_text::shown_line;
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
    exits: watch::Receiver<bool>,
}

impl AppWindow {
    /// The app on its start screen, with a setup text for this relay.
    pub fn new(relay: &str, token: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let setup = RelaySetup {
            relay: RelayUrl::parse(relay).unwrap(),
            access_token: token.map(|token| AccessToken::parse(token).unwrap()),
        };
        let hosts = RigHosts {
            audit_dir: dir.path().join("host"),
            command_files: dir.path().join("command_files"),
        };
        let start = Start {
            language: Language::En,
            setup: SetupAtStart::Ready(reach_app::Relay {
                host_and_port: shown_line(setup.relay.authority()),
                has_token: token.is_some(),
                source: Source::Stored,
            }),
            beside_note: None,
            elevated: false,
            can_elevate: false,
            can_show_folder: true,
            log_folder: hosts.audit_dir.clone(),
            version: env!("CARGO_PKG_VERSION"),
            watch_frames: true,
        };
        let app = App::new(start, Instant::now().into_std());
        let (to_window, effects) = mpsc::channel(16);
        let (wake, woken) = watch::channel(());
        let wake = move || wake.send_replace(());
        let driver = Driver::spawn(app, hosts, Some(setup), to_window, wake);
        let (exit, exits) = watch::channel(false);
        let window = Self {
            driver,
            dir,
            woken,
            draws: Arc::new(AtomicBool::new(true)),
            seen: Arc::default(),
            exits,
        };
        draw(&window.driver, &window.seen);
        tokio::spawn(play_window(
            window.driver.clone(),
            window.woken.clone(),
            effects,
            window.draws.clone(),
            window.seen.clone(),
            exit,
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

    /// Waits until the session is over or is being ended.
    pub async fn ending(&self) {
        self.until("the end to begin", |frame| {
            live(frame).is_none_or(|live| live.disconnecting)
        })
        .await;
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
        let mut exits = self.exits.clone();
        let exited = within("the program to end", exits.wait_for(|exits| *exits)).await;
        assert!(exited.is_ok());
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
    exit: watch::Sender<bool>,
) {
    while woken.changed().await.is_ok() {
        while let Ok(effect) = effects.try_recv() {
            if matches!(effect, Effect::Exit) {
                exit.send_replace(true);
            }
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
