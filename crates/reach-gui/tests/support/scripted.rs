//! An app that the events of a host bring to each of its screens, for the tests of
//! the drawing in `src/draw`. It is here because nothing below `src` names an
//! event of the host core (`the_window_names_no_host_event`), tests included.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use reach_app::{
    Action, App, Effect, Events, Hosts, KEYS_AFTER, Language, Problem, Relay, SettingsFile,
    SetupAtStart, Shown, Source, Start, Text,
};
use reach_host::{
    Connector, ConnectorError, EndReason, Host, HostConfig, HostError, HostEvent, HostEvents,
    HostHandle, SpendReason, Trouble,
};
use reach_proto::exec::Shell;
use reach_proto::ids::{DeviceKeyFingerprint, RelayUrl};
use reach_proto::setup::RelaySetup;
use reach_proto::transfer::Direction;
use tempfile::TempDir;
use tokio::io::DuplexStream;
use tokio::sync::{mpsc, oneshot};

/// As many characters as the model lets through, and as wide.
pub(crate) fn longest_labels() -> [String; 5] {
    [
        "W".repeat(64),
        // Not in the fonts, and wider than what is.
        "\u{6f22}".repeat(64),
        "Verbindung erlauben (verified) ".repeat(3),
        // As many marks on a letter as are let through, above and below.
        "W\u{301}\u{323}".repeat(22),
        format!("W{}W", " ".repeat(62)),
    ]
}

/// The app at Start, with these rights.
pub(crate) fn started(language: Language, elevated: bool) -> App {
    App::new(at_start(language, elevated), Instant::now())
}

/// The app without a setup text, or with a file beside the program that has this
/// problem.
pub(crate) fn setting_up(language: Language, problem: Option<Text>) -> App {
    let setup = match problem {
        None => SetupAtStart::Missing,
        Some(sentence) => SetupAtStart::Problem(Problem {
            of: Some(SettingsFile::BesideProgram),
            sentence,
            rows: Vec::new(),
        }),
    };
    let start = Start {
        setup,
        ..at_start(language, false)
    };
    App::new(start, Instant::now())
}

fn at_start(language: Language, elevated: bool) -> Start {
    let relay = Relay {
        host_and_port: Shown::new(),
        has_token: false,
        source: Source::Stored,
    };
    Start {
        language,
        setup: SetupAtStart::Ready(relay),
        beside: Vec::new(),
        elevated,
        can_elevate: false,
        shows_folder: reach_app::ShowsFolder::Yes,
        log_folder: PathBuf::from("/logs"),
        version: "0.1.0",
        watch_frames: true,
    }
}

pub(crate) fn starting(language: Language) -> App {
    let mut app = started(language, false);
    app.action(Action::GetHelp, Instant::now());
    app
}

pub(crate) fn connecting(language: Language) -> App {
    let mut app = starting(language);
    relay_is_called(&mut app, "relay.example:443", Instant::now());
    app
}

pub(crate) fn relay_fails(app: &mut App, now: Instant) {
    let error = ConnectorError::Unavailable(Trouble::CertificateNotTrusted, "why".into());
    app.event(HostEvent::RelayUnreachable { error }, now);
}

pub(crate) fn relay_is_called(app: &mut App, relay: &str, now: Instant) {
    let relay = relay.to_owned();
    app.event(HostEvent::RelayConnecting { relay }, now);
}

/// A note with three texts that the system or somebody on it chose.
pub(crate) fn files_stay(app: &mut App, name: &str, now: Instant) {
    let event = HostEvent::LeftoversRemain {
        directory: name.into(),
        entry: name.into(),
        reason: name.to_owned(),
    };
    app.event(event, now);
}

/// Nobody used the invite in time, or its request was over, and the host closed.
pub(crate) fn invite_ends(app: &mut App, now: Instant) {
    let reason = SpendReason::Expired;
    app.event(HostEvent::InviteSpent { reason }, now);
    app.report(reach_app::Report::HostClosed { in_time: true }, now);
}

/// No invite of anybody's, as long as one is.
pub(crate) fn invited(language: Language) -> App {
    let mut app = connecting(language);
    let event = HostEvent::InviteReady {
        invite: format!("rs1.{}", "abcdefgh".repeat(30)).into(),
        expires_in: Duration::from_secs(600),
    };
    app.event(event, Instant::now());
    app
}

pub(crate) fn ask(app: &mut App, label: &str, elevated: bool, now: Instant) -> Vec<Effect> {
    let event = HostEvent::ApprovalRequested {
        label: label.to_owned(),
        device: DeviceKeyFingerprint([7; 32]),
        elevated,
    };
    app.event(event, now)
}

/// Just asked: the code boxes take no keys yet.
pub(crate) fn asked(language: Language, label: &str) -> App {
    let mut app = invited(language);
    ask(&mut app, label, false, Instant::now());
    app
}

/// Asked, and that long ago that the code boxes take keys.
pub(crate) fn asked_a_while_ago(language: Language, label: &str) -> App {
    let mut app = asked(language, label);
    app.tick(Instant::now() + KEYS_AFTER);
    app
}

pub(crate) fn with_digits(mut app: App, how_many: u8) -> App {
    for digit in 1..=how_many {
        app.action(Action::Digit(digit), Instant::now() + KEYS_AFTER);
    }
    app
}

pub(crate) fn live(language: Language, label: &str) -> App {
    let mut app = with_digits(asked_a_while_ago(language, label), 6);
    app.action(Action::Allow, Instant::now() + KEYS_AFTER);
    session_begins(&mut app);
    app
}

pub(crate) fn session_begins(app: &mut App) {
    let audit_log = Some(PathBuf::from("/logs/2026-12-31/one.jsonl"));
    app.event(HostEvent::SessionActive { audit_log }, Instant::now());
}

pub(crate) fn command(app: &mut App, seq: u64, text: &str) {
    let event = HostEvent::CommandStarted {
        seq,
        shell: Shell::Bash,
        text: text.to_owned(),
    };
    app.event(event, Instant::now());
}

pub(crate) fn output(app: &mut App, seq: u64, stderr: bool, text: &str) {
    let bytes = text.as_bytes().to_vec().into();
    let event = HostEvent::CommandOutput { seq, stderr, bytes };
    app.event(event, Instant::now());
}

/// A file that is sent from this computer.
pub(crate) fn sending(app: &mut App, seq: u64, path: &str) {
    let event = HostEvent::TransferStarted {
        seq,
        direction: Direction::FromHost,
        path: path.to_owned(),
        size: None,
        force: false,
    };
    app.event(event, Instant::now());
}

/// The session is over, and with it whatever ran. The live view is there until the
/// host core has said its last.
pub(crate) fn session_ends(app: &mut App) {
    session_ends_at(app, Instant::now());
}

pub(crate) fn session_ends_at(app: &mut App, now: Instant) {
    let reason = EndReason::HelperDisconnected;
    app.event(HostEvent::SessionEnded { reason }, now);
}

/// A command with every kind of row, and a transfer that was cut off.
pub(crate) fn with_rows(language: Language) -> App {
    let mut app = live(language, "anna");
    command(&mut app, 1, "ls -l\rx");
    output(&mut app, 1, false, "one\n");
    output(&mut app, 1, true, "no such file\rtwo\n");
    sending(&mut app, 2, "/home/anna/a");
    session_ends(&mut app);
    app
}

/// An older command wrote where nobody sees it.
pub(crate) fn output_above(language: Language) -> App {
    let mut app = live(language, "anna");
    command(&mut app, 1, "older");
    command(&mut app, 2, "newer");
    output(&mut app, 2, false, &"x\n".repeat(200));
    output(&mut app, 1, false, "above\n");
    app
}

/// After a session, with a file that was broken off and everything else an end
/// screen can have, but for what a failure of the driver adds.
pub(crate) fn ended(language: Language, label: &str) -> App {
    let now = Instant::now();
    let mut app = live(language, label);
    sending(&mut app, 1, "/home/anna/a");
    host_is_over(&mut app, now);
    app
}

/// A command, and after it the end of the session and of its host.
fn host_is_over(app: &mut App, now: Instant) {
    command(app, 2, "ls");
    session_ends(app);
    let reason = SpendReason::SessionEnded;
    app.event(HostEvent::InviteSpent { reason }, now);
    app.report(reach_app::Report::HostClosed { in_time: true }, now);
}

/// A session of an app that runs elevated on Windows, with its logs in this folder.
pub(crate) fn live_elevated(language: Language, log_folder: &str) -> App {
    live_from(Start {
        shows_folder: reach_app::ShowsFolder::Elevated,
        log_folder: PathBuf::from(log_folder),
        ..at_start(language, true)
    })
}

/// A session with its logs in this folder, which the app can show.
pub(crate) fn live_with_logs_in(language: Language, log_folder: PathBuf) -> App {
    live_from(Start {
        log_folder,
        ..at_start(language, false)
    })
}

fn live_from(start: Start) -> App {
    let now = Instant::now();
    let elevated = start.elevated;
    let mut app = App::new(start, now);
    app.action(Action::GetHelp, now);
    ask(&mut app, "anna", elevated, now);
    app.tick(now + KEYS_AFTER);
    let mut app = with_digits(app, 6);
    app.action(Action::Allow, now + KEYS_AFTER);
    session_begins(&mut app);
    app
}

/// The same after its end, with what [`ended`] has.
pub(crate) fn ended_elevated(language: Language, log_folder: &str) -> App {
    let mut app = live_elevated(language, log_folder);
    sending(&mut app, 1, "/home/anna/a");
    host_is_over(&mut app, Instant::now());
    app
}

pub(crate) fn closing(language: Language) -> App {
    let mut app = live(language, "anna");
    app.action(Action::CloseWindow, Instant::now());
    app
}

/// One app for each screen, and for the states in which other controls are there
/// or enabled.
pub(crate) fn every_screen(language: Language) -> Vec<(&'static str, App)> {
    let now = Instant::now();
    let mut no_relay = connecting(language);
    relay_fails(&mut no_relay, now);
    let mut trouble = invited(language);
    relay_fails(&mut trouble, now);
    let mut copied = invited(language);
    copied.action(Action::CopyInvite, now);
    let mut answered = with_digits(asked_a_while_ago(language, "anna"), 6);
    answered.action(Action::Allow, now + KEYS_AFTER);
    let mut disconnecting = live(language, "anna");
    disconnecting.action(Action::Disconnect, now);
    let mut news = live(language, "anna");
    news.action(
        Action::Scrolled {
            at_end: false,
            top: None,
        },
        now,
    );
    news.event(HostEvent::InfoSent { seq: 1 }, now);
    let mut failed = ended(language, "anna");
    failed.driver_has_failed(now);
    let mut overdue = closing(language);
    overdue.report(reach_app::Report::HostClosed { in_time: false }, now);
    let asked_before = || asked_a_while_ago(language, "anna");
    vec![
        ("Setup", setting_up(language, None)),
        (
            "Setup, a problem",
            setting_up(language, Some(Text::SetupDamaged)),
        ),
        ("Start", started(language, false)),
        ("Start, elevated", started(language, true)),
        ("Starting", starting(language)),
        ("Invite, connecting", connecting(language)),
        ("Invite, unreachable", no_relay),
        ("Invite, ready", invited(language)),
        ("Invite, ready, and trouble", trouble),
        ("Invite, copied", copied),
        ("Approval, just asked", asked(language, "anna")),
        ("Approval, no digit", asked_before()),
        ("Approval, five digits", with_digits(asked_before(), 5)),
        ("Approval, six digits", with_digits(asked_before(), 6)),
        ("Approval, answered", answered),
        ("Live", live(language, "anna")),
        ("Live, with rows", with_rows(language)),
        ("Live, something new", news),
        ("Live, output above", output_above(language)),
        ("Live, disconnecting", disconnecting),
        ("Live, elevated", live_elevated(language, "/logs")),
        ("Closing", closing(language)),
        ("Ended", ended(language, "anna")),
        ("Ended, elevated", ended_elevated(language, "/logs")),
        ("Ended, the driver failed", failed),
        ("Ended, not closed in time", overdue),
        ("Already open", App::already_open(language)),
    ]
}

/// For a relay that nobody calls.
pub(crate) fn setup() -> RelaySetup {
    RelaySetup {
        relay: RelayUrl::parse("wss://relay.example").unwrap(),
        access_token: None,
    }
}

/// Hosts whose start goes on until the test ends it, and that never come to be.
pub(crate) struct NeverStarted(pub(crate) oneshot::Receiver<()>);

/// What such a host would say.
pub(crate) struct Silence;

impl Events for Silence {
    async fn next_event(&mut self) -> Option<HostEvent> {
        None
    }
}

impl Hosts for NeverStarted {
    type Events = Silence;

    async fn start(&mut self, _: &RelaySetup) -> Result<(HostHandle, Silence), HostError> {
        let _ = (&mut self.0).await;
        Err(HostError::Randomness)
    }
}

/// A host of the host core to which no helper ever comes, and what the test has it
/// say. Its own events are taken and not passed on.
pub(crate) struct Script {
    says: mpsc::UnboundedSender<Option<HostEvent>>,
    started: oneshot::Receiver<HostHandle>,
    _files: TempDir,
}

impl Script {
    /// The host, once it is started.
    pub(crate) async fn host(&mut self) -> HostHandle {
        (&mut self.started).await.expect("a host is started")
    }

    /// A helper asks to be let in.
    pub(crate) fn asks(&self) {
        self.says(HostEvent::ApprovalRequested {
            label: "anna".to_owned(),
            device: DeviceKeyFingerprint([7; 32]),
            elevated: false,
        });
    }

    /// A session in which the helper has a command run.
    pub(crate) fn runs_a_command(&self) {
        self.asks();
        self.says(HostEvent::SessionActive { audit_log: None });
        self.says(HostEvent::CommandStarted {
            seq: 1,
            shell: Shell::Sh,
            text: "ls".to_owned(),
        });
    }

    /// The task of the driver panics over what the host says next, without a word on
    /// the output of the test.
    pub(crate) fn fails_the_driver(&self) {
        assert!(self.says.send(None).is_ok(), "the host is over");
    }

    fn says(&self, event: HostEvent) {
        assert!(self.says.send(Some(event)).is_ok(), "the host is over");
    }
}

/// Starts the host of a [`Script`], once.
pub(crate) struct Scripted {
    config: HostConfig,
    said: Option<mpsc::UnboundedReceiver<Option<HostEvent>>>,
    started: Option<oneshot::Sender<HostHandle>>,
}

pub(crate) fn scripted_host() -> (Script, Scripted) {
    let files = tempfile::tempdir().unwrap();
    let (says, said) = mpsc::unbounded_channel();
    let (starts, started) = oneshot::channel();
    let config = HostConfig {
        relay: setup().relay,
        access_token: None,
        audit_dir: files.path().join("logs"),
        command_files: Some(files.path().join("command_files")),
    };
    let script = Script {
        says,
        started,
        _files: files,
    };
    let hosts = Scripted {
        config,
        said: Some(said),
        started: Some(starts),
    };
    (script, hosts)
}

struct NobodyComes;

impl Connector for NobodyComes {
    type Stream = DuplexStream;

    async fn next(&mut self) -> Result<DuplexStream, ConnectorError> {
        std::future::pending().await
    }
}

/// Over once the host is closed and the test has dropped its [`Script`].
pub(crate) struct ScriptedEvents {
    /// None is a panic.
    said: mpsc::UnboundedReceiver<Option<HostEvent>>,
    host: HostEvents,
    host_is_closed: bool,
}

impl Events for ScriptedEvents {
    async fn next_event(&mut self) -> Option<HostEvent> {
        loop {
            tokio::select! {
                biased;
                Some(event) = self.said.recv() => match event {
                    Some(event) => return Some(event),
                    None => std::panic::resume_unwind(Box::new("in a test")),
                },
                event = self.host.recv(), if !self.host_is_closed => {
                    self.host_is_closed = event.is_none();
                }
                else => return None,
            }
        }
    }
}

impl Hosts for Scripted {
    type Events = ScriptedEvents;

    async fn start(&mut self, _: &RelaySetup) -> Result<(HostHandle, ScriptedEvents), HostError> {
        let (said, started) = (self.said.take().unwrap(), self.started.take().unwrap());
        let config = HostConfig {
            relay: self.config.relay.clone(),
            access_token: None,
            audit_dir: self.config.audit_dir.clone(),
            command_files: self.config.command_files.clone(),
        };
        let (handle, host) = Host::start_with(config, NobodyComes).await?;
        let _ = started.send(handle.clone());
        let events = ScriptedEvents {
            said,
            host,
            host_is_closed: false,
        };
        Ok((handle, events))
    }
}
