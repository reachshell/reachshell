//! What the tests of the drawing share: a window without a window, and a look at
//! what was drawn in it. The app is brought to its screens by the events of a host
//! in `tests/support/scripted.rs`, since nothing here names one.

use std::ops::Range;
use std::time::{Duration, Instant};

use egui::accesskit::Role;
use egui::{Color32, CursorIcon, Event, Key, Modifiers, Pos2, Rect, Shape, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::AccessKitNode;
use reach_app::{
    Action, App, CommandLine, Control, Effect, FRAME_ROWS, Frame, KEYS_AFTER, Language, Offer,
    Screen, Text, View, title,
};

use super::scripted;

pub(crate) const LANGUAGES: [Language; 2] = [Language::En, Language::De];

/// What the driver hands the window, made here of the model alone, with the first
/// rows of the live view.
pub(crate) fn frame_of(app: &App) -> Frame {
    frame_with(app, 0..FRAME_ROWS)
}

/// The same with these rows, or those of them that there are.
pub(crate) fn frame_with(app: &App, rows: Range<usize>) -> Frame {
    let view = app.view();
    let total_rows = view.map_or(0, View::rows);
    let first_row = rows.start.min(total_rows);
    let end = rows.end.min(first_row + FRAME_ROWS);
    Frame {
        screen: app.screen().clone(),
        offers: app.offers(),
        language: app.language(),
        title: title(app.screen()),
        revision: app.revision(),
        rows: view.map_or_else(Vec::new, |view| view.copy_rows(first_row..end)),
        first_row,
        total_rows,
        follows_end: view.is_none_or(View::follows_end),
        top: view.and_then(View::top),
        newest_output: view.map_or_else(Vec::new, View::newest_output),
    }
}

/// The words of a control on this screen. A list of its own, so that it does not
/// agree with the drawing by itself. The language switch is two buttons.
pub(crate) fn names(offer: Offer, frame: &Frame) -> Vec<&'static str> {
    let text = match offer.control {
        Control::GetHelp => Text::GetHelp,
        Control::NewInvite => Text::NewInvite,
        Control::Cancel => Text::Cancel,
        Control::CopyInvite => match &frame.screen {
            Screen::Invite(invite) if invite.copied => Text::Copied,
            _ => Text::CopyInvite,
        },
        Control::CodeBoxes => Text::AskForCode,
        Control::Allow => Text::AllowConnection,
        Control::Deny => Text::Deny,
        Control::Disconnect => match &frame.screen {
            Screen::Live(live) if live.disconnecting => Text::Disconnecting,
            Screen::Code(_) => Text::Cancel,
            _ => Text::Disconnect,
        },
        Control::NewActivity => Text::NewActivity,
        Control::Close => Text::Close,
        Control::CopyPath => match &frame.screen {
            Screen::Live(live) if live.folder_copied => Text::Copied,
            Screen::Ended(ended) if ended.folder_copied => Text::Copied,
            Screen::Settings(settings) if settings.folder_copied => Text::Copied,
            _ => Text::CopyPath,
        },
        Control::ShowLogFolder => Text::ShowLogFolder,
        Control::LanguageSwitch => return vec!["EN", "DE"],
        Control::SetupField => Text::SetupFieldHint,
        Control::PasteFromClipboard => Text::PasteFromClipboard,
        Control::Continue => Text::Continue,
        Control::RestartElevated => Text::RestartAsAdministrator,
        Control::Settings => Text::Settings,
        Control::Back => Text::Back,
        Control::ReplaceSetup => Text::ReplaceSetup,
        Control::ForgetSetup => Text::Forget,
        Control::SetUpCommandLine => Text::SetUpCommandLine,
        Control::ConfirmSetUp => Text::SetUp,
        Control::RemoveCommandLine => Text::RemoveCommandLine,
        Control::ConfirmRemove => Text::Remove,
        Control::CopyLine => match &frame.screen {
            Screen::Settings(settings)
                if matches!(
                    settings.command_line,
                    CommandLine::Done { copied: true, .. }
                ) =>
            {
                Text::Copied
            }
            _ => Text::CopyLine,
        },
        Control::GiveHelp => Text::GiveHelp,
        Control::ShowSession(_) => Text::ShowSession,
        // Like every one.
        Control::EndSession(_) => Text::Disconnect,
        Control::BackToStart => Text::BackToStart,
        Control::RelayAddress => Text::RelayAddress,
        Control::TokenField => Text::AccessToken,
        Control::PasteToken => Text::PasteFromClipboard,
        Control::UseSetupText => Text::HaveSetupText,
        Control::TryAgain => Text::TryAgain,
        Control::StoreAnyway => Text::StoreAnyway,
        Control::ChangeRelay => Text::ChangeRelay,
        Control::CopySetupText => Text::CopySetupText,
        Control::PersonField => Text::WhoYouHelp,
        Control::InviteField => Text::InviteFieldHint,
        Control::OwnNameField => Text::YourName,
        Control::Connect => Text::Connect,
        Control::HideCode => Text::HideCode,
        Control::ShowCode => Text::ShowCode,
        Control::CopyAgentSentence => Text::CopySentence,
        Control::NewSession => Text::NewSession,
        Control::EndAndClose => Text::EndAndClose,
        Control::LetGoOnAndClose => Text::LetGoOnAndClose,
    };
    vec![text.in_language(frame.language)]
}

/// How [`Window::controls`] calls the rows of the live view, which have the focus
/// for the keys that scroll and no words of their own.
pub(crate) const ROWS: &str = "(the rows)";

/// Something a person can press or come to with the tab key.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Drawn {
    pub(crate) name: String,
    pub(crate) enabled: bool,
    pub(crate) rect: Rect,
    pub(crate) focused: bool,
    /// What it says it holds, for a screen reader.
    pub(crate) value: Option<String>,
}

/// A piece of text that was painted, with the part of the window it may be in.
#[derive(Clone, Debug)]
pub(crate) struct Painted {
    pub(crate) text: String,
    /// Where its first line begins.
    pub(crate) at: Pos2,
    /// What there is to see of it, which is less than the place it has.
    pub(crate) rect: Rect,
    /// The place it has.
    pub(crate) place: Rect,
    pub(crate) clip: Rect,
    pub(crate) color: Color32,
    /// What it is painted on.
    pub(crate) ground: Color32,
    /// In the letters of foreign text.
    pub(crate) monospace: bool,
    /// Where each of its lines begins.
    pub(crate) lines: Vec<f32>,
    /// What is on each of them.
    pub(crate) said: Vec<String>,
}

pub(crate) struct State {
    /// None for a frame that stays as it is.
    pub(crate) app: Option<App>,
    pub(crate) frame: Frame,
    pub(crate) actions: Vec<Action>,
    /// The most rows that were asked for at once for the last frame.
    pub(crate) asked: Range<usize>,
    now: Instant,
}

/// A window of the smallest size without a window: what is drawn in it, and a
/// person at it. What they do goes to the app, if there is one.
pub(crate) struct Window {
    pub(crate) harness: Harness<'static, State>,
}

/// The harness keeps this free around what it draws.
const AROUND: f32 = 8.0;

/// How long a frame takes: as it is by itself, and so short that two clicks are
/// a double click.
const SLOW: f32 = 0.25;
const QUICK: f32 = 0.02;

impl Window {
    pub(crate) fn of_app(app: App) -> Self {
        let frame = frame_of(&app);
        Self::new(Some(app), frame, egui::Theme::Light, 0.0)
    }

    /// With quick frames, and a screen that stays whatever the person does.
    pub(crate) fn quick_and_still(app: &App) -> Self {
        let frame = frame_of(app);
        Self::with_frames_of(QUICK, None, frame, egui::Theme::Light, 0.0)
    }

    /// The same with quick frames.
    pub(crate) fn quick(app: App) -> Self {
        let frame = frame_of(&app);
        Self::with_frames_of(QUICK, Some(app), frame, egui::Theme::Light, 0.0)
    }

    pub(crate) fn of(frame: Frame) -> Self {
        Self::new(None, frame, egui::Theme::Light, 0.0)
    }

    /// So high that nothing has to scroll.
    pub(crate) fn tall(frame: Frame) -> Self {
        Self::new(None, frame, egui::Theme::Light, 600.0)
    }

    pub(crate) fn dark(frame: Frame) -> Self {
        Self::new(None, frame, egui::Theme::Dark, 0.0)
    }

    fn new(app: Option<App>, frame: Frame, theme: egui::Theme, higher: f32) -> Self {
        Self::with_frames_of(SLOW, app, frame, theme, higher)
    }

    /// The screen has been there for more than a second when this returns.
    fn with_frames_of(
        step: f32,
        app: Option<App>,
        frame: Frame,
        theme: egui::Theme,
        higher: f32,
    ) -> Self {
        let state = State {
            app,
            frame,
            actions: Vec::new(),
            asked: 0..0,
            now: Instant::now() + KEYS_AFTER,
        };
        let size =
            egui::Vec2::from(crate::window::MIN_WINDOW) + vec2(AROUND * 2.0, AROUND * 2.0 + higher);
        let mut harness = Harness::builder()
            .with_size(size)
            .with_theme(theme)
            .with_step_dt(step)
            .allow_missing_glyphs()
            .build_ui_state(
                |ui, state: &mut State| {
                    if let Some(app) = &state.app {
                        let mut asked = 0..0;
                        state.frame = super::rows::take(ui.ctx(), |rows| {
                            if rows.len() > asked.len() {
                                asked = rows.clone();
                            }
                            frame_with(app, rows)
                        });
                        state.asked = asked;
                    }
                    let mut done = Vec::new();
                    super::frame(ui, &state.frame, &mut done);
                    if let Some(app) = &mut state.app {
                        for action in &done {
                            for effect in app.action(action.clone(), state.now) {
                                if let Effect::FillToken(token) = effect {
                                    super::fill_token(ui.ctx(), &token);
                                }
                            }
                        }
                        state.frame = frame_of(app);
                    }
                    state.actions.extend(done);
                },
                state,
            );
        harness.run();
        let mut window = Self { harness };
        window.pass(1.1);
        window
    }

    /// Lets this many seconds pass, in frames in which nobody does anything.
    pub(crate) fn pass(&mut self, seconds: f64) {
        self.pass_until(self.time() + seconds);
    }

    pub(crate) fn pass_until(&mut self, time: f64) {
        while self.time() < time {
            self.harness.step();
        }
    }

    pub(crate) fn time(&self) -> f64 {
        self.harness.ctx.input(|input| input.time)
    }

    /// Presses and releases in one frame each, and nothing after it.
    pub(crate) fn tap(&mut self, at: Pos2) {
        for events in [
            vec![Event::PointerMoved(at)],
            vec![button(at, true)],
            vec![button(at, false)],
        ] {
            self.frame_with(events);
        }
    }

    /// Another screen, drawn once.
    pub(crate) fn turn_to(&mut self, app: App) {
        self.happens(|old, _| *old = app);
        self.harness.step();
    }

    /// The shape of the pointer where it is.
    pub(crate) fn pointer_shape(&self) -> CursorIcon {
        self.harness.output().platform_output.cursor_icon
    }

    /// How thick the thickest frame of a filled box is in this part.
    pub(crate) fn thickest_frame(&self, within: Rect) -> f32 {
        let mut widest: f32 = 0.0;
        for shape in &self.harness.output().shapes {
            if let Shape::Rect(shape) = &shape.shape
                && shape.fill != Color32::TRANSPARENT
                && within.contains_rect(shape.rect)
            {
                widest = widest.max(shape.stroke.width);
            }
        }
        widest
    }

    /// The filled boxes that are so, with their colour.
    pub(crate) fn filled(&self, so: impl Fn(Rect) -> bool) -> Vec<(Rect, Color32)> {
        let shapes = self.harness.output().shapes.iter();
        let filled = shapes.filter_map(|shape| match &shape.shape {
            Shape::Rect(rect) if rect.fill != Color32::TRANSPARENT && so(rect.rect) => {
                Some((rect.rect, rect.fill))
            }
            _ => None,
        });
        filled.collect()
    }

    /// Where the handle of the bar beside the rows is, if there is a bar.
    pub(crate) fn scroll_bar(&self) -> Option<Rect> {
        // The way it goes in is painted first.
        self.bar_and_handle().get(1).map(|(rect, _)| *rect)
    }

    /// The whole of that bar.
    pub(crate) fn scroll_way(&self) -> Rect {
        self.bar_and_handle()[0].0
    }

    fn bar_and_handle(&self) -> Vec<(Rect, Color32)> {
        let narrow = |rect: Rect| rect.left() > 590.0 && (5.0..15.0).contains(&rect.width());
        self.filled(narrow)
    }

    pub(crate) fn window_rect() -> Rect {
        Rect::from_min_size(Pos2::new(AROUND, AROUND), crate::window::MIN_WINDOW.into())
    }

    /// Something happens to the app, and the next frame shows what came of it.
    pub(crate) fn happens(&mut self, what: impl FnOnce(&mut App, Instant)) {
        let state = self.harness.state_mut();
        let app = state.app.as_mut().unwrap();
        what(app, state.now);
        state.frame = frame_of(app);
    }

    /// Somebody wants to connect.
    pub(crate) fn asked_by(&mut self, label: &str) {
        self.happens(|app, now| {
            scripted::ask(app, label, false, now);
        });
    }

    pub(crate) fn wait(&mut self, time: Duration) {
        self.harness.state_mut().now += time;
        self.happens(|app, now| {
            app.tick(now);
        });
    }

    pub(crate) fn screen(&self) -> &Screen {
        &self.harness.state().frame.screen
    }

    /// What the person did since the last call. The actions themselves say
    /// nothing of the digits in a failure.
    pub(crate) fn actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.harness.state_mut().actions)
    }

    /// One frame with all of these in it.
    pub(crate) fn frame_with(&mut self, events: Vec<Event>) {
        self.harness.input_mut().events.extend(events);
        self.harness.step();
    }

    pub(crate) fn press(&mut self, key: Key) {
        self.harness.key_press(key);
        self.harness.run();
    }

    /// Types, each character in a frame of its own.
    pub(crate) fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.harness.event(Event::Text(c.to_string()));
        }
        self.harness.run();
    }

    pub(crate) fn click_at(&mut self, at: Pos2) {
        self.pointer(at, true);
        self.pointer(at, false);
        self.harness.run();
    }

    pub(crate) fn pointer(&mut self, pos: Pos2, pressed: bool) {
        self.harness.event(Event::PointerMoved(pos));
        self.harness.event(button(pos, pressed));
        self.harness.step();
    }

    /// What the system was told of the window in the last frame.
    pub(crate) fn commands(&self) -> &[egui::ViewportCommand] {
        let viewports = &self.harness.output().viewport_output;
        &viewports[&egui::ViewportId::ROOT].commands
    }

    /// Every name and value a screen reader could get.
    pub(crate) fn told(&self) -> Vec<String> {
        fn collect(node: AccessKitNode<'_>, told: &mut Vec<String>) {
            let data = node.data();
            let texts = [data.label(), data.value(), data.placeholder()];
            told.extend(texts.into_iter().flatten().map(ToOwned::to_owned));
            for child in node.children() {
                collect(child, told);
            }
        }
        let mut told = Vec::new();
        collect(self.harness.root().accesskit_node_ref(), &mut told);
        told
    }

    /// Everything that can be pressed or have the focus, in the order it was
    /// drawn. A text that can only be selected is none of it.
    pub(crate) fn controls(&self) -> Vec<Drawn> {
        let mut controls = Vec::new();
        collect(self.harness.root().accesskit_node_ref(), &mut controls);
        controls
    }

    /// What the things of this kind that can have the focus are called for a screen
    /// reader. Nothing, if it has no name.
    pub(crate) fn names_of(&self, role: Role) -> Vec<String> {
        fn collect(node: AccessKitNode<'_>, role: Role, names: &mut Vec<String>) {
            let data = node.data();
            if data.role() == role && data.supports_action(egui::accesskit::Action::Focus) {
                names.push(data.label().unwrap_or_default().to_owned());
            }
            for child in node.children() {
                collect(child, role, names);
            }
        }
        let mut names = Vec::new();
        collect(self.harness.root().accesskit_node_ref(), role, &mut names);
        names
    }

    /// How many widgets there are, in sight or not.
    pub(crate) fn widgets(&self) -> usize {
        fn count(node: AccessKitNode<'_>) -> usize {
            1 + node.children().map(count).sum::<usize>()
        }
        count(self.harness.root().accesskit_node_ref())
    }

    pub(crate) fn control(&self, name: &str) -> Drawn {
        let mut controls = self.controls();
        controls.retain(|control| control.name == name);
        assert_eq!(controls.len(), 1, "{name}");
        controls.remove(0)
    }

    pub(crate) fn control_is_there(&self, name: &str) -> bool {
        self.controls().iter().any(|control| control.name == name)
    }

    pub(crate) fn focused(&self) -> Option<String> {
        let controls = self.controls();
        controls.into_iter().find(|c| c.focused).map(|c| c.name)
    }

    pub(crate) fn painted(&self) -> Vec<Painted> {
        let mut painted: Vec<Painted> = Vec::new();
        let mut grounds: Vec<(Rect, Color32)> = Vec::new();
        for shape in &self.harness.output().shapes {
            if let Shape::Rect(rect) = &shape.shape
                && rect.fill.a() == 255
            {
                grounds.push((rect.rect.intersect(shape.clip_rect), rect.fill));
            }
            let before = painted.len();
            texts(&shape.shape, shape.clip_rect, &mut painted);
            for text in painted.iter_mut().skip(before) {
                let on = |(rect, _): &&(Rect, Color32)| rect.contains(text.rect.center());
                let ground = grounds.iter().rev().find(on);
                text.ground = ground.map_or(Color32::PLACEHOLDER, |(_, fill)| *fill);
            }
        }
        painted
    }

    /// What was painted of these words, on the rows that hold them alone.
    pub(crate) fn texts(&self, words: &str) -> Vec<Painted> {
        let mut painted = self.painted();
        painted.retain(|painted| painted.text == words);
        painted
    }

    /// The one painted text with exactly these words.
    pub(crate) fn text(&self, words: &str) -> Painted {
        let mut painted = self.painted();
        painted.retain(|painted| painted.text == words);
        assert_eq!(painted.len(), 1, "{words}");
        painted.remove(0)
    }

    pub(crate) fn has_text(&self, words: &str) -> bool {
        self.painted().iter().any(|painted| painted.text == words)
    }
}

pub(crate) fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

trait NodeRef<'a> {
    fn accesskit_node_ref(&self) -> AccessKitNode<'a>;
}

impl<'a> NodeRef<'a> for egui_kittest::Node<'a> {
    fn accesskit_node_ref(&self) -> AccessKitNode<'a> {
        egui_kittest::kittest::NodeT::accesskit_node(self)
    }
}

fn collect(node: AccessKitNode<'_>, controls: &mut Vec<Drawn>) {
    let data = node.data();
    let usable = data.supports_action(egui::accesskit::Action::Click)
        || data.supports_action(egui::accesskit::Action::Focus);
    let focusable = data.supports_action(egui::accesskit::Action::Focus);
    let bounds = data.bounds().unwrap_or_default();
    // The bar beside what scrolls belongs to the toolkit and moves the text only.
    let scroll_bar = !focusable && data.label().is_none() && bounds.width() < 16.0;
    if usable && (focusable || data.role() != Role::Label) && !scroll_bar {
        #[expect(clippy::cast_possible_truncation, reason = "places in a window")]
        let at = |x: f64, y: f64| Pos2::new(x as f32, y as f32);
        controls.push(Drawn {
            name: match data.role() {
                Role::ScrollView => ROWS.to_owned(),
                _ => data.label().unwrap_or_default().to_owned(),
            },
            enabled: !data.is_disabled(),
            rect: Rect::from_min_max(at(bounds.x0, bounds.y0), at(bounds.x1, bounds.y1)),
            focused: node.is_focused(),
            value: data.value().map(ToOwned::to_owned),
        });
    }
    for child in node.children() {
        collect(child, controls);
    }
}

fn texts(shape: &Shape, clip: Rect, painted: &mut Vec<Painted>) {
    match shape {
        Shape::Vec(shapes) => {
            for shape in shapes {
                texts(shape, clip, painted);
            }
        }
        // What the toolkit lays out of a field with nothing in it.
        Shape::Text(text) if text.galley.job.text.is_empty() => {}
        Shape::Text(text) => {
            assert!(!text.galley.elided, "a text is cut short");
            let section = text.galley.job.sections.first();
            let color = section.map_or(Color32::PLACEHOLDER, |section| section.format.color);
            let color = text.override_text_color.unwrap_or(color);
            let family = section.map(|section| &section.format.font_id.family);
            let lines = text.galley.rows.iter();
            painted.push(Painted {
                text: text.galley.job.text.to_string(),
                at: text.pos,
                rect: text.visual_bounding_rect(),
                place: Rect::from_min_size(text.pos, text.galley.size()),
                clip,
                ground: Color32::PLACEHOLDER,
                monospace: family == Some(&egui::FontFamily::Monospace),
                lines: lines.clone().map(|line| text.pos.y + line.pos.y).collect(),
                said: lines.map(|line| line.text()).collect(),
                color: if color == Color32::PLACEHOLDER {
                    text.fallback_color
                } else {
                    color
                },
            });
        }
        _ => {}
    }
}
