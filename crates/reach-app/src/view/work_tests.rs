//! The work view: records of a helper's log as rows, and what a log that promises
//! nothing can make of them.

use reach_audit::{OutputDigest, Record};
use reach_proto::limits::{AUDIT_OUTPUT_CAP, MAX_TRANSFER_PATH_LEN};

use super::input::{MOST_OF_A_SHORT_ONE, NotOfASession, inputs_of};
use super::tests::{draw, worst_text};
use super::*;
use crate::model::tests::secs;

/// The view of a helper over these records, whose times are milliseconds from
/// `start` on.
fn work(start: Instant, records: &[(u64, Record)]) -> View {
    let mut view = View::new(&[], Side::Helper, start);
    take(&mut view, start, records);
    view
}

fn take(view: &mut View, start: Instant, records: &[(u64, Record)]) {
    let mut inputs = Vec::new();
    let at = |ms| start + Duration::from_millis(ms);
    for record in records {
        view.set_time(at(record.0));
        let told = inputs_of(record, at, &mut inputs);
        told.expect("a record of a session process");
        for input in inputs.drain(..) {
            view.take(&input);
        }
    }
}

fn work_drawn(view: &View) -> Vec<String> {
    let rows = view.copy_rows(0..usize::MAX);
    assert_eq!(rows.len(), view.rows());
    rows.iter().map(draw).collect()
}

/// What the work view shows after these records, all of one moment.
fn work_after(records: impl IntoIterator<Item = Record>) -> Vec<String> {
    let records: Vec<_> = records.into_iter().map(|record| (0, record)).collect();
    work_drawn(&work(Instant::now(), &records))
}

fn began(seq: u64, text: impl Into<String>) -> Record {
    Record::CommandStarted {
        seq,
        shell: "bash".into(),
        text: text.into(),
        text_sha256: "ab12".into(),
    }
}

/// As the log keeps what a command wrote.
fn kept(bytes: &[u8]) -> String {
    let mut digest = OutputDigest::new();
    digest.update(bytes);
    digest.finish().1
}

fn ended(seq: u64, stdout: &[u8], stderr: &[u8], truncated: bool) -> Record {
    Record::CommandFinished {
        seq,
        exit: Exit::Code(3),
        stdout_sha256: "ab12".into(),
        stderr_sha256: "ab12".into(),
        stdout: kept(stdout),
        stderr: kept(stderr),
        truncated,
    }
}

fn file(seq: u64, direction: Direction, path: impl Into<String>) -> Record {
    Record::TransferStarted {
        seq,
        direction,
        path: path.into(),
        force: true,
    }
}

fn file_ended(seq: u64, result: TransferResult) -> Record {
    Record::TransferFinished {
        seq,
        result,
        size: 2_202_010,
        sha256: "ab12".into(),
    }
}

/// Against the table "What is shown" of the design.
#[test]
fn a_log_record_becomes_the_rows_of_the_table() {
    let opened = Record::SessionOpened {
        side: reach_audit::Side::Helper,
        session_id: "00".into(),
        host_key: "key".into(),
        device_key: "key".into(),
        helper_label: "Dana".into(),
        verification_code: "123456".into(),
        relay: "wss://relay.example".into(),
        elevated: None,
        version: "0".into(),
    };
    let closed = Record::SessionClosed { reason: "r".into() };
    assert_eq!(work_after([opened, closed]), [""; 0]);

    // It runs, for as long as the record is old, and then has ended.
    let start = Instant::now();
    let mut view = work(start, &[(1000, began(4, "one\ntwo"))]);
    view.set_time(start + Duration::from_millis(4900));
    assert_eq!(
        work_drawn(&view),
        [
            "# #4 · bash",
            "> one",
            "> two",
            "# Output appears when a command has ended.",
            "# running for 3 s …"
        ]
    );
    take(&mut view, start, &[(5400, ended(4, b"out\n", b"", false))]);
    assert_eq!(
        work_drawn(&view),
        [
            "# #4 · bash",
            "> one",
            "> two",
            "  out",
            "# ended with code 3 · 4.4 s"
        ]
    );

    // The size is not in the first record. A hash is not in the table.
    let done = || TransferResult::Done;
    assert_eq!(
        work_after([
            file(1, Direction::ToHost, "/a"),
            file_ended(1, done()),
            file(2, Direction::FromHost, "/b"),
            file_ended(2, done()),
            file(3, Direction::ToHost, "/c"),
            file_ended(3, TransferResult::Replaced),
            file(4, Direction::FromHost, "/d"),
            file_ended(4, TransferResult::Failed(Failure::Stalled)),
            file(5, Direction::ToHost, "/e"),
            Record::InfoSent { seq: 6 },
        ]),
        [
            "# #1 · File to the other computer",
            "> /a",
            "# transferred, 2.1 MiB",
            "# #2 · File from the other computer",
            "> /b",
            "# transferred, 2.1 MiB",
            "# #3 · File to the other computer",
            "> /c",
            "# transferred, 2.1 MiB",
            "# replaced the file that was there",
            "# #4 · File from the other computer",
            "> /d",
            "# failed: nothing moved for 60 seconds",
            "# #5 · File to the other computer",
            "> /e",
            "# Your agent asked what kind of computer the other one is.",
        ]
    );
}

/// The sentences about a long text ask a host person to read it to the end.
#[test]
fn a_long_command_is_not_announced_to_the_helper() {
    let shown = work_after([began(1, "x\n".repeat(LONG_COMMAND))]);
    assert_eq!(shown.len(), 1 + LONG_COMMAND + 2);
    assert_eq!(shown[0], "# #1 · bash");
}

/// The program's sentences with the numbers of their entries, without texts.
fn said(view: &View) -> Vec<String> {
    let mut drawn = work_drawn(view);
    drawn.retain(|row| row.starts_with('#'));
    drawn
}

const REST: &str = "# The rest of this command is not shown, because many run at once.";

#[test]
fn the_ninth_running_command_keeps_one_row_and_says_so() {
    assert_eq!((WORK_RUNNING_FULL, WORK_RUNNING_KEPT), (8, 32));
    let start = Instant::now();
    let many = |seqs: std::ops::RangeInclusive<u64>| -> Vec<_> {
        seqs.map(|seq| (0, began(seq, "one\ntwo"))).collect()
    };
    let mut view = work(start, &many(1..=8));
    assert!(!said(&view).contains(&REST.to_owned()));
    // A row is cut where every row is, and here nothing stands for its rest.
    let long = "\u{1f600}".repeat(MAX_ROW_CHARS + 1);
    take(
        &mut view,
        start,
        &[(0, began(9, "one\ntwo")), (0, began(10, long))],
    );
    let drawn = work_drawn(&view);
    assert_eq!(drawn[7 * 5 + 1..7 * 5 + 3], ["> one", "> two"]);
    assert_eq!(
        drawn[8 * 5..],
        [
            "# #9 · bash",
            "> one",
            REST,
            "# running for 0 s …",
            "# #10 · bash",
            &format!("> {}", "\u{1f600}".repeat(MAX_ROW_CHARS)),
            REST,
            "# running for 0 s …",
        ]
    );
    // With a place free again, the next one is whole.
    let ends = [1, 2, 3].map(|seq| (0, ended(seq, b"", b"", false)));
    take(&mut view, start, &ends);
    take(&mut view, start, &[(0, began(11, "one\ntwo"))]);
    assert!(work_drawn(&view).ends_with(&[
        "# #11 · bash".into(),
        "> one".into(),
        "> two".into(),
        "# Output appears when a command has ended.".into(),
        "# running for 0 s …".into(),
    ]));
}

/// Cut, it would read as another path.
#[test]
fn a_path_is_whole_in_every_place_and_no_sentence_speaks_of_its_rest() {
    let path = |seq: u64| format!("{seq:04}{}", "x".repeat(MAX_TRANSFER_PATH_LEN - 4));
    let start = Instant::now();
    let both = [Direction::ToHost, Direction::FromHost].into_iter().cycle();
    let files = (1..=32).zip(both);
    let records: Vec<_> = files
        .map(|(seq, way)| (0, file(seq, way, path(seq))))
        .collect();
    let view = work(start, &records);
    let mut read = Vec::new();
    for row in work_drawn(&view) {
        assert!(!row.contains("not shown"), "{row}");
        match row.split_at(2) {
            ("> ", text) => read.push(text.to_owned()),
            ("+ ", text) => read.last_mut().unwrap().push_str(text),
            _ => {}
        }
    }
    assert_eq!(read, (1..=32).map(path).collect::<Vec<_>>());
}

#[test]
fn beyond_thirty_two_running_commands_are_counted_and_their_ends_ignored() {
    let start = Instant::now();
    let records: Vec<_> = (1..=32).map(|seq| (0, began(seq, "a"))).collect();
    let mut view = work(start, &records);
    assert_eq!(view.not_kept(), 0);
    assert!(said(&view)[0].starts_with("# #1 "));
    let kept_bytes = view.kept_bytes();
    let more = [
        (0, began(33, "b")),
        (0, file(34, Direction::ToHost, "/b")),
        (0, ended(33, b"of b", b"", true)),
        (0, file_ended(34, TransferResult::Done)),
    ];
    take(&mut view, start, &more);
    assert_eq!(view.not_kept(), 2);
    assert_eq!(view.kept_bytes(), kept_bytes);
    let drawn = work_drawn(&view);
    assert_eq!(
        drawn[..2],
        [
            "# Not shown, because too many ran at once: 2. They are in the log.",
            "# #1 · bash"
        ]
    );
    let heads = drawn.iter().filter(|row| row.ends_with(" · bash"));
    assert_eq!(heads.count(), 32);
    assert!(!drawn.contains(&"  of b".to_owned()));
    // The count stays when there is room again.
    take(
        &mut view,
        start,
        &[(0, ended(1, b"", b"", false)), (0, began(35, "c"))],
    );
    assert_eq!(view.not_kept(), 2);
    assert!(said(&view).iter().any(|row| row.starts_with("# #35 ")));
}

/// The row about what is not kept and the one about what was dropped are both
/// new above what the person reads.
#[test]
fn what_is_read_stays_in_sight_when_more_runs_than_is_kept() {
    let start = Instant::now();
    let mut records = vec![(0, began(0, "a")), (0, ended(0, b"", b"", false))];
    records.extend((1..=32).map(|seq| (0, began(seq, "a"))));
    let mut view = work(start, &records);
    let at = |view: &View| view.copy_rows(view.top().unwrap()..usize::MAX)[0].id;
    let id = view.copy_rows(20..21)[0].id;
    view.stand_still(Some(id));
    take(&mut view, start, &[(0, began(33, "b"))]);
    assert_eq!((view.top(), at(&view)), (Some(21), id));
    take(&mut view, start, &[(0, began(34, "b"))]);
    assert_eq!((view.top(), at(&view)), (Some(21), id));
    // Found again by its name, and so is the row that says it.
    view.stand_still(Some(id));
    assert_eq!((view.top(), at(&view)), (Some(21), id));
    let said = view.copy_rows(0..1)[0].id;
    view.stand_still(Some(said));
    assert_eq!((view.top(), at(&view)), (Some(0), said));
    // The entry that has ended goes, and the row that says so is above it.
    view.most_kept = 0;
    view.make_room();
    assert_eq!(view.dropped_entries(), 1);
    assert_eq!((view.top(), at(&view)), (Some(1), said));
    view.stand_still(Some(said));
    assert_eq!((view.top(), at(&view)), (Some(1), said));
    assert_eq!(work_drawn(&view).len(), view.rows());
}

#[test]
fn a_short_entry_that_ends_shows_its_end_and_no_more_of_its_text() {
    let start = Instant::now();
    let mut records: Vec<_> = (1..=9).map(|seq| (0, began(seq, "one\ntwo"))).collect();
    records.push((1500, ended(9, b"out", b"err", false)));
    let view = work(start, &records);
    assert_eq!(
        work_drawn(&view)[8 * 5..],
        ["# #9 · bash", "> one", REST, "# ended with code 3 · 1.5 s"]
    );
    assert_eq!(view.newest_output(), []);
}

#[test]
fn error_output_stands_under_its_heading_after_standard_output() {
    let run = |stdout: &[u8], stderr: &[u8], cut| {
        let shown = work_after([began(1, "a"), ended(1, stdout, stderr, cut)]);
        shown[2..shown.len() - 1].to_vec()
    };
    let heading = "# Error output";
    assert_eq!(run(b"out\n", b"err", false), ["  out", heading, "! err"]);
    assert_eq!(run(b"", b"err", false), [heading, "! err"]);
    assert_eq!(run(b"out", b"", false), ["  out"]);
    // Nothing of it is a row, so nothing stands under a heading.
    assert_eq!(run(b"out", b"\r", false), ["  out"]);
    // A character that the log cut in two is of its own stream.
    assert_eq!(
        run(b"o\xe2\x82", b"e\xe2", true),
        [
            "  o\u{fffd}",
            heading,
            "! e\u{fffd}",
            "# The log does not have all of this output."
        ]
    );
    // The bound of the live view, for both streams together.
    let shown = run(&vec![b'x'; OUTPUT_SHOWN - 1], b"yz", false);
    assert_eq!(
        shown[shown.len() - 4..],
        [
            heading,
            "! y",
            "# the rest of its output is not shown here",
            "# further bytes of output that are not shown: 1"
        ]
    );
}

/// The window scrolls to it by this row, and it is new by when it came and not
/// by when the log was read.
#[test]
fn the_newest_output_of_a_log_is_its_last_row() {
    let start = Instant::now();
    let records = [(0, began(1, "a")), (0, ended(1, b"b\nc", b"d\ne", false))];
    let mut view = work(start, &records);
    let told = view.newest_output();
    let rows = view.copy_rows(0..usize::MAX);
    let row = rows.iter().find(|row| row.id == told[0].row).unwrap();
    assert_eq!(draw(row), "! e");
    // Without a row of standard error there is no heading above this one.
    let records = [(0, began(1, "a")), (0, ended(1, b"b\nc", b"\r", false))];
    let quiet = work(start, &records);
    let rows = quiet.copy_rows(0..usize::MAX);
    let row = rows
        .iter()
        .find(|row| row.id == quiet.newest_output()[0].row);
    assert_eq!(draw(row.unwrap()), "  c");
    // Read a minute later.
    let mut late = Vec::new();
    for record in &records {
        inputs_of(record, |_| start, &mut late).unwrap();
    }
    view = View::new(&[], Side::Helper, start + secs(60));
    late.iter().for_each(|input| view.take(input));
    assert_eq!(view.newest_output(), []);
}

#[test]
fn everything_out_of_a_log_is_shown_text() {
    let foreign = "a\u{202e}b\u{1b}[2J";
    let bytes = foreign.as_bytes();
    let shown = work_after([
        began(1, foreign),
        ended(1, bytes, bytes, false),
        file(2, Direction::FromHost, foreign),
    ]);
    let clean = "a\u{fffd}b\u{fffd}[2J";
    assert_eq!(shown[1], format!("> {clean}"));
    assert_eq!(shown[2], format!("  {clean}"));
    assert_eq!(shown[4], format!("! {clean}"));
    assert_eq!(shown[7], format!("> {clean}"));
    assert!(!shown.concat().contains(['\u{202e}', '\u{1b}']));
}

/// Whether a record gives inputs. If it gives none, it leaves those before it.
fn is_of_a_session(record: &Record) -> bool {
    let at = Instant::now();
    let record = &(0, record.clone());
    let mut out = vec![ViewInput::InfoSent { at }];
    let told = inputs_of(record, |_| at, &mut out);
    assert_eq!(told.is_ok(), out.len() > 1);
    assert!(told.is_ok() || told == Err(NotOfASession));
    told.is_ok()
}

#[test]
fn a_record_no_session_process_writes_gives_no_input() {
    // By bytes, not characters.
    for c in ["x", "é"] {
        let text = |bytes: usize| c.repeat(bytes / c.len());
        assert!(is_of_a_session(&began(1, text(MAX_COMMAND_LEN))));
        assert!(!is_of_a_session(&began(1, text(MAX_COMMAND_LEN) + "x")));
        for way in [Direction::ToHost, Direction::FromHost] {
            let path = text(MAX_TRANSFER_PATH_LEN);
            assert!(is_of_a_session(&file(1, way, path.as_str())));
            assert!(!is_of_a_session(&file(1, way, path + "x")));
        }
    }
    let with = |name: &str| {
        let mut record = began(1, "a");
        if let Record::CommandStarted { shell, .. } = &mut record {
            *shell = name.into();
        }
        record
    };
    for name in ["sh", "bash", "pwsh", "powershell", "cmd"] {
        assert!(is_of_a_session(&with(name)));
    }
    for name in ["fish2", "", "Bash", "bash "] {
        assert!(!is_of_a_session(&with(name)), "{name}");
    }
}

#[test]
fn output_that_does_not_decode_or_is_too_long_gives_no_input() {
    let whole = BASE64_OF_THE_CAP.repeat(AUDIT_OUTPUT_CAP / 3) + "eA==";
    let over = BASE64_OF_THE_CAP.repeat(AUDIT_OUTPUT_CAP / 3) + "eHg=";
    let with = |out: &str, err: &str| Record::CommandFinished {
        seq: 1,
        exit: Exit::Killed,
        stdout_sha256: String::new(),
        stderr_sha256: String::new(),
        stdout: out.into(),
        stderr: err.into(),
        truncated: true,
    };
    assert!(is_of_a_session(&with(&whole, &whole)));
    for bad in ["%%%", &over] {
        assert!(!is_of_a_session(&with(bad, "")));
        assert!(!is_of_a_session(&with("", bad)));
    }
}

/// Three bytes `x`; the cap is one more than a multiple of three.
const BASE64_OF_THE_CAP: &str = "eHh4";

/// The most a log can make it keep at once: each place with the dearest text,
/// and what ends beside them. The bound holds by what may run, not by luck.
#[test]
fn the_dearest_log_stays_within_the_bound_and_nothing_that_runs_goes() {
    let start = Instant::now();
    let mut view = View::new(&[], Side::Helper, start);
    for seq in 1..=40 {
        take(&mut view, start, &[(0, began(seq, worst_text()))]);
        assert!(view.kept_bytes() <= VIEW_KEPT_BYTES, "{seq}");
    }
    assert_eq!((view.running.len(), view.not_kept()), (32, 8));
    assert_eq!(view.dropped_entries(), 0);
    for entry in view.entries.values().take(8) {
        assert_eq!(entry.body.rows.len(), MAX_COMMAND_LEN);
    }
    for entry in view.entries.values().skip(8) {
        assert_eq!(entry.body.rows.len(), 1);
        assert!(entry.cost() <= MOST_OF_A_SHORT_ONE);
    }
    let paths = (0..32).map(|seq| {
        let path = "\n".repeat(MAX_TRANSFER_PATH_LEN);
        (0, file(seq, Direction::ToHost, path))
    });
    let view = work(start, &paths.collect::<Vec<_>>());
    for entry in view.entries.values() {
        assert!(entry.cost() <= MOST_OF_A_SHORT_ONE, "{}", entry.cost());
    }
}
