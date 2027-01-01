//! The one window: how it is built, and all it is ever told.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use egui::{Vec2, ViewportCommand};
use reach_app::{Action, Effect, Language, Presence, Report, Screen, Text};

use crate::platform;

/// What the title bar and the task bar say.
pub(crate) const TITLE: &str = "reachshell";

/// The smallest the window can be made, so that what matters stays in view.
pub(crate) const MIN_WINDOW: [f32; 2] = [640.0, 480.0];

/// The size it opens at, where the screen has room for it. It is the one the toolkit
/// would take by itself.
const WINDOW: [f32; 2] = [800.0, 600.0];

/// How the window is built, and the only place where that is said. Nothing here
/// hides it, minimises it or keeps it out of the task bar (invariant 5).
pub(crate) fn viewport() -> egui::ViewportBuilder {
    let viewport = egui::ViewportBuilder::default()
        .with_title(TITLE)
        // Named, since the toolkit limits no other to the screen, and would put the title
        // bar above the edge of a low one.
        .with_inner_size(WINDOW)
        .with_min_inner_size(MIN_WINDOW);
    let icon = include_bytes!("../../../assets/reachshell.png");
    match eframe::icon_data::from_png_bytes(icon) {
        Ok(icon) => viewport.with_icon(icon),
        // A window with another icon is better than none.
        Err(_) => viewport,
    }
}

/// What the window asks for in its first frame, whatever a shortcut or launcher
/// said about how to show it.
pub(crate) fn first_frame_commands() -> [ViewportCommand; 3] {
    [
        ViewportCommand::Visible(true),
        ViewportCommand::Minimized(false),
        ViewportCommand::Focus,
    ]
}

/// What the title bar and the lower border add to the height of a window, and how high
/// the task bar is, in points: Windows 11 at 100 % (VM, 2027-01-01).
const FRAME: f32 = 39.0;
const TASK_BAR: f32 = 48.0;

/// Whether a window of the usual size, which the toolkit puts in the middle of the whole
/// screen, would have its bottom row, with its buttons, behind the task bar. For where the
/// system does not say how much of the screen is free: this takes the task bar to be at
/// the bottom and of its usual height.
fn is_too_low(screen: Vec2) -> bool {
    let [_, height] = WINDOW;
    let bottom = (screen.y - height) / 2.0 + height + FRAME;
    bottom > screen.y - TASK_BAR
}

/// Whether the window has opened where a part of it is not to be seen, for
/// [`commands_for`] in the first frame: by the work area, and else by the size of the
/// screen. On Windows only: the other systems place a window themselves.
pub(crate) fn opens_too_low(ctx: &egui::Context, frame: &eframe::Frame) -> bool {
    let screen = ctx.input(|input| input.viewport().monitor_size);
    let screen = screen.filter(|_| cfg!(windows));
    hides_a_part(platform::is_all_in_sight(frame), screen)
}

/// By what the system says of the work area, and else by the size of the screen.
fn hides_a_part(is_all_in_sight: Option<bool>, screen: Option<Vec2>) -> bool {
    is_all_in_sight.map_or_else(|| screen.is_some_and(is_too_low), |is_all| !is_all)
}

/// What the window is told, and the only source of it. It comes to the front if
/// the model says so and at no other time, and nothing here hides or minimises it
/// (invariant 5). If it opens `too_low` its first frame maximises it. `title` is given if
/// it is another than before; it is a sentence of the program's, so no label can be in
/// it.
pub(crate) fn commands_for(
    effects: &[Effect],
    first_frame: bool,
    too_low: bool,
    title: Option<(Text, Language)>,
) -> Vec<ViewportCommand> {
    let mut commands = Vec::new();
    if first_frame {
        commands.extend(first_frame_commands());
        if too_low {
            commands.push(ViewportCommand::Maximized(true));
        }
    }
    for effect in effects {
        match effect {
            Effect::RaiseWindow => {
                commands.extend(first_frame_commands());
                // Not every desktop lets a window come to the front by itself.
                // This one lights its entry in the task bar.
                commands.push(ViewportCommand::RequestUserAttention(
                    egui::UserAttentionType::Informational,
                ));
            }
            Effect::Exit => commands.push(ViewportCommand::Close),
            // Not the window's.
            Effect::StartHost
            | Effect::Decide(_)
            | Effect::Disconnect
            | Effect::CopyInvite(_)
            | Effect::CopyPath(_)
            | Effect::ShowFolder(_)
            | Effect::StoreLanguage(_)
            | Effect::StoreSetup(_)
            | Effect::ForgetSetup
            | Effect::RestartElevated
            | Effect::LookAtCommandLine
            | Effect::SetUpCommandLine { .. }
            | Effect::RemoveCommandLine { .. }
            | Effect::CopyText(_) => {}
        }
    }
    if let Some((title, language)) = title {
        let title = title.in_language(language).to_owned();
        commands.push(ViewportCommand::Title(title));
    }
    commands
}

type Show = dyn Fn(&Path) -> io::Result<()> + Send + Sync;

/// What shows a folder in the file manager. The app is given that of the system, in
/// `open`, and a test one of its own.
pub(crate) struct FileManager(Arc<Show>);

impl FileManager {
    pub(crate) fn new(show: impl Fn(&Path) -> io::Result<()> + Send + Sync + 'static) -> Self {
        Self(Arc::new(show))
    }

    /// Shows the folder on a thread of its own: the other program can take its time,
    /// and "Disconnect" cannot. That thread gives the answer to `report`. Without a
    /// thread the answer is returned.
    #[must_use]
    pub(crate) fn show(
        &self,
        folder: PathBuf,
        report: impl FnOnce(Report) + Send + 'static,
    ) -> Option<Report> {
        let answer =
            |shown: io::Result<()>| Report::FolderShown(shown.map_err(|error| error.to_string()));
        let show = Arc::clone(&self.0);
        let shows = move || report(answer(there_and_shown(&folder, &*show)));
        let thread = std::thread::Builder::new().spawn(shows);
        thread.err().map(|error| answer(Err(error)))
    }
}

#[cfg(test)]
impl FileManager {
    /// For a test in which nobody asks for it.
    pub(crate) fn of_nobody() -> Self {
        Self::new(|_| panic!("nobody asked for it"))
    }
}

/// The folder of the audit logs comes with the first host, and the settings offer to
/// show it before that.
fn there_and_shown(folder: &Path, show: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    platform::create_private_dir(folder)?;
    show(folder)
}

/// How long the window of a live session goes without a frame at the most.
const NEXT_FRAME: Duration = Duration::from_secs(1);

/// Asks for the next frame of a live session, also if nothing changes: a frame
/// that does not come is how the driver learns that nobody can see the session.
/// For every `logic` and every `ui`.
pub(crate) fn ask_for_the_next_frame(ctx: &egui::Context, screen: &Screen) {
    if matches!(screen, Screen::Live(_)) {
        ctx.request_repaint_after(NEXT_FRAME);
    }
}

/// Learns from the toolkit whether the system asks the window to draw. The
/// toolkit runs `logic` without `ui` for a window that is minimised or covered,
/// but also once for a frame that is late, so one alone says nothing.
#[derive(Default)]
pub(crate) struct Signal {
    /// How many times `logic` ran since the last `ui`.
    undrawn: u8,
    away: bool,
}

impl Signal {
    /// For every `logic`, before anything else. An action only if the presence
    /// changes.
    pub(crate) fn logic(&mut self) -> Option<Action> {
        // This one may still be followed by its `ui`; those before were not.
        let away = self.undrawn >= 2;
        self.undrawn = self.undrawn.saturating_add(1);
        let changes = away && !self.away;
        self.away |= away;
        changes.then_some(Action::Window(Presence::Away))
    }

    /// For every `ui`, before it draws.
    pub(crate) fn ui(&mut self) -> Option<Action> {
        self.undrawn = 0;
        std::mem::take(&mut self.away).then_some(Action::Window(Presence::Asked))
    }

    /// What to say with a frame that was drawn.
    pub(crate) fn presence(&self) -> Presence {
        if self.away {
            Presence::Away
        } else {
            Presence::Asked
        }
    }
}

/// The turns of the toolkit's event loop, as far as the app sees them. Windows can keep
/// that loop from turning, with a menu of the window's for one, and the window is then
/// drawn from outside it (`platform`).
#[derive(Default)]
pub(crate) struct Turns(Mutex<Option<Turn>>);

#[cfg_attr(
    not(any(windows, test)),
    expect(dead_code, reason = "only Windows keeps the toolkit from drawing")
)]
struct Turn {
    at: Instant,
    /// Whether the app has a host, whose window owes frames.
    has_host: bool,
}

/// Longer than a live session goes without a turn: [`NEXT_FRAME`], and what the toolkit
/// lets a late frame have. The other screens with a host ask for no frame by themselves,
/// so on Windows they are drawn about this often although nothing is stuck.
#[cfg(any(windows, test))]
const STUCK: Duration = Duration::from_millis(1500);

impl Turns {
    /// For every `logic`, with the screen that it is on.
    pub(crate) fn turned(&self, screen: &Screen, at: Instant) {
        let has_host = match screen {
            Screen::Starting
            | Screen::Invite(_)
            | Screen::Approval(_)
            | Screen::Live(_)
            | Screen::Closing => true,
            Screen::Setup(_)
            | Screen::Settings(_)
            | Screen::Start(_)
            | Screen::Ended(_)
            | Screen::AlreadyOpen => false,
        };
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Turn { at, has_host });
    }

    /// Whether a window that has to show a host was not run through for too long.
    #[cfg(any(windows, test))]
    pub(crate) fn are_stuck(&self, now: Instant) -> bool {
        let last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        last.as_ref()
            .is_some_and(|turn| turn.has_host && now.saturating_duration_since(turn.at) >= STUCK)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::scripted::{ask, every_screen};
    use crate::draw::testing::LANGUAGES;

    #[test]
    fn invariant_5_the_window_is_built_visible_and_shows_itself() {
        let v = viewport();
        assert_ne!(v.visible, Some(false));
        assert_ne!(v.taskbar, Some(false));
        assert_eq!(v.min_inner_size, Some(MIN_WINDOW.into()));
        // No size that nobody could see.
        let size = v.inner_size.unwrap();
        assert!(size.x >= MIN_WINDOW[0] && size.y >= MIN_WINDOW[1]);
        // Title, sizes and icon are all that is asked for. Every field is named and
        // none left to `..`: the builder of egui 0.38 cannot say "minimised", and
        // with a version that can, or that adds another way to hide, this does not
        // compile until somebody has looked at the new field.
        let egui::ViewportBuilder {
            title: Some(_),
            min_inner_size: Some(_),
            icon: Some(_),
            app_id: None,
            position: None,
            // Was `None`. It is named so that the title bar, with what closes the window,
            // stays on a low screen; which size it is, is said above.
            inner_size: Some(_),
            max_inner_size: None,
            clamp_size_to_monitor_size: None,
            fullscreen: None,
            maximized: None,
            resizable: None,
            transparent: None,
            decorations: None,
            active: None,
            visible: None,
            fullsize_content_view: None,
            movable_by_window_background: None,
            title_shown: None,
            titlebar_buttons_shown: None,
            titlebar_shown: None,
            has_shadow: None,
            drag_and_drop: None,
            taskbar: None,
            close_button: None,
            minimize_button: None,
            maximize_button: None,
            window_level: None,
            mouse_passthrough: None,
            window_type: None,
            override_redirect: None,
            monitor: None,
        } = v
        else {
            panic!("the window is asked for something else: {v:?}");
        };
        assert!(matches!(
            first_frame_commands(),
            [
                ViewportCommand::Visible(true),
                ViewportCommand::Minimized(false),
                ViewportCommand::Focus
            ]
        ));

        // Afterwards the window comes to the front when the model says so, and
        // nothing else touches it. Here through every screen.
        let raises = [
            ViewportCommand::Visible(true),
            ViewportCommand::Minimized(false),
            ViewportCommand::Focus,
            ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational),
        ];
        let now = Instant::now();
        let (mut raised, mut first_frame) = (0, true);
        for language in LANGUAGES {
            for (name, mut app) in every_screen(language) {
                let mut run: Vec<Vec<Effect>> = vec![Vec::new()];
                run.push(app.action(Action::SetLanguage(other(language)), now));
                for action in [Action::ShowLogFolder, Action::GetHelp, Action::NewInvite] {
                    run.push(app.action(action, now));
                }
                run.push(ask(&mut app, "anna", false, now));
                for action in [Action::Disconnect, Action::Cancel, Action::CloseWindow] {
                    run.push(app.action(action, now));
                }
                for effects in run {
                    let title = Some((reach_app::title(app.screen()), language));
                    let mut commands = commands_for(&effects, first_frame, false, title);
                    commands.retain(|command| !matches!(command, ViewportCommand::Title(_)));
                    if first_frame {
                        let first: Vec<_> = commands.drain(..3).collect();
                        assert_eq!(first, first_frame_commands());
                        first_frame = false;
                    }
                    if effects.iter().any(|e| matches!(e, Effect::RaiseWindow)) {
                        raised += 1;
                        let raise: Vec<_> = commands.drain(..raises.len()).collect();
                        assert_eq!(raise, raises, "{name}");
                    }
                    let exits = effects.iter().any(|e| matches!(e, Effect::Exit));
                    let left = if exits {
                        &[ViewportCommand::Close][..]
                    } else {
                        &[]
                    };
                    assert_eq!(commands, left, "{name}");
                }
            }
        }
        assert!(raised > 0, "nothing was raised");
    }

    fn other(language: Language) -> Language {
        match language {
            Language::En => Language::De,
            Language::De => Language::En,
        }
    }

    #[test]
    fn the_session_is_in_the_title_and_the_label_is_not() {
        for language in LANGUAGES {
            for (name, app) in every_screen(language) {
                let title = reach_app::title(app.screen());
                let commands = commands_for(&[], false, false, Some((title, language)));
                let [ViewportCommand::Title(said)] = &commands[..] else {
                    panic!("{name}: {commands:?}");
                };
                assert_eq!(said, title.in_language(language));
                assert!(!said.contains("anna"), "{name}: {said}");
                let live = matches!(app.screen(), Screen::Live(_));
                assert_eq!(title == Text::TitleSession, live, "{name}");
            }
        }
        assert!(commands_for(&[], false, false, None).is_empty());
    }

    /// The thread that draws must not wait for another program, and an answer
    /// comes in any case.
    #[test]
    fn a_folder_that_cannot_be_shown_is_told_from_another_thread() {
        let (tell, told) = std::sync::mpsc::channel();
        let place = tempfile::tempdir().unwrap();
        let fails = FileManager::new(|_| Err(io::ErrorKind::NotFound.into()));
        let at_once = fails.show(place.path().to_owned(), move |report| {
            tell.send((report, std::thread::current().id())).unwrap();
        });
        assert!(at_once.is_none());
        let (report, thread) = told.recv_timeout(Duration::from_secs(60)).unwrap();
        assert!(matches!(report, Report::FolderShown(Err(_))));
        assert_ne!(thread, std::thread::current().id());
    }

    /// Where no host was started yet, nothing has made the folder of the audit logs.
    #[test]
    fn the_log_folder_can_be_shown_before_the_first_session() {
        let state = tempfile::tempdir().unwrap();
        let folder = state.path().join("reachshell").join("audit");
        let mut shown = false;
        let told = there_and_shown(&folder, |folder| {
            shown = folder.is_dir();
            Ok(())
        });
        assert!(shown, "{told:?}");
        #[cfg(unix)]
        for made in [&folder, &state.path().join("reachshell")] {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(made).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{}", made.display());
        }
    }

    #[test]
    fn invariant_5_the_toolkit_gets_the_window_as_it_is_built_here() {
        let options = crate::platform::native_options(viewport());
        assert_eq!(options.viewport, viewport());
        // Either of these could change the window afterwards.
        assert!(options.window_builder.is_none());
        assert!(options.event_loop_builder.is_none());
    }

    /// Windows puts a new window where it likes, on a small screen also so low that the
    /// bottom row, which has the buttons, is behind the task bar (seen on a desktop of
    /// 1280 x 800, VM, 2027-01-01). The other systems place it themselves.
    #[test]
    fn the_window_opens_in_the_middle_where_the_system_would_put_it_anywhere() {
        let options = crate::platform::native_options(viewport());
        assert_eq!(options.centered, cfg!(windows));
    }

    /// The toolkit makes a window no larger than the screen only if its size is named.
    /// Without that the middle of a screen lower than the window, such as 1280 x 800 at
    /// 150 %, has the title bar above its upper edge: eframe 0.38.1,
    /// `native/epi_integration.rs`, which cannot be asked without a window.
    #[test]
    fn the_window_names_its_size_so_that_a_low_screen_can_limit_it() {
        let asked = crate::platform::native_options(viewport()).viewport;
        assert_eq!(asked.inner_size, Some(egui::vec2(800.0, 600.0)));
        assert_ne!(asked.clamp_size_to_monitor_size, Some(false));
    }

    /// The first three are 1280 x 800 as Windows shows it at 100, 125 and 150 %, where
    /// a window of the usual size was measured (VM, 2027-01-01): at 100 % its bottom row
    /// was free, at the others it was hidden.
    #[test]
    fn the_window_is_maximised_on_a_screen_that_would_hide_its_bottom_row() {
        for (width, height, is_low) in [
            (1280.0, 800.0, false),
            (1024.0, 640.0, true),
            (853.3, 533.3, true),
            (1366.0, 768.0, true),
            (1920.0, 1080.0, false),
            (2560.0, 1440.0, false),
        ] {
            let too_low = is_too_low(Vec2::new(width, height));
            let maximises = |first_frame| {
                let commands = commands_for(&[], first_frame, too_low, None);
                let maximises = commands.contains(&ViewportCommand::Maximized(true));
                // Whatever else it is told, and in the end: it has to be seen first.
                let shows = if first_frame { 3 } else { 0 };
                assert_eq!(commands.len(), shows + usize::from(maximises));
                assert!(!maximises || commands.ends_with(&[ViewportCommand::Maximized(true)]));
                maximises
            };
            assert_eq!(maximises(true), is_low, "{width} x {height}");
            // Later its size is the person's business.
            assert!(!maximises(false), "{width} x {height}");
        }
    }

    /// On a high screen with a high task bar, and on a low one with none.
    #[test]
    fn the_work_area_counts_and_the_size_of_the_screen_only_without_it() {
        let (low, high) = (
            Some(Vec2::new(1024.0, 640.0)),
            Some(Vec2::new(1280.0, 800.0)),
        );
        for (is_all_in_sight, screen, hides) in [
            (Some(true), low, false),
            (Some(false), high, true),
            (None, low, true),
            (None, high, false),
            (None, None, false),
        ] {
            let is_so = hides_a_part(is_all_in_sight, screen);
            assert_eq!(is_so, hides, "{is_all_in_sight:?}, {screen:?}");
        }
    }

    /// Also in a window that the system does not draw, where only `logic` runs.
    #[test]
    fn a_live_session_asks_for_a_repaint_within_a_second() {
        for (name, app) in LANGUAGES.into_iter().flat_map(every_screen) {
            let ctx = egui::Context::default();
            let asked = std::sync::Arc::new(std::sync::Mutex::new(None));
            let asks = std::sync::Arc::clone(&asked);
            ctx.set_request_repaint_callback(move |info| {
                *asks.lock().unwrap() = Some(info.delay);
            });
            // A new context asks for frames of its own at first.
            for _ in 0..3 {
                let _ = ctx.run_logic(&egui::RawInput::default(), |_| {});
            }
            asked.lock().unwrap().take();
            let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| {
                ask_for_the_next_frame(ctx, app.screen());
            });
            let delay = *asked.lock().unwrap();
            let live = matches!(app.screen(), Screen::Live(_));
            let soon = delay.is_some_and(|delay| delay <= Duration::from_secs(1));
            assert_eq!(soon, live, "{name}: {delay:?}");
        }
    }

    #[test]
    fn presence_follows_the_signal_and_a_slow_frame_is_not_away() {
        let mut signal = Signal::default();
        for _ in 0..3 {
            // Drawn as asked, then a frame that came late.
            for logic_alone in [0, 1] {
                for _ in 0..=logic_alone {
                    assert!(signal.logic().is_none());
                }
                assert!(signal.ui().is_none());
                assert_eq!(signal.presence(), Presence::Asked);
            }
            // Covered: said once, however long it lasts.
            assert!(signal.logic().is_none());
            assert!(signal.logic().is_none());
            let away = signal.logic();
            assert!(matches!(away, Some(Action::Window(Presence::Away))));
            for _ in 0..300 {
                assert!(signal.logic().is_none());
                assert_eq!(signal.presence(), Presence::Away);
            }
            let back = signal.ui();
            assert!(matches!(back, Some(Action::Window(Presence::Asked))));
            assert_eq!(signal.presence(), Presence::Asked);
        }
    }

    /// Without a host the event loop rests until something happens, and nothing is owed.
    #[test]
    fn only_a_window_with_a_host_is_ever_stuck() {
        let now = Instant::now();
        assert!(!Turns::default().are_stuck(now + STUCK * 10));
        for (name, app) in every_screen(Language::En) {
            let turns = Turns::default();
            turns.turned(app.screen(), now);
            let has_host = matches!(
                app.screen(),
                Screen::Starting
                    | Screen::Invite(_)
                    | Screen::Approval(_)
                    | Screen::Live(_)
                    | Screen::Closing
            );
            // A live session asks for a frame this often, so it is not stuck by then.
            assert!(!turns.are_stuck(now + NEXT_FRAME), "{name}");
            assert_eq!(turns.are_stuck(now + STUCK), has_host, "{name}");
            turns.turned(app.screen(), now + STUCK);
            assert!(!turns.are_stuck(now + STUCK + NEXT_FRAME), "{name}");
        }
        // Long before the watch would end the session.
        assert!(STUCK * 4 < reach_app::VIEW_DEADLINE);
    }

    #[test]
    fn the_window_has_the_icon_of_the_project() {
        let icon = viewport().icon.unwrap();
        assert_eq!((icon.width, icon.height), (256, 256));
    }
}
