//! The line that points to output above the rows in sight.

use std::time::Duration;

use egui::vec2;
use reach_app::{App, Language, Text, Value, fill};

use super::rows::{scroll, view, write_lines};
use crate::draw::scripted::{command, live, output, output_above, session_ends_at};
use crate::draw::testing::{LANGUAGES, Window};

fn line(language: Language, command: u64) -> String {
    let n = vec![("n", Value::Number(command))];
    fill(&(Text::OutputAbove, n), language)
}

/// The command that the window names, if it does.
fn said(window: &Window) -> Option<u64> {
    let painted = window.painted().into_iter();
    let mut lines = painted.filter_map(|one| {
        let number = one.text.strip_prefix("New output above, from command #")?;
        Some(number.parse().unwrap())
    });
    let first = lines.next();
    assert_eq!(lines.next(), None);
    first
}

/// So many commands that run, and one after them that fills the view.
fn older(commands: u64) -> App {
    let mut app = live(Language::En, "anna");
    for seq in 1..=commands {
        command(&mut app, seq, "older");
    }
    command(&mut app, 100, "count");
    write_lines(&mut app, 100, 0..100);
    app
}

#[test]
fn output_above_the_rows_in_sight_is_pointed_to() {
    for language in LANGUAGES {
        let mut app = live(language, "anna");
        command(&mut app, 1_000_000, "older");
        command(&mut app, 2, "count");
        write_lines(&mut app, 2, 0..100);
        let mut window = Window::of_app(app);
        let controls = |window: &Window| {
            let controls = window.controls().into_iter();
            controls.map(|one| (one.name, one.rect)).collect::<Vec<_>>()
        };
        let before = controls(&window);
        let rows_before = window.text("line 99").rect;
        let words = line(language, 1_000_000);
        assert!(!window.has_text(&words));

        window.happens(|app, _| output(app, 1_000_000, false, "above\n"));
        window.harness.step();
        let said = window.text(&words);
        // No control, below the rows, whole, and nothing has moved for it.
        assert_eq!(controls(&window), before);
        assert_eq!(window.text("line 99").rect, rows_before);
        assert!(said.rect.top() >= view(&window).bottom());
        assert!(said.clip.contains_rect(said.rect));
        let folder = window.control(Text::ShowLogFolder.in_language(language));
        assert!(said.rect.right() < folder.rect.left());
    }
}

/// Over every way a row can be cut by the upper edge, the line is there just when
/// the output is not in sight.
#[test]
fn the_line_is_true_wherever_the_output_is() {
    let mut seen = [0, 0];
    for lines in [0, 12, 13, 14, 15, 16, 17, 40] {
        for higher in 0..8_u8 {
            let mut app = live(Language::En, "anna");
            command(&mut app, 1, "older");
            command(&mut app, 2, "count");
            write_lines(&mut app, 2, 0..lines);
            let mut window = Window::of_app(app);
            let size = window.harness.ctx.content_rect().size();
            let size = size + vec2(0.0, f32::from(higher) * 2.0);
            window.harness.set_size(size);
            window.pass(1.0);
            window.happens(|app, _| output(app, 1, false, "late"));
            window.harness.step();
            let painted = window.painted().into_iter();
            let mut late = painted.filter(|one| one.text == "late");
            let height = late.next().map_or(0.0, |one| {
                one.place.intersect(one.clip).height() / one.place.height()
            });
            let in_sight = height >= 0.5;
            seen[usize::from(in_sight)] += 1;
            let expected = (!in_sight).then_some(1);
            assert_eq!(said(&window), expected, "{lines} {higher}: {height}");
        }
    }
    assert!(seen[0] > 5 && seen[1] > 5, "{seen:?}");
}

#[test]
fn output_that_was_in_sight_is_not_pointed_to_later() {
    let mut app = live(Language::En, "anna");
    command(&mut app, 1, "older");
    command(&mut app, 2, "count");
    output(&mut app, 1, false, "seen\n");
    let mut window = Window::of_app(app);
    assert!(window.has_text("seen"));
    window.happens(|app, _| write_lines(app, 2, 0..100));
    window.pass(1.0);
    assert!(!window.has_text("seen"));
    assert_eq!(said(&window), None);
    window.happens(|app, _| output(app, 1, false, "more\n"));
    window.harness.step();
    assert_eq!(said(&window), Some(1));
}

/// It says where to look, and is of no use to whoever does.
#[test]
fn the_line_goes_when_the_person_scrolls_and_when_the_output_comes_into_sight() {
    let mut window = Window::of_app(output_above(Language::En));
    assert_eq!(said(&window), Some(1));
    scroll(&mut window, 40.0);
    assert_eq!(said(&window), None);
    scroll(&mut window, -4000.0);
    assert!(window.harness.state().frame.follows_end);
    assert_eq!(said(&window), None);
    window.happens(|app, _| output(app, 1, false, "again\n"));
    window.harness.step();
    assert_eq!(said(&window), Some(1));

    let size = window.harness.ctx.content_rect().size();
    window.harness.set_size(size + vec2(0.0, 4000.0));
    window.pass(1.0);
    assert!(window.has_text("again"));
    assert_eq!(said(&window), None);
    window.harness.set_size(size);
    window.pass(1.0);
    assert_eq!(said(&window), None);
}

/// What came while the person had scrolled up is above too, once they are back.
#[test]
fn it_is_said_only_while_the_view_follows_its_end() {
    let mut window = Window::of_app(older(1));
    scroll(&mut window, 200.0);
    window.happens(|app, _| output(app, 1, false, "above\n"));
    window.pass(1.0);
    assert_eq!(said(&window), None);
    super::click(&mut window, Text::NewActivity.in_language(Language::En));
    window.pass(0.5);
    assert_eq!(said(&window), Some(1));
}

/// Brings the view back to its end with the wheel, whatever that dismisses.
fn wheel_back(window: &mut Window) {
    scroll(window, -9000.0);
    assert!(window.harness.state().frame.follows_end);
}

/// A scroll says nothing about output that no line has told of: on the way back to
/// the end the person passes nothing of it.
#[test]
fn what_came_while_the_view_stood_still_is_said_after_the_wheel_brought_it_back() {
    let mut window = Window::of_app(older(2));
    scroll(&mut window, 200.0);
    window.happens(|app, _| output(app, 1, false, "above\n"));
    window.pass(1.0);
    // More ways than one that do not reach the end.
    scroll(&mut window, 100.0);
    scroll(&mut window, -50.0);
    window.happens(|app, _| output(app, 2, false, "above too\n"));
    window.pass(1.0);
    assert_eq!(said(&window), None);
    wheel_back(&mut window);
    assert_eq!(said(&window), Some(2));

    // This one was named, the other never.
    scroll(&mut window, 100.0);
    assert_eq!(said(&window), None);
    wheel_back(&mut window);
    assert_eq!(said(&window), Some(1));
    scroll(&mut window, 100.0);
    wheel_back(&mut window);
    assert_eq!(said(&window), None);
}

/// Named or not: the line was there, and the person went to look.
#[test]
fn a_scroll_dismisses_all_that_came_while_the_view_followed_its_end() {
    let mut window = Window::of_app(older(2));
    window.happens(|app, _| {
        output(app, 1, false, "above\n");
        output(app, 2, false, "above too\n");
    });
    window.pass(1.0);
    assert_eq!(said(&window), Some(2));
    scroll(&mut window, 100.0);
    wheel_back(&mut window);
    assert_eq!(said(&window), None);
}

/// Also if the line names another command by now.
#[test]
fn a_scroll_dismisses_what_was_named_before() {
    let mut window = Window::of_app(older(2));
    scroll(&mut window, 200.0);
    window.happens(|app, _| output(app, 1, false, "above\n"));
    wheel_back(&mut window);
    assert_eq!(said(&window), Some(1));
    window.happens(|app, _| output(app, 2, false, "above too\n"));
    window.pass(4.0);
    assert_eq!(said(&window), Some(2));
    scroll(&mut window, 100.0);
    wheel_back(&mut window);
    assert_eq!(said(&window), None);
}

/// It was not named so far, and more of the same command does not change that.
#[test]
fn what_was_never_named_is_named_also_if_its_command_writes_again() {
    let mut window = Window::of_app(older(2));
    scroll(&mut window, 200.0);
    window.happens(|app, _| {
        output(app, 1, false, "above\n");
        output(app, 2, false, "above too\n");
    });
    wheel_back(&mut window);
    assert_eq!(said(&window), Some(2));
    window.happens(|app, _| output(app, 1, false, "more\n"));
    window.harness.step();
    assert_eq!(said(&window), Some(2));
    scroll(&mut window, 100.0);
    wheel_back(&mut window);
    assert_eq!(said(&window), Some(1));
    // Named once, it is dismissed as any other.
    window.happens(|app, _| output(app, 1, false, "even more\n"));
    window.harness.step();
    scroll(&mut window, 100.0);
    wheel_back(&mut window);
    assert_eq!(said(&window), None);
}

/// At the lower edge as at the upper one: less than half a line was not seen.
#[test]
fn a_sliver_of_a_row_at_the_lower_edge_is_not_in_sight() {
    for enough in [false, true] {
        let mut app = live(Language::En, "anna");
        command(&mut app, 1, "older");
        write_lines(&mut app, 1, 0..40);
        command(&mut app, 100, "count");
        write_lines(&mut app, 100, 0..100);
        let mut window = Window::quick(app);
        let at = view(&window).center();
        window.click_at(at);
        window.frame_with(vec![super::key(egui::Key::Home)]);
        window.pass(0.5);
        window.happens(|app, _| output(app, 1, false, "late\n"));
        let part = |window: &Window| {
            let mut late = window
                .painted()
                .into_iter()
                .filter(|one| one.text == "late");
            late.next().map_or(0.0, |one| {
                one.place.intersect(one.clip).height() / one.place.height()
            })
        };
        let wanted = if enough { 0.6..1.0 } else { 0.05..0.4 };
        for _ in 0..2000 {
            if wanted.contains(&part(&window)) {
                break;
            }
            window.frame_with(vec![super::rows::wheel(-1.0)]);
        }
        window.pass(0.5);
        assert!(wanted.contains(&part(&window)), "{}", part(&window));
        window.frame_with(vec![super::key(egui::Key::End)]);
        window.pass(0.5);
        assert!(window.harness.state().frame.follows_end);
        assert_eq!(said(&window), (!enough).then_some(1));
    }
}

#[test]
fn output_that_was_in_sight_while_the_view_stood_still_is_not_pointed_to() {
    let mut window = Window::of_app(older(1));
    // To the begin, where the older command is.
    let at = view(&window).center();
    window.click_at(at);
    window.frame_with(vec![super::key(egui::Key::Home)]);
    window.pass(1.0);
    window.happens(|app, _| output(app, 1, false, "above\n"));
    // The next scroll takes the new rows in.
    scroll(&mut window, -1.0);
    assert!(window.has_text("above"));
    wheel_back(&mut window);
    assert!(!window.has_text("above"));
    assert_eq!(said(&window), None);
}

/// What was in sight leaves nothing to name behind.
#[test]
fn after_output_that_was_in_sight_a_scroll_dismisses_what_came_at_the_end() {
    let mut window = Window::of_app(older(2));
    let at = view(&window).center();
    window.click_at(at);
    window.frame_with(vec![super::key(egui::Key::Home)]);
    window.pass(1.0);
    window.happens(|app, _| output(app, 1, false, "above\n"));
    scroll(&mut window, -1.0);
    assert!(window.has_text("above"));
    wheel_back(&mut window);
    window.happens(|app, _| {
        output(app, 1, false, "more\n");
        output(app, 2, false, "above too\n");
    });
    window.harness.step();
    assert_eq!(said(&window), Some(2));
    scroll(&mut window, 100.0);
    wheel_back(&mut window);
    assert_eq!(said(&window), None);
}

#[test]
fn the_line_goes_some_seconds_after_its_command_has_ended() {
    let mut window = Window::of_app(older(1));
    window.happens(|app, _| output(app, 1, false, "above\n"));
    window.pass(4.0);
    window.wait(Duration::from_secs(60));
    window.pass(1.0);
    // It runs, and nobody has seen it.
    assert_eq!(said(&window), Some(1));
    window.happens(session_ends_at);
    window.wait(Duration::from_secs(4));
    window.harness.step();
    assert_eq!(said(&window), Some(1));
    window.wait(Duration::from_secs(2));
    window.harness.step();
    assert_eq!(said(&window), None);
}

/// As many as can run write in turn, one in each frame.
#[test]
fn commands_that_write_in_turn_do_not_make_the_line_flicker() {
    let mut window = Window::of_app(older(7));
    let mut told: Vec<(Option<u64>, f64)> = Vec::new();
    for turn in 0..80_u64 {
        window.happens(|app, _| output(app, turn % 7 + 1, false, "x\n"));
        window.harness.step();
        let time = window.harness.ctx.input(|input| input.time);
        let says = said(&window);
        assert!(says.is_some());
        if told.last().is_none_or(|(last, _)| *last != says) {
            // The one whose output came last.
            assert_eq!(says, Some(turn % 7 + 1));
            told.push((says, time));
        }
    }
    assert!(told.len() > 3, "{told:?}");
    let stays = |two: &[(Option<u64>, f64)]| two[1].1 - two[0].1 >= 3.0;
    assert!(told.windows(2).all(stays), "{told:?}");
}

/// Also one that is named when it is about to be too old for that.
#[test]
fn a_line_stands_long_enough_to_be_read() {
    let mut window = Window::of_app(older(2));
    window.happens(|app, now| {
        output(app, 1, false, "above\n");
        session_ends_at(app, now);
    });
    window.wait(Duration::from_millis(4900));
    window.harness.step();
    assert_eq!(said(&window), Some(1));
    for _ in 0..10 {
        window.wait(Duration::from_millis(250));
        window.harness.step();
        assert_eq!(said(&window), Some(1));
    }
    window.wait(Duration::from_secs(1));
    window.pass(1.0);
    assert_eq!(said(&window), None);
}
