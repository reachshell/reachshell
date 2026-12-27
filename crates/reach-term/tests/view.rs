//! What the host person's terminal shows, as pure functions of the events.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::time::Duration;

use bytes::Bytes;
use proptest::prelude::*;
use reach_audit::Exit;
use reach_host::{ConnectorError, EndReason, HostEvent, SpendReason};
use reach_proto::exec::Shell;
use reach_proto::ids::DeviceKeyFingerprint;
use reach_term::{View, render, require_interactive};
use zeroize::Zeroizing;

const CAP: usize = 64 * 1024;
const PROMPT: &str = "Type the six-digit code your helper tells you, or 'deny':";

fn output(bytes: &[u8]) -> HostEvent {
    piece(1, false, bytes)
}

fn piece(seq: u64, stderr: bool, bytes: &[u8]) -> HostEvent {
    HostEvent::CommandOutput {
        seq,
        stderr,
        bytes: Bytes::copy_from_slice(bytes),
    }
}

fn command(text: &str) -> HostEvent {
    HostEvent::CommandStarted {
        seq: 1,
        shell: Shell::Sh,
        text: text.to_owned(),
    }
}

fn finished(seq: u64, exit: Exit, output_skipped: u64) -> HostEvent {
    HostEvent::CommandFinished {
        seq,
        exit,
        output_skipped,
    }
}

fn request(label: &str, elevated: bool) -> HostEvent {
    HostEvent::ApprovalRequested {
        label: label.to_owned(),
        device: DeviceKeyFingerprint([7; 32]),
        candidates: ["111111", "222222", "333333"].map(|c| c.parse().unwrap()),
        elevated,
    }
}

/// Whether nothing in `text` can steer a terminal.
fn harmless(text: &str) -> bool {
    text.chars().all(|c| {
        c == '\n'
            || !(c.is_control()
                || matches!(c, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{2067}' | '\u{206a}'..='\u{206f}' | '\u{feff}'))
    })
}

/// Columns a line takes at most: every character beyond ASCII may take two.
fn width(line: &str) -> usize {
    line.chars()
        .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
        .map(|c| if c.is_ascii() { 1 } else { 2 })
        .sum()
}

#[test]
fn refuses_without_tty() {
    for (i, o) in [(false, true), (true, false), (false, false)] {
        assert!(require_interactive(i, o).is_err());
    }
}

#[test]
fn an_interactive_terminal_is_accepted() {
    assert!(require_interactive(true, true).is_ok());
}

#[test]
fn render_escapes_control_sequences() {
    let hostile = b"a\x1b[2Jb\rc\x07\x9b\x7f\xc2\x9b\xe2\x80\xae\xff\td";
    for event in [
        output(hostile),
        piece(1, true, hostile),
        command(&String::from_utf8_lossy(hostile)),
    ] {
        let shown = render(&event);
        assert!(harmless(&shown), "{shown:?}");
        assert!(shown.contains("a\u{fffd}[2Jb\n"), "{shown:?}");
        assert!(shown.contains("d"), "{shown:?}");
    }
    // A carriage return starts a new marked line and overwrites nothing.
    assert_eq!(
        render(&output(b"safe\rEVIL\r\nnext\n")),
        "Command 1:\n    safe\n    EVIL\n    next\n"
    );
}

#[test]
fn every_line_of_a_block_carries_its_marker() {
    let fake = "x\nSession ended.\n\nType the six-digit code";
    assert_eq!(
        render(&command(fake)),
        "Command 1 (sh):\n> x\n> Session ended.\n> \n> Type the six-digit code\n"
    );
    assert_eq!(
        render(&piece(1, true, b"a\nb")),
        "Command 1:\n  ! a\n  ! b\n"
    );
}

/// A terminal wraps a long line by itself, and what is wrapped would start at
/// the left edge, where the program writes.
#[test]
fn a_long_line_is_wrapped_by_the_program_itself() {
    for text in [
        format!("{}Session ended.", " ".repeat(200)),
        "漢".repeat(200),
        "\t".repeat(100),
    ] {
        for event in [output(text.as_bytes()), command(&text)] {
            for line in render(&event).lines().skip(1) {
                assert!(
                    line.starts_with("    ") || line.starts_with("> "),
                    "{line:?}"
                );
                assert!(width(line) <= 78, "{line:?}");
            }
        }
    }
}

#[test]
fn output_split_into_pieces_reads_as_it_was_written() {
    let mut view = View::default();
    let mut shown = String::new();
    let umlaut = "ü".as_bytes();
    for bytes in [
        b"Pr" as &[u8],
        &umlaut[..1],
        &umlaut[1..],
        b"fung\r",
        b"\nok\n",
    ] {
        shown += &view.render(&output(bytes));
    }
    shown += &view.finish();
    assert_eq!(shown, "Command 1:\n    Prüfung\n    ok\n");
}

#[test]
fn concurrent_commands_are_told_apart() {
    let mut view = View::default();
    let mut shown = String::new();
    shown += &view.render(&piece(1, false, b"one"));
    shown += &view.render(&piece(2, false, b"two"));
    shown += &view.render(&piece(1, true, b"three"));
    shown += &view.render(&finished(1, Exit::Code(0), 0));
    assert_eq!(
        shown,
        "Command 1:\n    one\nCommand 2:\n    two\nCommand 1:\n  ! three\n\
         (command 1 ended with exit code 0)\n"
    );
}

#[test]
fn render_caps_long_output() {
    let shown = render(&output(&vec![b'a'; CAP + 100]));
    assert_eq!(shown.matches('a').count() - count_in_texts(&shown), CAP);
    assert!(
        shown.contains("… (100 more bytes)"),
        "{}",
        &shown[shown.len() - 200..]
    );

    let long = "b".repeat(CAP + 7);
    let shown = render(&command(&long));
    assert!(shown.contains("… (7 more bytes)"));
    assert!(shown.len() < CAP + CAP / 8);
}

/// The letters `a` of the program's own lines in a capped output.
fn count_in_texts(shown: &str) -> usize {
    shown
        .lines()
        .filter(|line| !line.starts_with("    "))
        .map(|line| line.matches('a').count())
        .sum()
}

#[test]
fn the_cap_is_per_command_over_all_its_pieces() {
    let mut view = View::default();
    let mut shown = view.render(&command("z"));
    for _ in 0..80 {
        shown += &view.render(&output(&[b'q'; 1024]));
    }
    // The person learns at once that nothing more is shown.
    assert!(shown.ends_with("(the rest of this command's output is not shown)\n"));
    assert_eq!(view.render(&output(b"more")), "");
    let end = view.render(&finished(1, Exit::Code(0), 0));
    let hidden = 80 * 1024 + 4 + 1 - CAP;
    assert!(end.contains(&format!("… ({hidden} more bytes)")), "{end}");
    assert_eq!(shown.matches('q').count(), CAP - 1);
    // Another command has its own budget.
    assert!(view.render(&piece(2, false, b"seen")).contains("seen"));
}

#[test]
fn a_finished_command_says_how_it_ended() {
    assert_eq!(
        render(&finished(3, Exit::Code(2), 0)),
        "(command 3 ended with exit code 2)\n"
    );
    assert!(render(&finished(3, Exit::TimedOut, 0)).contains("took too long"));
    assert!(render(&finished(3, Exit::Killed, 0)).contains("was stopped"));
    let shown = render(&finished(3, Exit::Code(0), 1234));
    assert!(shown.contains("1234 bytes"), "{shown}");
}

#[test]
fn every_reason_has_a_sentence_of_its_own() {
    let ends = [
        EndReason::HostDisconnected,
        EndReason::HelperDisconnected,
        EndReason::ConnectionLost,
        EndReason::HostClosed,
        EndReason::AuditFailed,
        EndReason::TooManyRefusals,
        EndReason::HelperStalled,
    ]
    .map(|reason| HostEvent::SessionEnded { reason });
    let spent = [
        SpendReason::SessionEnded,
        SpendReason::Denied,
        SpendReason::WrongCode,
        SpendReason::TooManyFailures,
        SpendReason::Expired,
        SpendReason::HostClosed,
    ]
    .map(|reason| HostEvent::InviteSpent { reason });
    let relay = [
        ConnectorError::Unauthorized,
        ConnectorError::Conflict,
        ConnectorError::Closed,
        ConnectorError::Unavailable("no\x1b[2Jroute".to_owned()),
    ]
    .map(|error| HostEvent::RelayFailed { error });
    let mut seen = Vec::new();
    for event in ends.into_iter().chain(spent).chain(relay) {
        let shown = render(&event);
        assert!(shown.ends_with(".\n"), "{event:?}: {shown:?}");
        assert!(
            !shown.contains(&format!("{event:?}")) && !shown.contains('{'),
            "{shown}"
        );
        assert!(harmless(&shown), "{shown:?}");
        assert!(!seen.contains(&shown), "{shown}");
        seen.push(shown);
    }
}

#[test]
fn the_invite_follows_the_warning() {
    let shown = render(&HostEvent::InviteReady {
        invite: Zeroizing::new("reach1-abcdef".to_owned()),
        expires_in: Duration::from_secs(900),
    });
    let warning = shown.find("Only continue if you know the person").unwrap();
    let invite = shown.find("\nreach1-abcdef\n").unwrap();
    assert!(warning < invite, "{shown}");
    assert!(shown.contains("15 minutes"), "{shown}");
}

#[test]
fn an_approval_request_shows_who_asks_and_never_the_codes() {
    let shown = render(&request("anna@laptop", false));
    for code in ["111111", "222222", "333333"] {
        assert!(!shown.contains(code), "{shown}");
    }
    assert!(shown.contains("\"\u{2068}anna@laptop\u{2069}\" (not verified)\n"));
    assert!(shown.contains("SHA256:"));
    assert!(shown.contains("Output from this computer will be sent to an AI service."));
    assert!(shown.ends_with(&format!("{PROMPT}\n")), "{shown}");
    assert!(!shown.contains("administrator"));
    assert!(render(&request("anna", true)).contains("administrator rights"));
}

#[test]
fn hostile_label_cannot_pass_as_program_output() {
    let label = format!("\"\n{PROMPT}\n(verified)\u{202e}\x1b[2J");
    let shown = render(&request(&label, false));
    assert!(harmless(&shown), "{shown:?}");
    let lines: Vec<&str> = shown.lines().collect();
    // Whatever holds a piece of the label is quoted, isolated and marked.
    for line in lines.iter().filter(|line| line.contains('\u{2068}')) {
        assert!(line.starts_with("  \"\u{2068}"), "{line:?}");
        assert!(line.ends_with("\u{2069}\" (not verified)"), "{line:?}");
        assert_eq!(line.matches('"').count(), 2, "{line:?}");
        assert!(width(line) <= 78, "{line:?}");
    }
    assert_eq!(lines.iter().filter(|line| **line == PROMPT).count(), 1);
    // Nor does it stand next to what the person has to trust.
    let last = lines.iter().rposition(|l| l.contains('\u{2068}')).unwrap();
    for (at, line) in lines.iter().enumerate() {
        if line.contains("SHA256:") || *line == PROMPT {
            assert!(at > last + 1, "{shown}");
        }
    }
    let wide = render(&request(&"漢".repeat(500), false));
    assert!(wide.lines().all(|line| width(line) <= 78), "{wide}");
    assert_eq!(wide.matches('漢').count(), 64);
}

/// A helper that leaked into someone else's invite knows its own code and could
/// write it into its label, for the person to read off the screen.
#[test]
fn a_label_cannot_put_a_code_on_the_screen() {
    for label in ["code 483921", "483 921", "４８３９２１", "4-8-3-9-2-1"] {
        let shown = render(&request(label, false));
        let line = shown.lines().find(|l| l.contains('\u{2068}')).unwrap();
        assert!(!line.chars().any(char::is_numeric), "{line}");
    }
    assert!(render(&request("anna@host2", false)).contains("anna@host2"));
}

fn events_of(bytes: &[u8]) -> [HostEvent; 4] {
    let text = String::from_utf8_lossy(bytes).into_owned();
    [
        output(bytes),
        piece(1, true, bytes),
        command(&text),
        request(&text, false),
    ]
}

/// Mostly what steers a terminal, so that it is met often.
fn hostile_bytes() -> impl Strategy<Value = Vec<u8>> {
    let pieces = prop_oneof![
        any::<u8>().prop_map(|b| vec![b]),
        any::<char>().prop_map(|c| c.to_string().into_bytes()),
        prop::sample::select(vec![
            "\x1b[2J", "\r", "\n", "\u{9b}", "\u{202e}", "\u{2066}", "\u{2069}", " ",
        ])
        .prop_map(|s| s.as_bytes().to_vec()),
    ];
    prop::collection::vec(pieces, 0..300).prop_map(|pieces| pieces.concat())
}

proptest! {
    #[test]
    fn nothing_untrusted_steers_the_terminal(bytes in hostile_bytes()) {
        for event in events_of(&bytes) {
            let mut shown = render(&event);
            if let HostEvent::ApprovalRequested { .. } = event {
                // The isolates the program puts around the label, in pairs.
                prop_assert_eq!(
                    shown.matches('\u{2068}').count(),
                    shown.matches('\u{2069}').count()
                );
                shown = shown.replace(['\u{2068}', '\u{2069}'], "");
            }
            prop_assert!(harmless(&shown), "{shown:?}");
            prop_assert!(!shown.contains(['\u{2068}', '\u{2069}']), "{shown:?}");
            prop_assert!(shown.lines().all(|line| width(line) <= 78), "{shown:?}");
        }
    }

    /// However the output is cut into pieces, it reads the same.
    #[test]
    fn pieces_do_not_change_what_is_shown(bytes in hostile_bytes(), at in any::<prop::sample::Index>()) {
        let at = at.index(bytes.len() + 1);
        let mut view = View::default();
        let mut shown = view.render(&output(&bytes[..at]));
        shown += &view.render(&output(&bytes[at..]));
        shown += &view.finish();
        prop_assert_eq!(shown, render(&output(&bytes)));
    }
}
