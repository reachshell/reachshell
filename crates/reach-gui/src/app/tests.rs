//! The window over a real driver, drawn without a window.
#![allow(clippy::disallowed_methods)] // A panic in such a task is what fails a test.

use std::sync::mpsc::channel;
use std::time::Duration;

use egui::{OutputCommand, ViewportEvent, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use reach_app::{App, CLOSE_TIMEOUT, Elevation, Hosts, InviteState, NoHelpers, Screen, Store};
use tokio::sync::oneshot;

use super::*;
use crate::command_line::Places;
use crate::draw::scripted::{self, NeverStarted};
use crate::life::{Instance, Restart};
use crate::platform::Launch;
use crate::platform::testing::on_exit;
use crate::window::{MIN_WINDOW, first_frame_commands};

const EN: Language = Language::En;

/// Longest a test waits in real time for another thread.
const PATIENCE: Duration = Duration::from_secs(60);

/// What a window needs, and the end of the start of its host. The runtime of the
/// test is the driver's.
fn parts(app: App) -> (Window, oneshot::Sender<()>) {
    let (ends, end) = oneshot::channel();
    (over(app, NeverStarted(end), Duration::ZERO), ends)
}

/// The window over these hosts, whose end waits that long for one.
fn over(app: App, hosts: impl Hosts, limit: Duration) -> Window {
    over_store(app, hosts, limit, Store::new(None, None))
}

fn over_store(app: App, hosts: impl Hosts, limit: Duration, store: Store) -> Window {
    over_restart(app, hosts, limit, store, Restart::of_nobody())
}

fn over_restart(
    app: App,
    hosts: impl Hosts,
    limit: Duration,
    store: Store,
    restart: Restart,
) -> Window {
    over_all(app, hosts, limit, store, restart, FileManager::of_nobody())
}

fn over_all(
    app: App,
    hosts: impl Hosts,
    limit: Duration,
    store: Store,
    restart: Restart,
    file_manager: FileManager,
) -> Window {
    let (to_window, effects) = mpsc::channel(16);
    let setup = Some(scripted::setup());
    let driver = Driver::spawn(app, hosts, NoHelpers, setup, to_window, || {});
    let settings = Settings::new(store, driver.clone(), Places::nowhere()).unwrap();
    let ending = Ending::new(driver.clone(), settings.clone(), limit);
    Window::new(
        driver,
        effects,
        settings,
        ending,
        restart,
        file_manager,
        Arc::default(),
    )
}

struct Rig {
    harness: Harness<'static, Window>,
    driver: Driver,
    /// Ends the start of the host, which comes to nothing.
    ends: Option<oneshot::Sender<()>>,
}

impl Rig {
    /// The window as the toolkit runs it, one second after its first frame.
    fn new(app: App) -> Self {
        let (window, ends) = parts(app);
        Self::of(window, ends)
    }

    fn of(window: Window, ends: oneshot::Sender<()>) -> Self {
        let driver = window.driver.clone();
        let harness = Harness::builder()
            .with_size(egui::Vec2::from(MIN_WINDOW) + egui::vec2(16.0, 16.0))
            .with_step_dt(0.25)
            .allow_missing_glyphs()
            .build_ui_state(
                |ui, window: &mut Window| {
                    let mut frame = eframe::Frame::_new_kittest();
                    eframe::App::logic(window, ui.ctx(), &mut frame);
                    eframe::App::ui(window, ui, &mut frame);
                },
                window,
            );
        let mut rig = Self {
            harness,
            driver,
            ends: Some(ends),
        };
        for _ in 0..5 {
            rig.frame();
        }
        rig
    }

    /// One frame, and what the window was told in it.
    fn frame(&mut self) -> Vec<ViewportCommand> {
        self.harness.step();
        let output = &self.harness.output().viewport_output;
        output[&ViewportId::ROOT].commands.clone()
    }

    /// One frame in which the system asks the window to close.
    fn frame_with_close_request(&mut self) -> Vec<ViewportCommand> {
        let viewports = &mut self.harness.input_mut().viewports;
        let window = viewports.entry(ViewportId::ROOT).or_default();
        window.events.push(ViewportEvent::Close);
        self.frame()
    }

    /// Lets the driver come to what waits for it.
    async fn the_driver_runs(&self) {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }

    fn screen(&self) -> Screen {
        self.driver.frame(0..0).screen
    }

    /// What was put on the clipboard in the last frame. Not to be printed: it can
    /// be an invite.
    fn copied(&self) -> Vec<String> {
        let commands = self.harness.output().platform_output.commands.iter();
        commands
            .filter_map(|command| match command {
                OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// Presses the button with these words. The last frame is that of the press.
    fn press(&mut self, text: Text) {
        self.harness.get_by_label(text.in_language(EN)).click();
        self.harness.step();
    }

    fn has(&self, text: Text) -> bool {
        self.harness.query_by_label(text.in_language(EN)).is_some()
    }
}

fn closes(commands: &[ViewportCommand]) -> bool {
    commands.contains(&ViewportCommand::Close)
}

#[tokio::test(start_paused = true)]
async fn a_close_request_is_cancelled_and_becomes_close_window() {
    let mut rig = Rig::new(scripted::started(EN, false));
    rig.driver.act(Action::GetHelp);
    assert!(matches!(rig.screen(), Screen::Starting));
    let commands = rig.frame_with_close_request();
    assert!(commands.contains(&ViewportCommand::CancelClose));
    assert!(!closes(&commands));
    assert!(matches!(rig.screen(), Screen::Closing));
    // However often it is asked.
    let commands = rig.frame_with_close_request();
    assert!(commands.contains(&ViewportCommand::CancelClose));
    assert!(!closes(&commands));
}

/// A minimised window can be closed from the task bar. The toolkit then runs
/// `logic` alone, and closes the window by itself unless it is told not to.
#[tokio::test(start_paused = true)]
async fn a_close_request_counts_also_in_a_window_that_is_not_drawn() {
    let (mut window, _ends) = parts(scripted::live(EN, "anna"));
    let driver = window.driver.clone();
    let mut input = egui::RawInput::default();
    let viewport = input.viewports.entry(ViewportId::ROOT).or_default();
    viewport.events.push(ViewportEvent::Close);
    let output = egui::Context::default().run_logic(&input, |ctx| {
        eframe::App::logic(&mut window, ctx, &mut eframe::Frame::_new_kittest());
    });
    let commands = &output.viewport_commands[&ViewportId::ROOT];
    assert!(commands.contains(&ViewportCommand::CancelClose));
    assert!(matches!(driver.frame(0..0).screen, Screen::Closing));
}

#[tokio::test(start_paused = true)]
async fn the_window_closes_on_exit_and_not_before() {
    let mut rig = Rig::new(scripted::started(EN, false));
    rig.driver.act(Action::GetHelp);
    rig.frame_with_close_request();
    for _ in 0..5 {
        rig.the_driver_runs().await;
        assert!(!closes(&rig.frame()), "the host is still there");
    }
    rig.ends.take().unwrap().send(()).unwrap();
    rig.the_driver_runs().await;
    assert!(!rig.driver.has_host());
    assert!(closes(&rig.frame()));
    // The toolkit asks once more, for that command, and this time it may close.
    let commands = rig.frame_with_close_request();
    assert!(!commands.contains(&ViewportCommand::CancelClose));
}

/// The toolkit can end the program after this call without returning from it.
#[tokio::test]
async fn invariant_5_the_last_call_of_the_toolkit_ends_the_host() {
    let (mut script, hosts) = scripted::scripted_host();
    let mut window = over(scripted::started(EN, false), hosts, PATIENCE);
    window.driver.act(Action::GetHelp);
    let host = script.host().await;
    drop(script);
    let exits = tokio::task::spawn_blocking(move || {
        on_exit(&mut window);
        window.driver.has_host()
    });
    assert!(!exits.await.unwrap(), "the host is still there");
    tokio::time::timeout(PATIENCE, host.closed()).await.unwrap();
}

/// The person waited for the host once and has closed the window since: another
/// half minute would hold a program that nobody sees any more.
#[tokio::test(start_paused = true)]
async fn after_exit_nothing_waits_for_the_host_again() {
    const LIMIT: Duration = Duration::from_secs(3);
    let (ends, end) = oneshot::channel();
    let window = over(scripted::started(EN, false), NeverStarted(end), LIMIT);
    let mut rig = Rig::of(window, ends);
    rig.driver.act(Action::GetHelp);
    assert!(!closes(&rig.frame_with_close_request()));
    tokio::time::sleep(CLOSE_TIMEOUT + Duration::from_secs(1)).await;
    assert!(closes(&rig.frame_with_close_request()));
    assert!(rig.driver.has_host(), "it closed after all");
    let begin = std::time::Instant::now();
    on_exit(rig.harness.state_mut());
    assert!(begin.elapsed() < LIMIT, "it waited once more");
}

/// Without a host there is nothing to wait for.
#[tokio::test(start_paused = true)]
async fn a_window_without_a_host_closes_at_once() {
    for app in [scripted::started(EN, false), App::already_open(EN)] {
        let mut rig = Rig::new(app);
        assert!(!closes(&rig.frame()));
        assert!(closes(&rig.frame_with_close_request()));
    }
}

/// The driver ends a session of which no frame comes.
#[tokio::test(start_paused = true)]
async fn every_frame_is_reported() {
    let mut rig = Rig::new(scripted::live(EN, "anna"));
    for second in 0..60 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        rig.frame();
        assert!(matches!(rig.screen(), Screen::Live(_)), "{second} s");
    }
    // The same session without the reports.
    tokio::time::sleep(Duration::from_secs(25)).await;
    assert!(!matches!(rig.screen(), Screen::Live(_)));
}

/// What happens while a frame is being drawn is not on it. If it counted as seen, a
/// helper could ask to be let in at a window that hangs from then on.
#[tokio::test(start_paused = true)]
async fn what_comes_while_a_frame_is_drawn_does_not_count_as_seen() {
    let (mut script, hosts) = scripted::scripted_host();
    let mut window = over(scripted::started(EN, false), hosts, Duration::ZERO);
    let driver = window.driver.clone();
    let asks = move |driver: &Driver| matches!(driver.frame(0..0).screen, Screen::Approval(_));
    driver.act(Action::GetHelp);
    let _host = script.host().await;
    // Not on the thread of the driver, which goes on while this one draws. The
    // paused clock stands still meanwhile.
    let draws = tokio::task::spawn_blocking(move || {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            eframe::App::logic(&mut window, ui.ctx(), &mut eframe::Frame::_new_kittest());
            let driver = window.driver.clone();
            window.show(ui, |_, frame, _| {
                assert!(!matches!(frame.screen, Screen::Approval(_)));
                script.asks();
                let end = std::time::Instant::now() + PATIENCE;
                while !asks(&driver) {
                    assert!(std::time::Instant::now() < end, "nobody asks");
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
        });
        output.textures_delta.clear();
        (window, script)
    });
    let _open = draws.await.unwrap();
    // No other frame comes. The approval itself would wait for minutes.
    tokio::time::sleep(Duration::from_secs(8)).await;
    assert!(asks(&driver), "not for want of a frame");
    tokio::time::sleep(Duration::from_secs(12)).await;
    assert!(!asks(&driver), "a request nobody saw stays open");
}

/// A frame that `logic` alone ran for was not drawn.
#[tokio::test(start_paused = true)]
async fn a_window_that_only_ticks_reports_no_frame() {
    let (mut window, _ends) = parts(scripted::live(EN, "anna"));
    let driver = window.driver.clone();
    let ctx = egui::Context::default();
    let mut logic = || {
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| {
            eframe::App::logic(&mut window, ctx, &mut eframe::Frame::_new_kittest());
        });
    };
    // One `logic` in 12 seconds is a frame that is late, not a window that is away.
    logic();
    tokio::time::sleep(Duration::from_secs(12)).await;
    logic();
    assert!(!matches!(driver.frame(0..0).screen, Screen::Live(_)));

    // A window that is away owes none.
    let (mut window, _ends) = parts(scripted::live(EN, "anna"));
    let driver = window.driver.clone();
    for _ in 0..60 {
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| {
            eframe::App::logic(&mut window, ctx, &mut eframe::Frame::_new_kittest());
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert!(matches!(driver.frame(0..0).screen, Screen::Live(_)));
}

#[tokio::test(start_paused = true)]
async fn the_lock_is_not_held_while_drawing() {
    let (mut window, _ends) = parts(scripted::live(EN, "anna"));
    let driver = window.driver.clone();
    let mut drawn = false;
    let mut output = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
        window.show(ui, |_, frame, _| {
            assert!(matches!(frame.screen, Screen::Live(_)));
            let (tell, told) = channel();
            let driver = driver.clone();
            std::thread::spawn(move || {
                let _ = driver.frame(0..1);
                driver.act(Action::ClickInWindow);
                let _ = tell.send(());
            });
            told.recv_timeout(PATIENCE).expect("the driver is locked");
            drawn = true;
        });
    });
    output.textures_delta.clear();
    assert!(drawn);
}

/// "Copied" is on the screen from the next frame, so the invite has to be on the
/// clipboard in that of the press.
#[tokio::test(start_paused = true)]
async fn the_invite_is_copied_in_the_frame_of_the_press_and_only_then() {
    let app = scripted::invited(EN);
    let Screen::Invite(screen) = app.screen() else {
        panic!("another screen");
    };
    let InviteState::Ready { invite, .. } = &screen.state else {
        panic!("no invite");
    };
    let invite = invite.to_string();
    let mut rig = Rig::new(app);
    assert!(rig.copied().is_empty(), "copied without a press");
    rig.press(Text::CopyInvite);
    assert!(rig.copied() == [invite], "not in this frame");
    rig.frame();
    assert!(rig.has(Text::Copied));
    assert!(rig.copied().is_empty(), "copied twice");
}

#[tokio::test(start_paused = true)]
async fn the_path_is_copied_as_it_is_in_the_frame_of_the_press_and_only_then() {
    let folder = if cfg!(windows) {
        r"C:\a b\logs"
    } else {
        "/a b/logs"
    };
    let app = scripted::live_elevated(EN, folder);
    let mut rig = Rig::new(app);
    assert!(rig.copied().is_empty());
    rig.press(Text::CopyPath);
    assert_eq!(rig.copied(), [folder]);
    rig.frame();
    assert!(rig.has(Text::Copied));
    assert!(rig.copied().is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_line_for_the_shell_is_copied_in_the_frame_of_the_press_and_only_then() {
    let screens = scripted::command_line(EN).into_iter();
    let mut done = screens.filter(|(name, _)| *name == "Command line, done");
    let mut rig = Rig::new(done.next().unwrap().1);
    assert!(rig.copied().is_empty());
    rig.press(Text::CopyLine);
    assert_eq!(rig.copied(), [scripted::LINE]);
    rig.frame();
    assert!(rig.has(Text::Copied));
    assert!(rig.copied().is_empty());
}

/// With the token in it, which is what the other person needs.
#[tokio::test(start_paused = true)]
async fn the_setup_text_is_copied_for_the_other_person_and_only_once() {
    let mut rig = Rig::new(scripted::preparing(EN));
    assert!(rig.copied().is_empty());
    rig.driver.act(Action::CopySetupText);
    rig.frame();
    assert!(
        rig.copied() == [scripted::setup().encode().to_string()],
        "another text, or none"
    );
    rig.frame();
    assert!(rig.copied().is_empty(), "copied twice");
}

#[tokio::test(start_paused = true)]
async fn the_sentence_for_the_agent_is_copied_as_it_is_on_the_screen() {
    let program = std::env::current_exe().unwrap();
    let mut rig = Rig::new(scripted::at_work(EN, program));
    let Screen::Work(screen) = rig.screen() else {
        panic!("another screen");
    };
    assert!(rig.copied().is_empty());
    rig.driver.act(Action::CopyAgentSentence);
    rig.frame();
    assert_eq!(rig.copied(), [screen.sentence.unwrap()]);
    rig.frame();
    assert!(rig.copied().is_empty());
}

/// A session whose logs are in this folder, with this in the place of the file manager,
/// after a press of the button and the answer to it.
fn after_show_log_folder(
    folder: std::path::PathBuf,
    show: impl Fn(&std::path::Path) -> std::io::Result<()> + Send + Sync + 'static,
) -> Rig {
    let (ends, end) = oneshot::channel();
    let (tell, told) = channel();
    let file_manager = FileManager::new(move |folder| {
        let shown = show(folder);
        tell.send(()).unwrap();
        shown
    });
    let window = over_all(
        scripted::live_with_logs_in(EN, folder),
        NeverStarted(end),
        Duration::ZERO,
        Store::new(None, None),
        Restart::of_nobody(),
        file_manager,
    );
    let mut rig = Rig::of(window, ends);
    assert!(told.try_recv().is_err(), "without a press");
    rig.press(Text::ShowLogFolder);
    told.recv_timeout(PATIENCE).expect("nobody was asked");
    rig
}

#[tokio::test]
async fn a_folder_that_was_not_shown_is_said() {
    let place = tempfile::tempdir().unwrap();
    let fails = |_: &std::path::Path| Err(std::io::ErrorKind::NotFound.into());
    let mut rig = after_show_log_folder(place.path().to_owned(), fails);
    rig.until(
        "nothing was reported",
        |rig, _| matches!(rig.screen(), Screen::Live(live) if live.folder.is_some()),
    );
    rig.frame();
    assert!(rig.has(Text::FolderNotShown));
}

/// The one of the logs, and once.
#[tokio::test]
async fn the_file_manager_is_given_the_folder_of_the_logs() {
    let place = tempfile::tempdir().unwrap();
    let asked = Arc::<std::sync::Mutex<Vec<_>>>::default();
    let notes = Arc::clone(&asked);
    let show = move |folder: &std::path::Path| {
        notes.lock().unwrap().push(folder.to_owned());
        Ok(())
    };
    let mut rig = after_show_log_folder(place.path().to_owned(), show);
    for _ in 0..3 {
        rig.frame();
    }
    assert!(!rig.has(Text::FolderNotShown));
    assert_eq!(*asked.lock().unwrap(), [place.path()]);
}

/// Start of an app that can be restarted, with this in the place of the system.
/// Gives the window after the press, once the answer is there.
fn restarted(launch: impl Fn(&Launch) -> Elevation + Send + Sync + 'static) -> Rig {
    let (ends, end) = oneshot::channel();
    let (tell, told) = channel();
    let restart = Restart::new(None, Instance::CannotLock, move |what| {
        let came = launch(what);
        tell.send(()).unwrap();
        came
    });
    let window = over_restart(
        scripted::can_restart(EN),
        NeverStarted(end),
        Duration::ZERO,
        Store::new(None, None),
        restart,
    );
    let mut rig = Rig::of(window, ends);
    assert!(told.try_recv().is_err(), "without a press");
    rig.press(Text::RestartAsAdministrator);
    told.recv_timeout(PATIENCE).expect("nobody was asked");
    rig
}

impl Rig {
    /// Frames until this is so of one of them.
    fn until(&mut self, what: &str, is_so: impl Fn(&Self, &[ViewportCommand]) -> bool) {
        let end = std::time::Instant::now() + PATIENCE;
        loop {
            let commands = self.frame();
            if is_so(self, &commands) {
                return;
            }
            assert!(std::time::Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The names of the variables that the app has of its own.
fn own_variables() -> Vec<std::ffi::OsString> {
    let names = std::env::vars_os().map(|(name, _)| name);
    let is_own = |name: &std::ffi::OsString| {
        let name = name.to_string_lossy().to_ascii_uppercase();
        name.starts_with("REACHSHELL_")
    };
    names.filter(is_own).collect()
}

/// Not the relay, whose token would show, and nothing else either: what an app
/// without the rights hands on, a program without them has chosen.
#[tokio::test(start_paused = true)]
async fn nothing_is_handed_to_the_new_instance() {
    let before = own_variables();
    let (tell, told) = channel();
    let mut rig = restarted(move |launch| {
        tell.send((launch.clone(), own_variables())).unwrap();
        Elevation::Refused
    });
    let (launch, meanwhile) = told.recv_timeout(PATIENCE).unwrap();
    let expected = Launch {
        verb: "runas",
        file: std::env::current_exe().unwrap(),
        parameters: None,
        directory: None,
        hidden: false,
    };
    assert_eq!(launch, expected);
    assert_eq!(meanwhile, before);
    rig.until("no host can be started", |rig, _| {
        let offers = rig.driver.frame(0..0).offers;
        let get_help = reach_app::Control::GetHelp;
        offers
            .iter()
            .any(|one| one.control == get_help && one.enabled)
    });
    assert_eq!(own_variables(), before);
    assert!(matches!(rig.screen(), Screen::Start(start) if start.problems.is_empty()));
}

#[tokio::test(start_paused = true)]
async fn the_window_closes_for_the_app_that_was_started() {
    let mut rig = restarted(|_| Elevation::Started);
    rig.until("it stays open", |_, commands| closes(commands));
}

#[tokio::test(start_paused = true)]
async fn a_restart_that_failed_is_said_with_the_words_of_the_system() {
    let mut rig = restarted(|_| Elevation::Failed(scripted::DENIED.to_owned()));
    rig.until("nothing is said", |rig, _| rig.has(Text::RestartFailed));
    let Screen::Start(start) = rig.screen() else {
        panic!("not Start");
    };
    assert_eq!(start.problems[0].rows[0].as_str(), scripted::DENIED);
}

/// The thread that draws does not wait for the person at the prompt.
#[tokio::test(start_paused = true)]
async fn the_window_draws_while_the_prompt_is_there() {
    let (answers, waits) = channel::<()>();
    let waits = std::sync::Mutex::new(waits);
    let (ends, end) = oneshot::channel();
    let restart = Restart::new(None, Instance::CannotLock, move |_| {
        let _ = waits.lock().unwrap().recv_timeout(PATIENCE * 4);
        Elevation::Refused
    });
    let store = Store::new(None, None);
    let app = scripted::can_restart(EN);
    let window = over_restart(app, NeverStarted(end), Duration::ZERO, store, restart);
    let mut rig = Rig::of(window, ends);
    let begin = std::time::Instant::now();
    rig.press(Text::RestartAsAdministrator);
    rig.frame();
    assert!(begin.elapsed() < PATIENCE * 2, "it waited for the prompt");
    drop(answers);
}

/// One frame of the window is all it takes, and it does not wait for the disk.
#[tokio::test]
async fn the_language_a_person_chose_is_kept_for_the_next_start() {
    let place = tempfile::tempdir().unwrap();
    let store = || Store::new(Some(place.path().to_owned()), None);
    let (_ends, end) = oneshot::channel();
    let app = scripted::started(EN, false);
    let mut window = over_store(app, NeverStarted(end), Duration::ZERO, store());
    window.driver.act(Action::SetLanguage(Language::De));
    let _ = egui::Context::default().run_logic(&egui::RawInput::default(), |ctx| {
        eframe::App::logic(&mut window, ctx, &mut eframe::Frame::_new_kittest());
    });
    let is_kept = async {
        while store().language() != Some(Language::De) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let kept = tokio::time::timeout(Duration::from_secs(60), is_kept).await;
    assert!(kept.is_ok(), "it is on no disk");
}

/// With "Connect", and for the next start of the app.
#[tokio::test]
async fn the_name_of_the_helper_is_kept_for_the_next_start() {
    let place = tempfile::tempdir().unwrap();
    let store = || Store::new(Some(place.path().to_owned()), None);
    let (ends, end) = oneshot::channel();
    let app = scripted::preparing(EN);
    let window = over_store(app, NeverStarted(end), Duration::ZERO, store());
    let settings = window.settings.clone();
    let mut rig = Rig::of(window, ends);
    rig.driver.act(Action::OwnNameIs("Dana".to_owned()));
    rig.frame();
    assert!(settings.finish(PATIENCE));
    assert_eq!(store().helper_name(), None, "before it was used");
    let invite = scripted::an_invite().encode();
    rig.driver.act(Action::Connect { invite });
    rig.frame();
    assert!(settings.finish(PATIENCE));
    assert_eq!(store().helper_name().as_deref(), Some("Dana"));
}

/// The window over this store, and frames until the disk has answered.
struct FirstStart {
    rig: Rig,
    place: tempfile::TempDir,
}

impl FirstStart {
    /// `spoils` makes the directory of the settings one that takes none.
    fn new(spoils: bool) -> Self {
        let place = tempfile::tempdir().unwrap();
        if spoils {
            std::fs::write(place.path().join("config"), "no directory").unwrap();
        }
        let store = Self::store(&place);
        let (ends, end) = oneshot::channel();
        let app = scripted::setting_up(EN);
        let window = over_store(app, NeverStarted(end), Duration::ZERO, store);
        let rig = Rig::of(window, ends);
        Self { rig, place }
    }

    fn store(place: &tempfile::TempDir) -> Store {
        Store::new(Some(place.path().join("config")), None)
    }

    fn pastes(&mut self, text: &str) {
        let paste = egui::Event::Paste(text.to_owned());
        self.rig.harness.input_mut().events.push(paste);
        self.rig.frame();
        self.rig.press(Text::Continue);
    }

    /// Frames until this is so.
    async fn until(&mut self, what: &str, is_so: impl Fn(&Rig) -> bool) {
        let end = std::time::Instant::now() + PATIENCE;
        while !is_so(&self.rig) {
            assert!(std::time::Instant::now() < end, "{what}");
            tokio::time::sleep(Duration::from_millis(5)).await;
            self.rig.frame();
        }
        self.rig.frame();
    }
}

/// The way of a person who has never used the app.
#[tokio::test]
async fn a_pasted_setup_text_is_stored_and_start_names_its_relay() {
    let setup = scripted::setup_for("relay.example.org:8443", true);
    let mut first = FirstStart::new(false);
    first.pastes(&setup.encode());
    let is_start = |rig: &Rig| matches!(rig.screen(), Screen::Start(_));
    first.until("it is not taken", is_start).await;
    let Screen::Start(start) = first.rig.screen() else {
        panic!("not Start");
    };
    let reach_app::RelayAtStart::Ready(relay) = &start.relay else {
        panic!("no relay");
    };
    assert_eq!(relay.host_and_port.as_str(), "relay.example.org:8443");
    let names_it = |node: &egui_kittest::Node<'_>| {
        use egui_kittest::kittest::NodeT as _;
        node.accesskit_node().value().as_deref() == Some("relay.example.org:8443")
    };
    let nodes = first
        .rig
        .harness
        .query_all(egui_kittest::kittest::By::new());
    assert!(nodes.filter(names_it).count() > 0, "Start does not name it");
    let found = FirstStart::store(&first.place).find();
    assert!(found.into_setup() == Some(setup), "another text is stored");
}

/// The token of a setup text on its way to the field, through the driver's channel.
#[tokio::test]
async fn the_token_of_a_setup_text_comes_into_the_field_of_the_helpers_relay() {
    let setup = scripted::setup_for("own.example", true);
    let mut first = FirstStart::new(false);
    // From the Setup that a first start opened.
    for text in [Text::Back, Text::GiveHelp, Text::HaveSetupText] {
        // The card has a heading with the same words.
        let button = egui::accesskit::Role::Button;
        let harness = &mut first.rig.harness;
        harness
            .get_by_role_and_label(button, text.in_language(EN))
            .click();
        // Each screen takes no press for a moment.
        for _ in 0..8 {
            first.rig.frame();
        }
    }
    first.pastes(&setup.encode());
    first.rig.frame();
    let Screen::HelperRelay(relay) = first.rig.screen() else {
        panic!("not the helper's relay");
    };
    assert_eq!(relay.address, setup.relay.as_str());
    let token = setup.access_token.as_ref().unwrap().expose();
    let dots = "\u{2022}".repeat(token.len());
    let holds = |node: &egui_kittest::Node<'_>| {
        use egui_kittest::kittest::NodeT as _;
        node.accesskit_node().value().as_deref() == Some(&*dots)
    };
    let all = egui_kittest::kittest::By::new;
    let nodes = first.rig.harness.query_all(all());
    assert!(nodes.filter(holds).count() > 0, "the field is empty");
    // Nothing was stored.
    assert!(
        FirstStart::store(&first.place)
            .find()
            .into_setup()
            .is_none()
    );
}

#[tokio::test]
async fn a_failed_store_is_reported_back_and_shown() {
    let mut first = FirstStart::new(true);
    first.pastes(&scripted::setup().encode());
    let is_said = |rig: &Rig| rig.has(Text::SetupNotStored);
    first.until("nothing is said", is_said).await;
    let Screen::Setup(setup) = first.rig.screen() else {
        panic!("not Setup");
    };
    // And what the system said of it.
    let reason = setup.problems[0].rows[0].as_str().to_owned();
    assert!(!reason.is_empty());
    // It can be tried again at once.
    assert!(first.rig.has(Text::SetupFieldHint) && first.rig.has(Text::Continue));
}

/// The other half, that every sentence changes with it on every screen, is in
/// `draw/tests/setup.rs`.
#[tokio::test]
async fn the_language_switch_changes_every_sentence_at_once_and_is_stored() {
    let mut first = FirstStart::new(false);
    first.rig.harness.get_by_label("DE").click();
    first.rig.harness.step();
    first.rig.frame();
    let says = |text: Text| {
        let words = text.in_language(Language::De);
        first.rig.harness.query_by_label(words).is_some()
    };
    for text in [
        Text::SetupHeading,
        Text::SetupIntro,
        Text::SetupFieldHint,
        Text::PasteFromClipboard,
        Text::SetupNote,
        Text::Continue,
    ] {
        assert!(says(text), "{text:?}");
    }
    let place = &first.place;
    let is_kept = async {
        while FirstStart::store(place).language() != Some(Language::De) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let kept = tokio::time::timeout(PATIENCE, is_kept).await;
    assert!(kept.is_ok(), "it is on no disk");
}

#[tokio::test(start_paused = true)]
async fn the_title_follows_the_screen_and_is_not_said_again() {
    let titles = |commands: Vec<ViewportCommand>| -> Vec<String> {
        let title = |command| match command {
            ViewportCommand::Title(title) => Some(title),
            _ => None,
        };
        commands.into_iter().filter_map(title).collect()
    };
    let (mut window, _ends) = parts(scripted::live(EN, "anna"));
    let driver = window.driver.clone();
    let ctx = egui::Context::default();
    let mut frame = || {
        let output = ctx.run_logic(&egui::RawInput::default(), |ctx| {
            eframe::App::logic(&mut window, ctx, &mut eframe::Frame::_new_kittest());
        });
        let commands = output.viewport_commands.get(&ViewportId::ROOT);
        titles(commands.cloned().unwrap_or_default())
    };
    assert_eq!(frame(), [Text::TitleSession.in_language(EN)]);
    assert!(frame().is_empty());
    driver.act(Action::SetLanguage(Language::De));
    assert_eq!(frame(), [Text::TitleSession.in_language(Language::De)]);
    driver.act(Action::Disconnect);
    assert_eq!(frame(), [Text::Title.in_language(Language::De)]);
    assert!(frame().is_empty());
}

#[tokio::test]
async fn invariant_5_the_first_frame_shows_the_window_and_later_ones_leave_it_alone() {
    let ctx = egui::Context::default();
    let (mut window, _ends) = parts(scripted::started(EN, false));
    // `logic` alone, as in a window that the system does not draw.
    let mut frame = || {
        let output = ctx.run_logic(&egui::RawInput::default(), |ctx| {
            eframe::App::logic(&mut window, ctx, &mut eframe::Frame::_new_kittest());
        });
        output
            .viewport_commands
            .get(&egui::ViewportId::ROOT)
            .cloned()
            .unwrap_or_default()
    };
    let first = frame();
    let second = frame();
    for command in first_frame_commands() {
        assert!(first.contains(&command), "{first:?}");
        assert!(!second.contains(&command), "{second:?}");
    }
}

/// Every pass over the window is one frame that is drawn, reported once. The
/// toolkit takes its number of passes before the first frame could say so.
#[tokio::test]
async fn a_frame_is_never_drawn_twice() {
    let (mut window, _ends) = parts(scripted::started(EN, false));
    let ctx = egui::Context::default();
    for frame in 0..3 {
        let mut passes = 0;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            eframe::App::logic(&mut window, ui.ctx(), &mut eframe::Frame::_new_kittest());
            passes += 1;
            ui.ctx().request_discard("the test");
        });
        output.textures_delta.clear();
        assert!(passes == 1 || frame == 0, "{passes}");
    }
}

/// It would push "Disconnect" out of a small window. The scaling of the system
/// is another thing and stays.
#[tokio::test]
async fn no_key_makes_what_is_drawn_larger_or_smaller() {
    use egui::{Event, Key, Modifiers};
    for modifiers in [
        Modifiers::CTRL,
        Modifiers::COMMAND,
        Modifiers::MAC_CMD | Modifiers::COMMAND,
        Modifiers::CTRL | Modifiers::COMMAND,
    ] {
        for key in [Key::Plus, Key::Equals, Key::Minus] {
            let ctx = egui::Context::default();
            let (mut window, _ends) = parts(scripted::started(EN, false));
            // In the first frame as in every other.
            for _ in 0..3 {
                let press = Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                };
                let input = egui::RawInput {
                    events: vec![press],
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    let mut frame = eframe::Frame::_new_kittest();
                    eframe::App::logic(&mut window, ui.ctx(), &mut frame);
                });
                output.textures_delta.clear();
            }
            let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
            output.textures_delta.clear();
            assert_eq!(ctx.zoom_factor(), 1.0, "{modifiers:?} {key:?}");
        }
    }
}
