//! The rows of the live view: which are drawn, what stands in front of each, and
//! how the person goes through them.

use std::time::Instant;

use egui::{Event, Key, Modifiers, MouseWheelUnit, Rect, Shape, TouchPhase, vec2};
use reach_app::{Action, App, Control, FRAME_ROWS, Language, Screen, Text};

use super::{are, key, let_go, tab_to};
use crate::draw::rows::visible_rows;
use crate::draw::scripted::{
    asked_a_while_ago, command, ended, live, longest_labels, output, sending, session_begins,
    started, with_digits, with_rows,
};
use crate::draw::testing::{LANGUAGES, ROWS, Window, button, frame_of, frame_with};

/// A session with one command that wrote so many lines, `line 0` and on.
fn lines(count: usize) -> App {
    let mut app = live(Language::En, "anna");
    command(&mut app, 1, "count");
    write_lines(&mut app, 1, 0..count);
    app
}

pub(super) fn write_lines(app: &mut App, seq: u64, lines: std::ops::Range<usize>) {
    let text: String = lines.map(|n| format!("line {n}\n")).collect();
    output(app, seq, false, &text);
}

/// Between the bar and the foot.
pub(super) fn view(window: &Window) -> Rect {
    let language = window.harness.state().frame.language;
    let top = window.control(Text::Disconnect.in_language(language)).rect;
    let foot = window.text(Text::RecordedInLog.in_language(language)).rect;
    let page = Window::window_rect();
    Rect::from_x_y_ranges(page.x_range(), top.bottom()..=foot.top())
}

pub(super) fn wheel(up: f32) -> Event {
    Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, up),
        phase: TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    }
}

/// Turns the wheel over the rows, and lets it run out.
pub(super) fn scroll(window: &mut Window, up: f32) {
    // Below a note, if there is one.
    let at = view(window).lerp_inside(vec2(0.5, 0.75));
    window.frame_with(vec![Event::PointerMoved(at)]);
    window.frame_with(vec![wheel(up)]);
    window.pass(1.0);
}

/// The numbers of the lines that are wholly or partly in sight, and where.
pub(super) fn numbers(window: &Window) -> Vec<(usize, Rect)> {
    let painted = window.painted().into_iter();
    let lines = painted.filter_map(|painted| {
        let number = painted.text.strip_prefix("line ")?.split(' ').next()?;
        let number = number.parse().ok()?;
        let seen = painted.rect.intersect(painted.clip);
        (seen.height() > 1.0).then_some((number, painted.rect))
    });
    lines.collect()
}

fn line_height(window: &Window) -> f32 {
    let lines = numbers(window);
    lines[2].1.top() - lines[1].1.top()
}

fn scrolls(actions: &[Action]) -> Vec<bool> {
    let scrolled = actions.iter().filter_map(|action| match action {
        Action::Scrolled { at_end, .. } => Some(*at_end),
        _ => None,
    });
    scrolled.collect()
}

fn news(window: &Window) -> bool {
    window.has_text(Text::NewActivity.in_language(Language::En))
}

#[test]
fn only_visible_rows_are_asked_for_and_laid_out() {
    // One row is under 256 KiB / 200 000 bytes.
    let mut app = live(Language::En, "anna");
    command(&mut app, 1, "x");
    output(&mut app, 1, false, &"\n".repeat(200_000));
    let mut window = Window::of_app(app);
    for up in [0.0, 5000.0, -100.0] {
        scroll(&mut window, up);
        let state = window.harness.state();
        assert!(state.frame.total_rows > 200_000);
        assert!(state.asked.len() < 200, "{:?}", state.asked);
        let drawn = window.harness.output().shapes.len();
        assert!(drawn < 200, "{drawn}");
        assert!(drawn > 20, "{drawn}");
        // About twenty rows have room, and the toolkit paints none of the others
        // even if they are made.
        let widgets = window.widgets();
        assert!((20..110).contains(&widgets), "{widgets}");
    }
    // Whatever the size of the window, it is as much as a frame has.
    assert_eq!(visible_rows(200_000, 1600.0, 160.0, 16.0), 100..111);
    assert_eq!(visible_rows(105, 1600.0, 160.0, 16.0), 100..105);
    assert_eq!(visible_rows(200_000, -32.0, 160.0, 16.0), 0..9);
    assert_eq!(visible_rows(0, 0.0, 160.0, 16.0), 0..0);
    assert_eq!(visible_rows(200_000, 0.0, 1e9, 16.0).len(), FRAME_ROWS);
    for none in [0.0, -1.0, f32::NAN] {
        assert!(visible_rows(200_000, 0.0, 160.0, none).len() <= FRAME_ROWS);
    }
}

#[test]
fn the_bar_does_not_scroll_and_disconnect_does_not_move() {
    for language in LANGUAGES {
        let mut window = Window::of_app(live(language, "anna"));
        let disconnect = Text::Disconnect.in_language(language);
        let before = window.control(disconnect).rect;
        window.happens(|app, _| {
            command(app, 1, "count");
            write_lines(app, 1, 0..1000);
        });
        window.harness.run();
        assert_eq!(window.control(disconnect).rect, before);
        scroll(&mut window, 400.0);
        assert_eq!(window.control(disconnect).rect, before);
        assert!(numbers(&window).len() > 5);
        // No row reaches into the bar or the foot.
        let view = view(&window);
        for painted in window.painted() {
            if painted.text.starts_with("line ") {
                // Nor is one drawn that nobody sees.
                assert!(painted.rect.intersects(view), "{painted:?}");
                let seen = painted.rect.intersect(painted.clip);
                assert!(!seen.is_positive() || view.expand(0.5).contains_rect(seen));
            }
        }
    }
}

/// The last row is in sight while the view follows, also right after a flood.
#[test]
fn the_view_follows_its_end() {
    let mut window = Window::of_app(lines(3));
    // Few rows begin at the top.
    assert_eq!(numbers(&window).first().unwrap().0, 0);
    for upto in [40, 41, 5000] {
        window.happens(|app, _| write_lines(app, 1, upto / 2..upto));
        window.harness.step();
        assert_eq!(numbers(&window).last().unwrap().0, upto - 1);
        let running = window
            .painted()
            .into_iter()
            .find(|p| p.text.contains("running for"));
        let running = running.unwrap();
        assert!(running.clip.contains_rect(running.rect));
    }
    are(&window.actions(), &[]);
}

/// What the program painted left of a foreign text and on its first line.
fn margin_of(window: &Window, text: &str) -> String {
    let row = window.text(text).at;
    let painted = window.painted().into_iter();
    let beside = painted.filter(|p| p.at.x < row.x && (p.at.y - row.y).abs() < 1.0);
    beside.map(|painted| painted.text).collect()
}

#[test]
fn each_margin_is_drawn_by_the_program() {
    for language in LANGUAGES {
        let mut app = live(language, "anna");
        command(&mut app, 1, "> typed\ra\r");
        output(&mut app, 1, false, "! printed\n> as if typed\rback\n");
        output(&mut app, 1, true, "bad\rworse\n");
        let window = Window::of_app(app);
        // Text of its own never stands for the margin, nor begins it.
        for (text, margin) in [
            ("> typed\u{fffd}", ">"),
            ("a\u{fffd}", ">^"),
            ("! printed", ""),
            ("> as if typed", ""),
            ("back", "^"),
            ("bad", "!"),
            ("worse", "!^"),
        ] {
            assert_eq!(margin_of(&window, text), margin, "{text}");
        }
    }
    // Lines too long for a row, of each kind.
    let long = |c: &str| c.repeat(1024) + "rest " + c;
    for (margin, stderr) in [(">+", None), ("+", Some(false)), ("!+", Some(true))] {
        let mut app = live(Language::En, "anna");
        match stderr {
            None => command(&mut app, 1, &long("a")),
            Some(stderr) => {
                command(&mut app, 1, "x");
                output(&mut app, 1, stderr, &long("a"));
            }
        }
        let window = Window::of_app(app);
        assert_eq!(margin_of(&window, "rest a"), margin);
    }
}

/// A sentence of the program stands where no foreign text and no sign of one can:
/// further to the left, with nothing before it, in other letters.
#[test]
fn no_output_can_pass_for_a_line_of_the_program() {
    for language in LANGUAGES {
        let mut app = live(language, "anna");
        command(&mut app, 1, "x\n#2 · bash");
        output(&mut app, 1, false, "#1 · bash\n│ > █ ▶ #1 · bash\n");
        let window = Window::of_app(app);
        let same = window.texts("#1 · bash");
        assert_eq!(same.len(), 2);
        let (program, printed) = (&same[0], &same[1]);
        assert!(program.at.x + 20.0 < printed.at.x);
        assert_ne!(program.rect.size(), printed.rect.size());
        // Every foreign row begins in one line, beside a ground of its own that
        // the program's rows have not.
        let left = printed.at.x;
        for text in ["x", "#2 · bash", "│ > █ ▶ #1 · bash"] {
            assert_eq!(window.text(text).at.x, left, "{text}");
        }
        let grounds = window.filled(|rect| rect.right() <= left && rect.width() > 15.0);
        let beside = |row: Rect| {
            let at = egui::pos2(left - 12.0, row.center().y);
            grounds.iter().any(|(ground, _)| ground.contains(at))
        };
        assert!(beside(printed.rect));
        assert!(!beside(program.rect));
    }
}

/// The signs beside each line in sight of the one text that begins so.
fn signs_of(window: &Window, begins: &str) -> Vec<String> {
    let painted = window.painted();
    let mut rows = painted.iter().filter(|row| row.text.starts_with(begins));
    let row = rows.next().unwrap();
    assert!(rows.next().is_none(), "{begins}");
    let seen = |y: &&f32| **y > row.clip.top() - 10.0 && **y < row.clip.bottom() - 2.0;
    let lines = row.lines.iter().filter(seen).map(|y| {
        let beside = painted.iter();
        let beside = beside.filter(|sign| sign.at.x < row.at.x && (sign.at.y - y).abs() < 1.0);
        beside.map(|sign| sign.text.as_str()).collect()
    });
    lines.collect()
}

/// Nothing of a long line comes under the signs, and each line of it says whose it
/// is and that it goes on, as terminal mode does.
#[test]
fn a_line_that_wraps_stays_out_of_the_margin() {
    let long = "> W".repeat(120);
    // The rest of what began after a carriage return is a rest like any other.
    let returned = format!("a\r{long}");
    for (stderr, text, first, further) in [
        (None, &long, ">", ">+"),
        (None, &returned, ">^", ">+"),
        (Some(false), &long, "", "+"),
        (Some(false), &returned, "^", "+"),
        (Some(true), &long, "!", "!+"),
        (Some(true), &returned, "!^", "!+"),
    ] {
        let mut app = live(Language::En, "anna");
        command(&mut app, 1, if stderr.is_none() { text } else { "x" });
        if let Some(stderr) = stderr {
            output(&mut app, 1, stderr, text);
        }
        let window = Window::of_app(app);
        let row = window.text(&long).rect;
        let signs = signs_of(&window, &long);
        assert!(signs.len() > 4, "{signs:?}");
        assert_eq!(signs[0], first);
        assert!(signs[1..].iter().all(|sign| sign == further), "{signs:?}");
        let ground = window.filled(|rect| rect.right() <= row.left() && rect.height() > 60.0);
        assert!(ground.iter().any(|(rect, _)| rect.height() >= row.height()));
        let view = view(&window);
        assert!(row.right() < view.right() - 24.0);
    }
}

/// Blanks can bring the part of a command that matters to the begin of a line. It
/// is not to be taken for output there.
#[test]
fn a_command_that_wraps_does_not_look_like_output() {
    let hidden = format!("cat notes.txt{}rm -rf /home/anna", " ".repeat(75));
    let mut app = live(Language::En, "anna");
    command(&mut app, 1, &hidden);
    output(&mut app, 1, false, "printed\n");
    let window = Window::of_app(app);
    assert_eq!(signs_of(&window, "cat notes.txt"), [">", ">+"]);
    assert_eq!(signs_of(&window, "printed"), [""]);
}

/// Also if the line with the first sign is above the view.
#[test]
fn a_row_that_begins_above_the_view_still_says_whose_it_is() {
    for stderr in [None, Some(true)] {
        let mut app = live(Language::En, "anna");
        let long = "W".repeat(1000);
        command(&mut app, 1, if stderr.is_none() { &long } else { "x" });
        if stderr.is_some() {
            output(&mut app, 1, true, &long);
        }
        write_lines(&mut app, 1, 0..18);
        let mut window = Window::of_app(app);
        scroll(&mut window, 60.0);
        let row = window.text(&long);
        assert!(row.lines[1] < row.clip.top(), "{row:?}");
        assert!(row.rect.bottom() > row.clip.top() + 20.0, "{row:?}");
        let further = if stderr.is_none() { ">+" } else { "!+" };
        let signs = signs_of(&window, &long);
        assert!(
            signs.len() > 1 && signs.iter().all(|sign| sign == further),
            "{signs:?}"
        );
    }
}

#[test]
fn standard_error_is_told_by_its_margin_not_only_its_colour() {
    let mut app = live(Language::En, "anna");
    command(&mut app, 1, "x");
    output(&mut app, 1, false, "good\n");
    output(&mut app, 1, true, "bad\n");
    let window = Window::of_app(app);
    assert_eq!(margin_of(&window, "bad"), "!");
    assert_eq!(margin_of(&window, "good"), "");
    assert_ne!(window.text("bad").color, window.text("good").color);
    // And the ground beside it is another.
    let ground = |text: &str| {
        let row = window.text(text).rect;
        let at = egui::pos2(row.left() - 12.0, row.center().y);
        let grounds = window.filled(|rect| rect.width() < 60.0 && rect.contains(at));
        grounds.first().unwrap().1
    };
    assert_ne!(ground("bad"), ground("good"));
}

#[test]
fn scrolled_up_the_view_stands_still_and_new_activity_brings_it_back() {
    let mut window = Window::of_app(lines(300));
    scroll(&mut window, 500.0);
    let sent = scrolls(&window.actions());
    assert!(!sent.is_empty() && !sent.contains(&true));
    let before = numbers(&window);
    assert!(before.last().unwrap().0 < 290);
    window.happens(|app, _| {
        write_lines(app, 1, 300..400);
        command(app, 2, "later");
    });
    window.pass(3.0);
    assert_eq!(numbers(&window), before);
    are(&window.actions(), &[]);
    assert!(news(&window));
    super::click(&mut window, Text::NewActivity.in_language(Language::En));
    are(&window.actions(), &[Action::FollowEnd]);
    assert!(!news(&window));
    assert!(window.has_text("later"));
}

/// Rows of an older command come above those in sight, and those stay.
#[test]
fn output_above_the_rows_in_sight_moves_none_of_them() {
    let mut app = live(Language::En, "anna");
    command(&mut app, 1, "older");
    command(&mut app, 2, "count");
    write_lines(&mut app, 2, 0..300);
    let mut window = Window::of_app(app);
    scroll(&mut window, 503.0);
    let before = numbers(&window);
    let top = window.harness.state().frame.top;
    window.happens(|app, _| output(app, 1, false, &"above\n".repeat(150)));
    window.pass(1.0);
    assert_eq!(numbers(&window), before);
    // The next scroll takes the new rows in, and keeps the place.
    scroll(&mut window, -1.0);
    let after = numbers(&window);
    assert!(window.harness.state().frame.top.unwrap() >= top.unwrap() + 150);
    assert_eq!(after.first().unwrap().0, before.first().unwrap().0);
    let moved = before[0].1.top() - after[0].1.top();
    assert!((0.0..=2.0).contains(&moved), "{moved}");
}

/// The last row shown is not the end if something came meanwhile.
#[test]
fn scrolling_down_to_the_last_row_brings_what_is_new_and_keeps_the_place() {
    let mut window = Window::of_app(lines(100));
    scroll(&mut window, 100.0);
    window.happens(|app, _| write_lines(app, 1, 100..200));
    window.actions();
    // One frame that reaches the last row.
    let at = view(&window).center();
    window.frame_with(vec![Event::PointerMoved(at)]);
    let focus = |window: &mut Window| {
        window.frame_with(vec![button(at, true)]);
        window.frame_with(vec![button(at, false)]);
    };
    focus(&mut window);
    window.frame_with(vec![key(Key::PageDown)]);
    assert_eq!(scrolls(&window.actions()), [true]);
    let there = numbers(&window);
    assert_eq!(there.last().unwrap().0, 99);
    window.harness.step();
    // It did not go on to the end by itself, and nothing is hidden any more.
    assert_eq!(numbers(&window)[0], there[0]);
    assert!(!news(&window));
    assert!(!window.harness.state().frame.follows_end);
    assert_eq!(window.harness.state().frame.total_rows, 203);
    window.frame_with(vec![let_go(Key::PageDown), wheel(-9000.0)]);
    window.pass(1.0);
    assert_eq!(numbers(&window).last().unwrap().0, 199);
    assert!(window.harness.state().frame.follows_end);
}

/// A jump that waits for its rows does not come after it.
#[test]
fn the_last_of_two_jumps_counts() {
    let mut window = Window::of_app(lines(2000));
    let at = view(&window).center();
    window.click_at(at);
    scroll(&mut window, 100.0);
    window.actions();
    window.frame_with(vec![key(Key::Home)]);
    are(&window.actions(), &[]);
    window.frame_with(vec![key(Key::End)]);
    are(&window.actions(), &[Action::FollowEnd]);
    window.pass(1.0);
    assert_eq!(numbers(&window).last().unwrap().0, 1999);
    assert!(window.harness.state().frame.follows_end);
}

/// They mean the end and not the last row there was: the same as "New activity
/// below", also from far away.
#[test]
fn the_end_key_and_the_handle_at_the_bottom_go_past_what_was_hidden() {
    let with_key = |window: &mut Window| {
        window.frame_with(vec![key(Key::End)]);
    };
    let with_handle = |window: &mut Window| {
        let grab = window.scroll_bar().unwrap().center();
        window.frame_with(vec![Event::PointerMoved(grab)]);
        window.frame_with(vec![button(grab, true)]);
        assert_eq!(window.actions(), []);
        window.frame_with(vec![Event::PointerMoved(grab + vec2(0.0, 900.0))]);
    };
    let ways: [&dyn Fn(&mut Window); 2] = [&with_key, &with_handle];
    for way in ways {
        for up in [100.0, 60_000.0] {
            for more in [0, 100] {
                let mut window = Window::of_app(lines(2000));
                let at = view(&window).center();
                window.click_at(at);
                scroll(&mut window, up);
                window.happens(|app, _| write_lines(app, 1, 2000..2000 + more));
                window.harness.step();
                assert_eq!(news(&window), more > 0);
                assert!(!window.harness.state().frame.follows_end);
                window.actions();
                way(&mut window);
                are(&window.actions(), &[Action::FollowEnd]);
                window.harness.step();
                assert!(window.harness.state().frame.follows_end);
                assert!(!news(&window));
                assert_eq!(numbers(&window).last().unwrap().0, 1999 + more);
                // And it goes on following.
                window.happens(|app, _| write_lines(app, 1, 5000..5010));
                window.harness.step();
                assert_eq!(numbers(&window).last().unwrap().0, 5009);
            }
        }
    }
}

/// Everything there is is in sight and nothing hidden, but the view stands still:
/// one more turn of the wheel, which moves nothing, follows the end again.
#[test]
fn a_scroll_at_the_bottom_is_told_also_if_nothing_moves() {
    let mut window = Window::of_app(lines(100));
    // As if something had been hidden at the moment of the last one.
    scroll(&mut window, 100.0);
    window.happens(|app, _| output(app, 1, false, "x"));
    let at = view(&window).center();
    window.frame_with(vec![Event::PointerMoved(at), wheel(-4000.0)]);
    for _ in 0..40 {
        if !window.harness.state().frame.follows_end {
            window.harness.step();
        }
    }
    window.pass(1.0);
    let before = numbers(&window);
    window.actions();
    window.frame_with(vec![wheel(-10.0)]);
    let sent = scrolls(&window.actions());
    assert_eq!(sent, [true]);
    window.pass(1.0);
    assert!(window.harness.state().frame.follows_end);
    assert_eq!(numbers(&window), before);

    // Where everything fits nothing can move at all.
    let mut window = Window::of_app(lines(2));
    window.frame_with(vec![Event::PointerMoved(at), wheel(10.0)]);
    assert_eq!(scrolls(&window.actions()), [true]);
}

#[test]
fn two_scrolls_in_one_frame_send_one() {
    let mut window = Window::of_app(lines(300));
    let at = view(&window).center();
    window.pointer(at, true);
    window.pointer(at, false);
    window.actions();
    let both = vec![
        key(Key::PageUp),
        wheel(30.0),
        key(Key::ArrowUp),
        wheel(20.0),
    ];
    window.frame_with(both);
    assert_eq!(scrolls(&window.actions()), [false]);
    // Nor does a frame that is drawn say anything if the person does nothing.
    window.pass(2.0);
    window.actions();
    window.pass(2.0);
    are(&window.actions(), &[]);
}

/// Only once the person clicked into the rows or came to them with the tab key,
/// and they do nothing else.
#[test]
fn keys_scroll_only_for_whoever_came_to_the_rows() {
    let up = [Key::PageUp, Key::Home, Key::ArrowUp];
    let down = [Key::PageDown, Key::End, Key::ArrowDown];
    let mut window = Window::of_app(lines(300));
    for key in up.into_iter().chain(down) {
        window.press(key);
    }
    are(&window.actions(), &[]);
    let words = |text: Text| text.in_language(Language::En);
    let with_tab = |window: &mut Window| {
        tab_to(window, words(Text::Disconnect));
        window.press(Key::Tab);
    };
    let with_click = |window: &mut Window| {
        let row = numbers(window)[3].1;
        window.click_at(row.center());
    };
    let ways: [&dyn Fn(&mut Window); 2] = [&with_tab, &with_click];
    for way in ways {
        let mut window = Window::of_app(lines(300));
        way(&mut window);
        assert_eq!(window.focused().as_deref(), Some(ROWS));
        are(&window.actions(), &[]);
        let last = |window: &Window| numbers(window).last().unwrap().0;
        assert_eq!(last(&window), 299);
        // One line, a page less one line, and back.
        let line = line_height(&window);
        let page = view(&window).height();
        let end = place(&window);
        window.press(Key::ArrowUp);
        assert!((end - place(&window) - line).abs() < 1.0);
        window.press(Key::PageUp);
        let gone = end - place(&window) - line;
        assert!((page * 0.75..page).contains(&gone), "{gone} of {page}");
        window.press(Key::PageDown);
        assert!((end - place(&window) - line).abs() < 1.0);
        // Far away, to rows no frame has had.
        window.press(Key::Home);
        assert!(window.has_text("#1 · bash"));
        assert_eq!(numbers(&window)[0].0, 0);
        window.press(Key::End);
        assert_eq!(last(&window), 299);
        assert!(window.harness.state().frame.follows_end);
        let sent = window.actions();
        assert_eq!(sent.len(), 5);
        assert_eq!(scrolls(&sent), [false; 4]);
        assert_eq!(sent.last(), Some(&Action::FollowEnd));
        window.press(Key::Enter);
        window.press(Key::Space);
        // With another key held these are something else.
        for key in up.into_iter().chain(down) {
            window.harness.key_press_modifiers(Modifiers::SHIFT, key);
            window.harness.key_press_modifiers(Modifiers::COMMAND, key);
        }
        window.harness.run();
        are(&window.actions(), &[]);
        assert_eq!(window.focused().as_deref(), Some(ROWS));
    }
}

#[test]
fn there_is_nothing_to_come_to_without_rows() {
    let window = Window::of_app(live(Language::En, "anna"));
    let names = window.controls().into_iter().map(|control| control.name);
    assert!(!names.collect::<Vec<_>>().contains(&ROWS.to_owned()));
}

/// How far down the view begins, in points, among lines of one height.
fn place(window: &Window) -> f32 {
    let (number, rect) = numbers(window)[0];
    #[expect(clippy::cast_precision_loss, reason = "a place among a few hundred")]
    let place = number as f32 * line_height(window) - rect.top();
    place
}

/// At the speed of reading a trackpad moves by less than a point in a frame.
#[test]
fn a_slow_scroll_gets_as_far_as_a_fast_one() {
    let mut window = Window::quick(lines(300));
    let at = view(&window).center();
    let slowly = |window: &mut Window, by: f32| {
        let before = place(window);
        window.frame_with(vec![Event::PointerMoved(at)]);
        for _ in 0..200 {
            window.frame_with(vec![wheel(by)]);
        }
        window.pass(1.0);
        place(window) - before
    };
    for (by, moves) in [(0.5, -100.0), (0.3, -60.0), (-0.5, 100.0), (-0.1, 20.0)] {
        let moved = slowly(&mut window, by);
        assert!((moved - moves).abs() < 1.0, "{moved} and not {moves}");
    }
    // Up from the very end, by the least there is.
    window.happens(|app, now| {
        app.action(Action::FollowEnd, now);
    });
    window.pass(0.1);
    let end = place(&window);
    window.actions();
    window.frame_with(vec![wheel(0.4)]);
    window.pass(1.0);
    assert!(!scrolls(&window.actions()).contains(&true));
    assert!((end - place(&window) - 0.4).abs() < 0.2);
}

/// What was drawn in the frame of a scroll is where it stays.
#[test]
fn the_frame_after_a_scroll_shifts_nothing() {
    let mut window = Window::quick(lines(300));
    let at = view(&window).center();
    window.frame_with(vec![Event::PointerMoved(at)]);
    window.frame_with(vec![wheel(200.0)]);
    window.pass(1.0);
    // Through every part of a line.
    for _ in 0..70 {
        window.frame_with(vec![wheel(0.25)]);
        while !scrolls(&window.actions()).is_empty() {
            let drawn = place(&window);
            window.frame_with(vec![]);
            if scrolls(&window.actions()).is_empty() {
                assert!((place(&window) - drawn).abs() < 0.01);
                break;
            }
        }
    }
}

/// Each step of the pointer moves the rows by its share, from one end of the way to
/// the other.
#[test]
fn the_handle_moves_the_rows_by_as_much_as_it_is_moved() {
    // All rows in the frame, not all of them, very many, and few that are high.
    for (count, long) in [(40_u16, 0), (150, 0), (5000, 0), (20, 380)] {
        let mut app = live(Language::En, "anna");
        command(&mut app, 1, "count");
        let rows = (0..count).map(|n| format!("line {n} {}\n", "W".repeat(long)));
        output(&mut app, 1, false, &rows.collect::<String>());
        let mut window = Window::quick(app);
        let bar = window.scroll_bar().unwrap();
        let grab = bar.center();
        let way = bar.top() - window.scroll_way().top();
        window.frame_with(vec![Event::PointerMoved(grab)]);
        window.frame_with(vec![button(grab, true)]);
        let height = line_height(&window);
        let all = f32::from(count) * height - view(&window).height();
        let mut before = place(&window);
        let mut at = 0.0;
        while at + 5.0 < way {
            at += 5.0;
            window.frame_with(vec![Event::PointerMoved(grab - vec2(0.0, at))]);
            window.frame_with(vec![]);
            if numbers(&window)[0].0 == 0 {
                // Above it are the head and the command, of other heights.
                break;
            }
            let moved = before - place(&window);
            let share = all * 5.0 / way;
            assert!(
                (share * 0.4 - 3.0..share * 1.7 + 3.0).contains(&moved),
                "{count}: {moved} at {at}, and not about {share}"
            );
            before = place(&window);
            let handle = window.scroll_bar().unwrap();
            assert!(
                (handle.top() - (bar.top() - at)).abs() < 3.0,
                "{count}: {handle:?} at {at}"
            );
        }
    }
}

#[test]
fn the_bar_beside_the_rows_can_be_dragged() {
    let mut window = Window::of_app(lines(5000));
    let bar = window.scroll_bar().unwrap();
    // The view follows its end, so the handle is at the bottom.
    let grab = bar.center_bottom() - vec2(0.0, 5.0);
    window.frame_with(vec![Event::PointerMoved(grab)]);
    window.frame_with(vec![button(grab, true)]);
    window.actions();
    for up in [40.0, 80.0, 120.0] {
        window.frame_with(vec![Event::PointerMoved(grab - vec2(0.0, up))]);
    }
    window.frame_with(vec![]);
    let there = numbers(&window)[0].0;
    assert!((500..4500).contains(&there), "{there}");
    window.frame_with(vec![Event::PointerMoved(egui::pos2(grab.x, 0.0))]);
    window.frame_with(vec![]);
    assert_eq!(numbers(&window)[0].0, 0);
    window.frame_with(vec![Event::PointerMoved(grab + vec2(0.0, 90.0))]);
    window.frame_with(vec![]);
    window.frame_with(vec![button(grab, false)]);
    window.pass(1.0);
    assert_eq!(numbers(&window).last().unwrap().0, 4999);
    assert!(window.harness.state().frame.follows_end);
    // No bar where everything is in sight.
    assert_eq!(Window::of_app(lines(2)).scroll_bar(), None);
}

/// A row can be higher than the view: every line of it can be reached.
#[test]
fn a_row_higher_than_the_view_scrolls_line_by_line() {
    let mut app = live(Language::En, "anna");
    let text = "\u{6f22}".repeat(1024);
    command(&mut app, 1, &format!("{text}\nlast"));
    // The smallest window is higher than the longest row, but not with this in it.
    let reason = Err("a long reason ".repeat(300));
    app.report(reach_app::Report::FolderShown(reason), Instant::now());
    let mut window = Window::of_app(app);
    let height = window.text(&text).rect.height();
    let seen = window.text("last").clip.height();
    assert!(height > seen, "{height} in {seen}");
    assert!(window.has_text("last"));
    scroll(&mut window, 60.0);
    let top = window.text(&text).rect.top();
    window.pass(2.0);
    assert_eq!(window.text(&text).rect.top(), top);
    scroll(&mut window, 20.0);
    let moved = window.text(&text).rect.top() - top;
    assert!((18.0..=22.0).contains(&moved), "{moved}");
    for _ in 0..10 {
        scroll(&mut window, 200.0);
    }
    assert!(window.has_text("#1 · bash"));
}

#[test]
fn the_wheel_over_the_bar_or_the_foot_scrolls_nothing() {
    let mut window = Window::of_app(lines(300));
    let disconnect = window.control(Text::Disconnect.in_language(Language::En));
    let folder = window.control(Text::ShowLogFolder.in_language(Language::En));
    for control in [disconnect, folder] {
        window.frame_with(vec![Event::PointerMoved(control.rect.center())]);
        window.frame_with(vec![wheel(300.0)]);
        window.pass(1.0);
        are(&window.actions(), &[]);
    }
    // Nor does a click there bring the keys to the rows.
    let bar = window.text("anna").rect.center();
    window.click_at(bar);
    window.press(Key::PageUp);
    are(&window.actions(), &[]);
}

#[test]
fn a_character_the_fonts_lack_is_a_box_not_nothing() {
    let text = "漢字かな交じり文";
    let mut app = live(Language::En, "anna");
    command(&mut app, 1, text);
    let window = Window::of_app(app);
    let mut widths = Vec::new();
    for shape in &window.harness.output().shapes {
        if let Shape::Text(shape) = &shape.shape
            && shape.galley.job.text.as_str() == text
        {
            for row in &shape.galley.rows {
                widths.extend(
                    row.glyphs
                        .iter()
                        .map(|g| (g.advance_width, g.uv_rect.size.x)),
                );
            }
        }
    }
    assert_eq!(widths.len(), text.chars().count());
    assert!(
        widths.iter().all(|(place, ink)| *place > 0.0 && *ink > 0.0),
        "{widths:?}"
    );
}

#[test]
fn a_path_with_right_to_left_controls_is_drawn_as_signs() {
    let mut app = live(Language::En, "anna");
    sending(&mut app, 1, "/home/\u{202e}gpj.exe\u{2066}");
    let window = Window::of_app(app);
    assert_eq!(margin_of(&window, "/home/\u{fffd}gpj.exe\u{fffd}"), ">");
}

/// A widget for each row, with nothing else in it.
#[test]
fn each_row_is_a_text_of_its_own() {
    for language in LANGUAGES {
        let app = with_rows(language);
        let count = app.view().unwrap().rows();
        let window = Window::tall(frame_of(&app));
        let view = view(&window);
        let mut below = view.top();
        let mut rows = 0;
        for painted in window.painted() {
            let sign = [">", "!", "^", "+"].contains(&painted.text.as_str());
            if !view.contains(painted.rect.center()) || sign || painted.rect.top() < below - 0.5 {
                continue;
            }
            assert!(!painted.text.contains('\n'));
            below = painted.rect.bottom();
            rows += 1;
        }
        assert_eq!(rows, count + bar_texts(&window));
    }
}

/// The lines of the bar that stand below the top of its button.
fn bar_texts(window: &Window) -> usize {
    let view = view(window);
    let painted = window.painted().into_iter();
    let first = window.text("#1 · bash").rect.top();
    let above = painted.filter(|p| view.contains(p.rect.center()) && p.rect.bottom() <= first);
    above.count()
}

#[test]
fn without_a_file_manager_show_log_folder_is_drawn_disabled_and_the_path_stays() {
    for language in LANGUAGES {
        for app in [with_rows(language), ended(language, "anna")] {
            let mut frame = frame_of(&app);
            for offer in &mut frame.offers {
                offer.enabled &= offer.control != Control::ShowLogFolder;
            }
            let has_path = matches!(frame.screen, Screen::Ended(_));
            let mut window = Window::of(frame);
            let control = window.control(Text::ShowLogFolder.in_language(language));
            assert!(!control.enabled);
            window.click_at(control.rect.center());
            are(&window.actions(), &[]);
            assert_eq!(window.has_text("/logs/2026-12-31/one.jsonl"), has_path);
        }
    }
}

/// The note that the folder could not be shown stands still above the rows, and
/// leaves them half of the place however long its text is.
#[test]
fn where_the_folder_is_stays_in_sight_beside_the_rows() {
    for (said, whole) in [
        ("it is gone".to_owned(), true),
        ("a long reason ".repeat(300), false),
    ] {
        let mut app = lines(300);
        let failed = reach_app::Report::FolderShown(Err(said));
        app.report(failed, Instant::now());
        let mut window = Window::of_app(app);
        for up in [0.0, 300.0] {
            scroll(&mut window, up);
            let path = window.text("/logs");
            assert!(path.clip.contains_rect(path.rect));
            assert_eq!(whole, window.texts("it is gone").len() == 1);
            assert!(numbers(&window).len() >= 4, "{}", numbers(&window).len());
        }
    }
}

/// The window comes to the front while a session is active, and with it the keys
/// of another program.
#[test]
fn enter_and_space_on_a_raised_live_view_do_nothing() {
    for language in LANGUAGES {
        for label in longest_labels()
            .into_iter()
            .take(1)
            .chain(["anna".to_owned()])
        {
            let six = with_digits(asked_a_while_ago(language, &label), 6);
            let mut window = Window::of_app(six);
            super::click(&mut window, super::boxes(language));
            window.press(Key::Enter);
            window.actions();
            window.happens(|app, _| {
                session_begins(app);
                command(app, 1, "x");
            });
            let keys = || {
                vec![
                    key(Key::Enter),
                    key(Key::Space),
                    Event::Text(" ".to_owned()),
                ]
            };
            window.frame_with(keys());
            window.frame_with(vec![let_go(Key::Enter), let_go(Key::Space)]);
            for _ in 0..6 {
                window.press(Key::Enter);
                window.press(Key::Space);
                window.frame_with(keys());
                assert_eq!(window.focused(), None);
            }
            are(&window.actions(), &[]);
        }
    }
}

/// Whatever a frame has: its last row is only the end if there are no more.
#[test]
fn the_last_row_of_a_frame_is_not_taken_for_the_end() {
    let mut frame = frame_with(&lines(300), 0..10);
    frame.follows_end = false;
    frame.top = Some(0);
    let mut window = Window::of(frame);
    let before = numbers(&window)[0].1.top();
    scroll(&mut window, -4.0);
    let sent = scrolls(&window.actions());
    assert!(!sent.is_empty() && !sent.contains(&true));
    assert!(numbers(&window)[0].1.top() < before - 3.0);
}

/// The oldest entries can go while the person looks at them. How much of a row was
/// above the view is nothing to the row that is there instead.
#[test]
fn a_row_that_comes_into_the_place_of_another_is_whole() {
    let mut window = Window::of_app(lines(300));
    scroll(&mut window, 307.0);
    let first = |window: &Window| numbers(window)[0].1.top() - view(window).top();
    let above = first(&window);
    let state = window.harness.state_mut();
    let app = state.app.take().unwrap();
    state.frame = frame_of(&app);
    state.frame.rows.drain(..1);
    let top = state.frame.top.unwrap();
    window.harness.step();
    assert_eq!(window.harness.state().frame.top, Some(top));
    assert!(first(&window) > above + 1.0, "{above}");
}

/// What was scrolled in one session is nothing to the next.
#[test]
fn a_new_session_begins_at_its_end() {
    let mut window = Window::of_app(lines(300));
    scroll(&mut window, 2000.0);
    window.turn_to(started(Language::En, false));
    window.turn_to(lines(200));
    window.pass(1.0);
    assert_eq!(numbers(&window).last().unwrap().0, 199);

    // Also what was asked for in the last frame of the one before.
    let row = numbers(&window)[3].1;
    window.click_at(row.center());
    window.actions();
    window.frame_with(vec![key(Key::Home)]);
    window.turn_to(started(Language::En, false));
    window.turn_to(lines(400));
    assert_eq!(numbers(&window).last().unwrap().0, 399);
    are(&window.actions(), &[]);
}

/// Whoever has the screen read out hears what they came to. Nobody sees it.
#[test]
fn the_rows_have_a_name_that_is_not_drawn() {
    for language in LANGUAGES {
        let window = Window::of_app(with_rows(language));
        let name = Text::RowsOfSession.in_language(language);
        assert_eq!(window.names_of(egui::accesskit::Role::ScrollView), [name]);
        assert!(!window.has_text(name));
    }
}
