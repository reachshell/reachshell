//! Lining up the two logs of one session. Every log here is written by the
//! writer and verified before it is compared.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;

use data_encoding::{BASE64, BASE64_NOPAD, HEXLOWER};
use reach_audit::{
    AuditWriter, CompareError, Comparison, Difference, Exit, Note, Record, Side, TransferResult,
    Verified, check_opening, compare, verify,
};
use reach_proto::ids::{DeviceKeyFingerprint, HostKeyFingerprint};
use reach_proto::transfer::{Direction, Failure};
use sha2::{Digest, Sha256};

use Difference as D;
use Direction::{FromHost, ToHost};
use TransferResult::{Done, Failed, Replaced};

/// The most a helper sends of a file before the host has said anything.
const UNACKNOWLEDGED: u64 = 1024 * 1024;

fn sha(bytes: &[u8]) -> String {
    HEXLOWER.encode(&Sha256::digest(bytes))
}

fn opened(side: Side) -> Record {
    let host = side == Side::Host;
    Record::SessionOpened {
        side,
        session_id: "00112233445566778899aabbccddeeff".into(),
        host_key: HostKeyFingerprint([0xa5; 32]).to_string(),
        device_key: DeviceKeyFingerprint([0x5a; 32]).to_string(),
        // Sanitised, elevated and of another version on the host's side.
        helper_label: if host { "anna?" } else { "anna\u{7}" }.into(),
        verification_code: "123456".into(),
        relay: "wss://relay.example".into(),
        elevated: host.then_some(true),
        version: if host { "0.2.0" } else { "0.1.0" }.into(),
    }
}

/// How builds wrote a fingerprint before it had letters only.
fn former(digest: [u8; 32]) -> String {
    format!("SHA256:{}", BASE64_NOPAD.encode(&digest))
}

/// What comparing finds if the host's log names these keys and the helper's the
/// usual ones, and the other way round, which has to be the same.
fn with_keys(host_key: &str, device_key: &str) -> Vec<Difference> {
    let named = |side: Side| {
        let mut record = opened(side);
        if let Record::SessionOpened {
            host_key: host,
            device_key: device,
            ..
        } = &mut record
        {
            *host = host_key.to_owned();
            *device = device_key.to_owned();
        }
        log(&[record, closed("over")])
    };
    let usual = |side: Side| log(&[opened(side), closed("over")]);
    let found = compare(&usual(Side::Helper), &named(Side::Host)).unwrap();
    let turned = compare(&named(Side::Helper), &usual(Side::Host)).unwrap();
    assert_eq!(found, turned);
    found.differences
}

/// One side can be of a build from before the letters, and a log is kept for long.
#[test]
fn the_former_form_of_a_fingerprint_names_the_same_key() {
    let (host, device) = ([0xa5; 32], [0x5a; 32]);
    let now = HostKeyFingerprint(host).to_string();
    assert_eq!(with_keys(&former(host), &former(device)), []);
    assert_eq!(with_keys(&now, &former(device)), []);
    // Both logs from before.
    let old = |side: Side| {
        let mut record = opened(side);
        if let Record::SessionOpened {
            host_key,
            device_key,
            ..
        } = &mut record
        {
            *host_key = former(host);
            *device_key = former(device);
        }
        log(&[record, closed("over")])
    };
    let found = compare(&old(Side::Helper), &old(Side::Host)).unwrap();
    assert_eq!(found.differences, []);
}

#[test]
fn another_key_is_a_difference_in_either_form() {
    let (host, device) = ([0xa5; 32], [0x5a; 32]);
    let mut other = device;
    other[31] ^= 1;
    let now = HostKeyFingerprint(host).to_string();
    for device in [
        former(other),
        DeviceKeyFingerprint(other).to_string(),
        // No fingerprint at all.
        former(device)[..49].to_owned(),
        String::new(),
    ] {
        assert_eq!(with_keys(&now, &device), [D::Keys], "{device}");
        assert_eq!(with_keys(&former(host), &device), [D::Keys], "{device}");
    }
    // The two keys in each other's place.
    assert_eq!(with_keys(&former(device), &former(host)), [D::Keys]);
}

/// What is no fingerprint is compared as the text it is.
#[test]
fn keys_that_cannot_be_read_are_compared_as_text() {
    let named = |side: Side, key: &str| {
        let mut record = opened(side);
        if let Record::SessionOpened { host_key, .. } = &mut record {
            *host_key = key.to_owned();
        }
        log(&[record, closed("over")])
    };
    let compared = |one: &str, other: &str| {
        let found = compare(&named(Side::Helper, one), &named(Side::Host, other));
        found.unwrap().differences
    };
    assert_eq!(compared("SHA256:host", "SHA256:host"), []);
    assert_eq!(compared("SHA256:host", "SHA256:hosT"), [D::Keys]);
}

fn closed(reason: &str) -> Record {
    Record::SessionClosed {
        reason: reason.into(),
    }
}

fn command_in(shell: &str, seq: u64, text: &str) -> Record {
    Record::CommandStarted {
        seq,
        shell: shell.into(),
        text: text.into(),
        text_sha256: sha(text.as_bytes()),
    }
}

fn command(seq: u64) -> Record {
    command_in("sh", seq, "id")
}

fn ended(seq: u64, exit: Exit, stdout: &str, stderr: &str) -> Record {
    Record::CommandFinished {
        seq,
        exit,
        stdout_sha256: sha(stdout.as_bytes()),
        stderr_sha256: sha(stderr.as_bytes()),
        stdout: BASE64.encode(stdout.as_bytes()),
        stderr: BASE64.encode(stderr.as_bytes()),
        truncated: false,
    }
}

fn transfer_to(direction: Direction, path: &str, force: bool) -> Record {
    Record::TransferStarted {
        seq: 1,
        direction,
        path: path.into(),
        force,
    }
}

fn transfer(direction: Direction) -> Record {
    transfer_to(direction, "/tmp/file", false)
}

fn moved(result: TransferResult, size: u64, content: &str) -> Record {
    Record::TransferFinished {
        seq: 1,
        result,
        size,
        sha256: sha(content.as_bytes()),
    }
}

fn file(result: TransferResult) -> Record {
    moved(result, 4, "file")
}

fn log(records: &[Record]) -> Verified {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    write(&path, records);
    verify(&path).unwrap()
}

fn write(path: &Path, records: &[Record]) {
    let mut writer = AuditWriter::create(path).unwrap();
    for (at, record) in records.iter().enumerate() {
        writer.append(1_000 + at as u64, record).unwrap();
    }
}

fn whole(side: Side, records: &[Record]) -> Verified {
    let reason = format!("{side:?}");
    let mut all = vec![opened(side)];
    all.extend_from_slice(records);
    all.push(closed(&reason));
    log(&all)
}

/// Compares closed logs with these records between opening and end, in both
/// orders, which has to give the same.
fn compared(helper: &[Record], host: &[Record]) -> Comparison {
    let (helper, host) = (whole(Side::Helper, helper), whole(Side::Host, host));
    let found = compare(&helper, &host).unwrap();
    assert_eq!(compare(&host, &helper).unwrap(), found);
    found
}

#[track_caller]
fn differ(helper: &[Record], host: &[Record], difference: Difference) {
    let found = compared(helper, host);
    assert_eq!(found.differences, [difference], "{helper:?}\n{host:?}");
}

#[track_caller]
fn noted(helper: &[Record], host: &[Record], note: Note) {
    let found = compared(helper, host);
    assert_eq!(found.differences, [], "{helper:?}\n{host:?}");
    assert_eq!(found.notes, [note], "{helper:?}\n{host:?}");
}

#[track_caller]
fn agree(helper: &[Record], host: &[Record]) {
    let found = compared(helper, host);
    assert_eq!(found.differences, [], "{helper:?}\n{host:?}");
    assert_eq!(found.notes, [], "{helper:?}\n{host:?}");
}

const ONLY_HELPER: Difference = D::OnlyOn {
    side: Side::Helper,
    seq: 1,
};
const ONLY_HOST: Difference = D::OnlyOn {
    side: Side::Host,
    seq: 1,
};
const CUT_SHORT: Note = Note::CutShort { seq: 1 };
const REFUSED: Note = Note::RefusedBeforeText { seq: 1 };

#[test]
fn two_honest_logs_agree() {
    let push = |seq| Record::TransferStarted {
        seq,
        direction: ToHost,
        path: "a".into(),
        force: true,
    };
    let pushed = |seq| Record::TransferFinished {
        seq,
        result: Replaced,
        size: 1,
        sha256: sha(b"x"),
    };
    let helper = [
        command_in("default", 1, "id"),
        command_in("bash", 2, "false"),
        ended(2, Exit::Code(1), "", "no"),
        ended(1, Exit::Code(0), "me", ""),
        push(3),
        pushed(3),
        Record::InfoSent { seq: 4 },
    ];
    // Another order, and the shell that "default" was.
    let host = [
        command_in("bash", 2, "false"),
        command_in("sh", 1, "id"),
        ended(1, Exit::Code(0), "me", ""),
        push(3),
        ended(2, Exit::Code(1), "", "no"),
        Record::InfoSent { seq: 4 },
        pushed(3),
    ];
    agree(&helper, &host);
}

#[test]
fn a_changed_command_text_is_a_difference() {
    let differs = D::Text { seq: 1 };
    let end = ended(1, Exit::Code(0), "", "");
    let honest = [command(1), end.clone()];
    differ(
        &honest,
        &[command_in("sh", 1, "ls"), end.clone()],
        differs.clone(),
    );
    // The text changed and its hash not, and the other way round.
    for (text, hashed) in [("ls", "id"), ("id", "ls")] {
        let changed = Record::CommandStarted {
            seq: 1,
            shell: "sh".into(),
            text: text.into(),
            text_sha256: sha(hashed.as_bytes()),
        };
        differ(&honest, &[changed, end.clone()], differs.clone());
    }
}

#[test]
fn another_shell_than_the_one_named_is_a_difference() {
    let end = ended(1, Exit::Code(0), "", "");
    let host = [command_in("bash", 1, "id"), end.clone()];
    differ(
        &[command_in("sh", 1, "id"), end.clone()],
        &host,
        D::Shell { seq: 1 },
    );
    agree(&[command_in("default", 1, "id"), end], &host);
}

#[test]
fn a_changed_output_is_a_difference() {
    let honest = [command(1), ended(1, Exit::Code(0), "out", "err")];
    for (stdout, stderr, is_stderr) in [("other", "err", false), ("out", "other", true)] {
        let differs = D::Output {
            seq: 1,
            stderr: is_stderr,
        };
        let host = [command(1), ended(1, Exit::Code(0), stdout, stderr)];
        differ(&honest, &host, differs.clone());
        // What is kept of the output was changed and its hash not.
        let kept = Record::CommandFinished {
            seq: 1,
            exit: Exit::Code(0),
            stdout_sha256: sha(b"out"),
            stderr_sha256: sha(b"err"),
            stdout: BASE64.encode(stdout.as_bytes()),
            stderr: BASE64.encode(stderr.as_bytes()),
            truncated: false,
        };
        differ(&honest, &[command(1), kept], differs);
    }
}

#[test]
fn a_command_missing_on_the_helper_side_is_a_difference() {
    differ(
        &[],
        &[command(1), ended(1, Exit::Killed, "", "")],
        ONLY_HOST,
    );
    differ(&[], &[command(1)], ONLY_HOST);
    differ(
        &[],
        &[transfer(FromHost), file(Failed(Failure::Io))],
        ONLY_HOST,
    );
    differ(&[], &[Record::InfoSent { seq: 1 }], ONLY_HOST);
}

#[test]
fn a_command_the_host_never_had_and_the_helper_saw_refused_is_a_note() {
    let refusal = "reachshell: too many commands at once\n";
    for exit in [Exit::Code(125), Exit::Killed] {
        for stderr in ["", refusal] {
            noted(
                &[command(1), ended(1, exit.clone(), "", stderr)],
                &[],
                REFUSED,
            );
        }
    }
}

#[test]
fn a_command_that_the_host_had_begun_cannot_be_missing_from_its_log() {
    for exit in [Exit::Code(0), Exit::Code(124), Exit::TimedOut] {
        differ(&[command(1), ended(1, exit, "", "")], &[], ONLY_HELPER);
    }
    let refusal = "reachshell: too many commands at once\n";
    for (stdout, stderr) in [
        ("x", ""),
        ("x", refusal),
        ("", "sh: not found\n"),
        ("", "reachshell: one\nreachshell: two\n"),
        ("", "reachshell: no end of the line"),
        ("", &format!("reachshell: {}\n", "x".repeat(300))),
    ] {
        differ(
            &[command(1), ended(1, Exit::Killed, stdout, stderr)],
            &[],
            ONLY_HELPER,
        );
    }
    // A refusal is kept beside the hash of something else, or was cut.
    for (hashed, truncated) in [("other", false), (refusal, true)] {
        let end = Record::CommandFinished {
            seq: 1,
            exit: Exit::Killed,
            stdout_sha256: sha(b""),
            stderr_sha256: sha(hashed.as_bytes()),
            stdout: String::new(),
            stderr: BASE64.encode(refusal.as_bytes()),
            truncated,
        };
        differ(&[command(1), end], &[], ONLY_HELPER);
    }
}

#[test]
fn a_killed_command_with_different_output_is_a_note_not_a_difference() {
    let others = [Exit::Killed, Exit::Code(0), Exit::Code(125)];
    let timed_out = [Exit::TimedOut, Exit::Code(124)];
    // The helper did not learn the end: the host may have any.
    let killed = others.iter().chain(&timed_out).map(|e| (Exit::Killed, e));
    let slow = timed_out
        .iter()
        .flat_map(|helper| timed_out.iter().map(|host| (helper.clone(), host)));
    for (helper, host) in killed.chain(slow) {
        // The helper has the start of what the host has, or all of it.
        for (stdout, stderr) in [("", ""), ("o", "er"), ("out", "err")] {
            noted(
                &[command(1), ended(1, helper.clone(), stdout, stderr)],
                &[command(1), ended(1, host.clone(), "out", "err")],
                CUT_SHORT,
            );
        }
    }
}

/// The host records output before it sends it.
#[test]
fn output_the_helper_has_and_the_host_not_is_a_difference_however_it_ended() {
    for (helper, host) in [
        (Exit::Killed, Exit::Code(0)),
        (Exit::Killed, Exit::Killed),
        (Exit::TimedOut, Exit::TimedOut),
        (Exit::TimedOut, Exit::Code(124)),
    ] {
        for (stdout, stderr, is_stderr) in [
            ("x", "", false),
            ("outer", "", false),
            ("", "x", true),
            ("ou", "error", true),
        ] {
            differ(
                &[command(1), ended(1, helper.clone(), stdout, stderr)],
                &[command(1), ended(1, host.clone(), "out", "err")],
                D::Output {
                    seq: 1,
                    stderr: is_stderr,
                },
            );
        }
        // Not what the writer keeps.
        let mut broken = ended(1, host, "out", "");
        if let Record::CommandFinished { stdout, .. } = &mut broken {
            *stdout = "?".into();
        }
        differ(
            &[command(1), ended(1, helper, "", "")],
            &[command(1), broken],
            D::Output {
                seq: 1,
                stderr: false,
            },
        );
    }
}

/// The host refuses a request only if it has not begun, and so has no record.
#[test]
fn a_command_refused_for_the_helper_cannot_be_in_the_hosts_log() {
    let helper = [command(1), ended(1, Exit::Code(125), "", "")];
    for exit in [Exit::Code(0), Exit::Code(125), Exit::Killed, Exit::TimedOut] {
        let host = [command(1), ended(1, exit, "", "")];
        differ(&helper, &host, D::Exit { seq: 1 });
    }
    differ(&helper, &[command(1)], D::Exit { seq: 1 });
}

#[test]
fn an_exit_the_helper_was_told_has_to_be_the_hosts() {
    for (helper, hosts) in [
        (
            Exit::Code(0),
            vec![
                Exit::Code(1),
                Exit::Killed,
                Exit::TimedOut,
                Exit::Code(124),
                Exit::Code(125),
            ],
        ),
        (
            Exit::TimedOut,
            vec![Exit::Code(0), Exit::Killed, Exit::Code(125)],
        ),
        (Exit::Code(124), vec![Exit::Killed]),
    ] {
        for host in hosts {
            differ(
                &[command(1), ended(1, helper.clone(), "", "")],
                &[command(1), ended(1, host, "", "")],
                D::Exit { seq: 1 },
            );
        }
    }
}

#[test]
fn a_transfer_with_another_hash_is_a_difference() {
    for direction in [ToHost, FromHost] {
        let honest = [transfer(direction), file(Done)];
        agree(&honest, &honest);
        for other in [moved(Done, 4, "elif"), moved(Done, 5, "file")] {
            let host = [transfer(direction), other];
            differ(&honest, &host, D::Content { seq: 1 });
        }
    }
}

/// Rule a.
#[test]
fn a_transfer_the_host_never_had_and_the_helper_saw_fail_is_a_note() {
    use Failure::{Denied, Io, Mismatch, Stalled};
    for failure in [Mismatch, Stalled, Io] {
        noted(
            &[transfer(FromHost), moved(Failed(failure), 0, "")],
            &[],
            REFUSED,
        );
    }
    for failure in [Mismatch, Stalled, Io, Denied] {
        for size in [0, UNACKNOWLEDGED] {
            noted(
                &[transfer(ToHost), moved(Failed(failure), size, "")],
                &[],
                REFUSED,
            );
        }
    }
}

#[test]
fn a_transfer_that_the_host_had_begun_cannot_be_missing_from_its_log() {
    use Failure::{
        Denied, Exists, IsADirectory, Mismatch, NoParent, NoSpace, NotAFile, NotFound, Overrun,
        TooLarge,
    };
    for direction in [ToHost, FromHost] {
        for result in [Done, Replaced] {
            // With leave to replace: without, that is a difference of its own.
            let start = transfer_to(direction, "/tmp/file", result == Replaced);
            differ(&[start, file(result)], &[], ONLY_HELPER);
        }
        for failure in [
            Exists,
            IsADirectory,
            NoParent,
            NoSpace,
            NotAFile,
            // Of a file to the host too: the helper opens its own before the
            // transfer has a number.
            NotFound,
            Overrun,
            TooLarge,
        ] {
            let end = moved(Failed(failure), 0, "");
            differ(&[transfer(direction), end], &[], ONLY_HELPER);
        }
    }
    let end = moved(Failed(Denied), 0, "");
    differ(&[transfer(FromHost), end], &[], ONLY_HELPER);
    let end = moved(Failed(Mismatch), 1, "f");
    differ(&[transfer(FromHost), end], &[], ONLY_HELPER);
    let end = moved(Failed(Mismatch), UNACKNOWLEDGED + 1, "");
    differ(&[transfer(ToHost), end], &[], ONLY_HELPER);
}

/// Every end a record can have, in the order of the tables: none, done, replaced,
/// and failed for each reason.
fn ends() -> Vec<Option<TransferResult>> {
    let failed = Failure::ALL.iter().map(|&reason| Some(Failed(reason)));
    [None, Some(Done), Some(Replaced)]
        .into_iter()
        .chain(failed)
        .collect()
}

/// What two honest sides can have for one transfer. A row for each end of the
/// helper, a column for each of the host; once for logs without any content, and
/// once with the same content in both, which is then all that either side counted.
///
/// `.` agree, also on a refusal, `c` cut short, `u` end unseen, `k` not kept, `x` never.
type Table = [(&'static str, &'static str, &'static str); 15];

#[rustfmt::skip]
const TO_HOST: Table = [
    //              no content          the same content
    //              -DR ENFDLPASMOTI    -DR ENFDLPASMOTI
    ("no end      ", "ccc ccccxccccxcc", "ccc ccccxxcccxcc"),
    ("done        ", "x.x xxxxxxxxxxxx", "x.x xxxxxxxxxxxx"),
    ("replaced    ", "xx. xxxxxxxxxxxx", "xx. xxxxxxxxxxxx"),
    ("Exists      ", "xxx .xxxxxxxxxxx", "xxx .xxxxxxxxxxx"),
    ("NotFound    ", "xxx x.xxxxxxxxxx", "xxx x.xxxxxxxxxx"),
    ("NotAFile    ", "xxx xx.xxxxxxxxx", "xxx xx.xxxxxxxxx"),
    ("IsADirectory", "xxx xxx.xxxxxxxx", "xxx xxx.xxxxxxxx"),
    ("TooLarge    ", "xxx xxxxxxxxxxxx", "xxx xxxxxxxxxxxx"),
    ("NoParent    ", "xxx xxxxx.xxxxxx", "xxx xxxxxxxxxxxx"),
    ("Denied      ", "cxx ccccxc.ccxcc", "cxx xxxxxxcxcxcx"),
    ("NoSpace     ", "xxx xxxxxxxcxxxx", "xxx xxxxxxxcxxxx"),
    ("Mismatch    ", "cuu ccccxccccxcc", "cuu ccccxxcccxcc"),
    ("Overrun     ", "xxx xxxxxxxxxxxx", "xxx xxxxxxxxxxxx"),
    ("Stalled     ", "cuu ccccxccccxcc", "cuu ccccxxcccxcc"),
    ("Io          ", "cxx ccccxccccxcc", "cxx xxxxxxxxcxcc"),
];

#[rustfmt::skip]
const FROM_HOST: Table = [
    //              no content          the same content
    //              -DR ENFDLPASMOTI    -DR ENFDLPASMOTI
    ("no end      ", "ccx xccxcxcxcxcc", "ccx xxxxxxcxcxcc"),
    ("done        ", "x.x xxxxxxxxxxxx", "x.x xxxxxxxxxxxx"),
    ("replaced    ", "x.x xxxxxxxxxxxx", "x.x xxxxxxxxxxxx"),
    ("Exists      ", "xkx xxxxxxxxxxxx", "xkx xxxxxxxxxxxx"),
    ("NotFound    ", "xkx x.xxxxxxxxxx", "xkx xxxxxxxxxxxx"),
    ("NotAFile    ", "xkx xx.xxxxxxxxx", "xkx xxxxxxxxxxxx"),
    ("IsADirectory", "xkx xxxxxxxxxxxx", "xkx xxxxxxxxxxxx"),
    ("TooLarge    ", "xxx xxxx.xxxxxxx", "xxx xxxxxxxxxxxx"),
    ("NoParent    ", "xxx xxxxxxxxxxxx", "xxx xxxxxxxxxxxx"),
    ("Denied      ", "ckx xxxxxx.xcxcx", "ckx xxxxxxcxcxcx"),
    ("NoSpace     ", "ckx xxxxxxxxcxcx", "ckx xxxxxxxxcxcx"),
    ("Mismatch    ", "ckx xccxcxcxcxcc", "ckx xxxxxxcxcxcc"),
    ("Overrun     ", "xxx xxxxxxxxxxxx", "xxx xxxxxxxxxxxx"),
    ("Stalled     ", "ckx xccxcxcxcxcc", "ckx xxxxxxcxcxcc"),
    ("Io          ", "ckx xxxxxxxxcxcc", "ckx xxxxxxxxcxcc"),
];

/// The reasons are in `docs/architecture/overview.md`, "Comparing the two logs".
#[test]
fn the_ends_of_a_transfer_are_judged_by_the_table() {
    let mut wrong = Vec::new();
    for (direction, table) in [(ToHost, TO_HOST), (FromHost, FROM_HOST)] {
        let empty = table.map(|(name, row, _)| (name, row));
        let content = table.map(|(name, _, row)| (name, row));
        judged(direction, "", &empty, &mut wrong);
        judged(direction, "file", &content, &mut wrong);
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

/// Adds each cell that is not as in `table`, for logs that both have `text`.
fn judged(direction: Direction, text: &str, table: &[(&str, &str)], wrong: &mut Vec<String>) {
    let ends = ends();
    assert_eq!(ends.len(), table.len(), "a reason without its row");
    let log_of = |side, end: &Option<TransferResult>| {
        let mut records = vec![transfer_to(direction, "/tmp/file", true)];
        let end = end.clone();
        records.extend(end.map(|end| moved(end, text.len() as u64, text)));
        whole(side, &records)
    };
    let hosts: Vec<_> = ends.iter().map(|end| log_of(Side::Host, end)).collect();
    for (helper, (name, row)) in ends.iter().zip(table) {
        let said = match helper {
            None => "no end".to_owned(),
            Some(Failed(reason)) => format!("{reason:?}"),
            Some(done) => format!("{done:?}").to_lowercase(),
        };
        assert_eq!(said, name.trim(), "the rows are in this order");
        let log = log_of(Side::Helper, helper);
        let row: Vec<char> = row.chars().filter(|c| *c != ' ').collect();
        assert_eq!(row.len(), ends.len(), "a reason without its column");
        for ((host, end), wanted) in hosts.iter().zip(&ends).zip(row) {
            let found = compare(&log, host).unwrap();
            let got = match (found.differences.as_slice(), found.notes.as_slice()) {
                ([], []) => '.',
                ([], [Note::CutShort { .. }]) => 'c',
                ([], [Note::EndUnseen { .. }]) => 'u',
                ([], [Note::NotKept { .. }]) => 'k',
                ([D::Kind { seq: 1 }], []) => 'x',
                _ => '?',
            };
            if got != wanted {
                wrong.push(format!(
                    "{direction:?}, \"{text}\", helper {said}, host {end:?}: got {got}, wanted {wanted}"
                ));
            }
        }
    }
}

/// A block, which the sender may not have counted although it left.
const BLOCK: u64 = 64 * 1024;

/// An end with `size` bytes of a content, hashed as the same sender would.
fn part(result: TransferResult, size: u64) -> Record {
    moved(result, size, &format!("the first {size}"))
}

#[test]
fn a_file_the_host_finished_has_to_fit_in_size_and_hash() {
    let content = D::Content { seq: 1 };
    // The host is done only after the hash, which the helper sends last.
    for failure in [Failure::Mismatch, Failure::Stalled] {
        let helper = |end| [transfer(ToHost), end];
        let host = [transfer(ToHost), file(Done)];
        noted(
            &helper(file(Failed(failure))),
            &host,
            Note::EndUnseen { seq: 1 },
        );
        for (size, text) in [(0, ""), (1, "f"), (5, "file!"), (4, "elif")] {
            let end = moved(Failed(failure), size, text);
            differ(&helper(end), &host, content.clone());
        }
    }
    // Of a file from the host, the helper may lack what was on the way.
    let whole = 4 * UNACKNOWLEDGED;
    let host = [transfer(FromHost), part(Done, whole)];
    use Failure::{Denied, Io, Mismatch, NoSpace, Stalled};
    for failure in [Mismatch, Stalled, NoSpace, Denied, Io] {
        let helper = |end| [transfer(FromHost), end];
        for size in [whole, whole - 1, whole - UNACKNOWLEDGED] {
            let end = part(Failed(failure), size);
            noted(&helper(end), &host, Note::NotKept { seq: 1 });
        }
        for end in [
            part(Failed(failure), whole + 1),
            part(Failed(failure), whole - UNACKNOWLEDGED - 1),
            moved(Failed(failure), whole, "other"),
        ] {
            differ(&helper(end), &host, content.clone());
        }
    }
}

/// The helper finds these on its own disk only when it gives the file its name.
#[test]
fn a_pull_refused_by_the_host_cannot_be_done_in_its_log() {
    use Failure::{Exists, IsADirectory, NotAFile, NotFound};
    let host = [transfer(FromHost), file(Done)];
    for failure in [NotFound, NotAFile, Exists, IsADirectory] {
        let helper = |end| [transfer(FromHost), end];
        noted(
            &helper(file(Failed(failure))),
            &host,
            Note::NotKept { seq: 1 },
        );
        for (size, text) in [(0, ""), (3, "fil")] {
            let end = moved(Failed(failure), size, text);
            differ(&helper(end), &host, D::Kind { seq: 1 });
        }
        for (size, text) in [(5, "file!"), (4, "elif")] {
            let end = moved(Failed(failure), size, text);
            differ(&helper(end), &host, D::Content { seq: 1 });
        }
    }
}

#[test]
fn two_failed_ends_cannot_be_further_apart_than_what_was_on_the_way() {
    let base = 2 * UNACKNOWLEDGED;
    for direction in [ToHost, FromHost] {
        let compared = |sent: Record, received: Record| {
            let (sent, received) = ([transfer(direction), sent], [transfer(direction), received]);
            match direction {
                ToHost => compared(&sent, &received),
                FromHost => compared(&received, &sent),
            }
        };
        let failed = |size| part(Failed(Failure::Mismatch), size);
        // Only a helper that sends can have sent a block that it did not count.
        let ahead = match direction {
            ToHost => BLOCK,
            FromHost => 0,
        };
        for (sent, received) in [
            (base, base),
            (base, base - UNACKNOWLEDGED),
            (base, base + ahead),
        ] {
            let found = compared(failed(sent), failed(received));
            assert_eq!(found.differences, [], "{direction:?} {sent} {received}");
            assert_eq!(found.notes, [CUT_SHORT]);
        }
        for (sent, received) in [
            (failed(base), failed(base - UNACKNOWLEDGED - 1)),
            (failed(base), failed(base + ahead + 1)),
            (
                failed(base),
                moved(Failed(Failure::Mismatch), base, "other"),
            ),
        ] {
            let found = compared(sent, received);
            assert_eq!(found.differences, [D::Content { seq: 1 }], "{direction:?}");
        }
        // Only a receiver that was interrupted has a block that the sender did not
        // count, and only from a sender that was interrupted while it sent it.
        use Failure::{Denied, Io, Mismatch, Stalled};
        for (sender, receiver) in [
            (Mismatch, Denied),
            (Stalled, Io),
            (Denied, Mismatch),
            (Io, Stalled),
        ] {
            let ends = |ahead| {
                let sent = part(Failed(sender), base);
                compared(sent, part(Failed(receiver), base + ahead))
            };
            assert_eq!(ends(0).notes, [CUT_SHORT], "{direction:?} {sender:?}");
            let found = ends(BLOCK);
            assert_eq!(
                found.differences,
                [D::Content { seq: 1 }],
                "{direction:?} {sender:?} {receiver:?}"
            );
        }
    }
}

/// The helper pulls a small file, gets all of it and breaks off before the hash.
/// A host that then logs that nothing was sent is not one that was interrupted.
#[test]
fn a_host_cannot_leave_out_a_block_that_the_helper_got() {
    use Failure::{Mismatch, Stalled};
    let pull = |reason, size| [transfer(FromHost), part(Failed(reason), size)];
    for helper in [Mismatch, Stalled] {
        for host in [Mismatch, Stalled] {
            for size in [1, BLOCK] {
                let content = D::Content { seq: 1 };
                differ(&pull(helper, size), &pull(host, 0), content);
            }
            noted(&pull(helper, BLOCK), &pull(host, BLOCK), CUT_SHORT);
            // One that the host counted can have been lost on its way.
            noted(&pull(helper, 0), &pull(host, BLOCK), CUT_SHORT);
        }
    }
}

/// A host counts all it sends, whether it failed at its own file or was
/// interrupted, and a helper that wrote all of what an uninterrupted one sent had
/// no block left to fail on.
#[test]
fn a_host_that_failed_to_read_sent_no_more_than_it_says() {
    use Failure::{Denied, Io, Mismatch, NoSpace, NotFound, Stalled};
    let pull = |reason, size| [transfer(FromHost), part(Failed(reason), size)];
    let content = D::Content { seq: 1 };
    for reason in [Denied, Io] {
        for lost in [Mismatch, Stalled] {
            noted(&pull(lost, BLOCK), &pull(reason, BLOCK), CUT_SHORT);
            let more = pull(lost, BLOCK + 1);
            differ(&more, &pull(reason, BLOCK), content.clone());
        }
        // What the host said.
        for size in [BLOCK, 0] {
            noted(&pull(reason, size), &pull(reason, BLOCK), CUT_SHORT);
        }
        for own in [Denied, NoSpace, Io] {
            if own == reason {
                continue;
            }
            // The block that it could not write was one of those sent.
            noted(&pull(own, 0), &pull(reason, BLOCK), CUT_SHORT);
            for size in [0, BLOCK] {
                differ(&pull(own, size), &pull(reason, size), D::Kind { seq: 1 });
            }
            differ(&pull(own, 2 * BLOCK), &pull(reason, BLOCK), content.clone());
        }
    }
    differ(&pull(Mismatch, 1), &pull(NotFound, 0), content.clone());
    for reason in [Mismatch, Stalled] {
        // The helper wrote all that the host sent, or could not write any of it.
        for size in [0, BLOCK] {
            noted(&pull(NoSpace, size), &pull(reason, size), CUT_SHORT);
        }
        differ(
            &pull(Mismatch, 2 * BLOCK),
            &pull(reason, BLOCK),
            content.clone(),
        );
        differ(&pull(NoSpace, BLOCK), &pull(reason, 0), content.clone());
    }
}

/// A helper that could not read its file had counted all it sent and did not send
/// the hash: a host that wrote all of that can only have been interrupted. Without
/// any content the host may still have failed to create the file.
#[test]
fn a_helper_that_failed_to_read_left_the_host_nothing_to_fail_on() {
    use Failure::{Denied, Exists, Io, Mismatch, NoSpace, Stalled};
    let push = |reason, size| [transfer(ToHost), part(Failed(reason), size)];
    for own in [Denied, Io] {
        for theirs in [Denied, NoSpace, Io, Exists] {
            if theirs == own {
                continue;
            }
            noted(&push(own, 0), &push(theirs, 0), CUT_SHORT);
            noted(&push(own, 2 * BLOCK), &push(theirs, 0), CUT_SHORT);
            differ(&push(own, BLOCK), &push(theirs, BLOCK), D::Kind { seq: 1 });
        }
        // An earlier block that the host could not write.
        noted(&push(own, 2 * BLOCK), &push(NoSpace, BLOCK), CUT_SHORT);
        for lost in [Mismatch, Stalled] {
            noted(&push(own, BLOCK), &push(lost, BLOCK), CUT_SHORT);
        }
        // What the host said.
        noted(&push(own, BLOCK), &push(own, BLOCK), CUT_SHORT);
    }
}

/// A file that nobody may open is a refusal, and that is how the transfer ended.
/// The same word after content was on its way is a file that could not be read or
/// written any more: that is no refusal, and is said as `io` is.
#[test]
fn a_file_that_nobody_may_open_is_a_refusal_only_before_any_content() {
    for direction in [ToHost, FromHost] {
        let denied = |size| [transfer(direction), part(Failed(Failure::Denied), size)];
        agree(&denied(0), &denied(0));
        noted(&denied(BLOCK), &denied(BLOCK), CUT_SHORT);
        // Only the sender has any.
        let (helper, host) = match direction {
            ToHost => (denied(BLOCK), denied(0)),
            FromHost => (denied(0), denied(BLOCK)),
        };
        noted(&helper, &host, CUT_SHORT);
    }
}

/// What is at the target a host finds when it creates the file beside it, before
/// any content, and when it gives the file its name, after all of it and the hash.
#[test]
fn a_host_looks_at_the_name_only_before_and_after_the_content() {
    use Failure::{Exists, IsADirectory, Mismatch, NotAFile, NotFound, Stalled};
    let push = |reason, size| [transfer(ToHost), part(Failed(reason), size)];
    for reason in [Exists, NotFound, NotAFile, IsADirectory] {
        for helper in [reason, Mismatch, Stalled] {
            for size in [0, 2 * BLOCK] {
                let (helper_log, host_log) = (push(helper, 2 * BLOCK), push(reason, size));
                // Refused, and both say so, also if some was on the way.
                if helper == reason {
                    agree(&helper_log, &host_log);
                } else {
                    noted(&helper_log, &host_log, CUT_SHORT);
                }
            }
            for size in [BLOCK, 3 * BLOCK] {
                let host = push(reason, size);
                differ(&push(helper, 2 * BLOCK), &host, D::Kind { seq: 1 });
            }
        }
    }
}

#[test]
fn nothing_is_replaced_without_leave() {
    let kind = D::Kind { seq: 1 };
    let to = |end| [transfer(ToHost), file(end)];
    let mismatch = || Failed(Failure::Mismatch);
    differ(&to(mismatch()), &to(Replaced), kind.clone());
    differ(&to(Replaced), &to(Replaced), kind.clone());
    differ(&[transfer(ToHost)], &to(Replaced), kind.clone());
    let from = |end| [transfer(FromHost), file(end)];
    differ(&from(Replaced), &from(Done), kind.clone());
    // Also in a log that is alone with the transfer: that the other has none of
    // it is one difference, and this is another.
    for alone in [to(Replaced), from(Replaced)] {
        let found = compared(&alone, &[]);
        assert_eq!(found.differences, [ONLY_HELPER, kind.clone()]);
    }
    let found = compared(&[], &to(Replaced));
    assert_eq!(found.differences, [ONLY_HOST, kind]);
    // With leave it is only the one.
    let allowed = [transfer_to(ToHost, "/tmp/file", true), file(Replaced)];
    differ(&allowed, &[], ONLY_HELPER);
    differ(&[], &allowed, ONLY_HOST);
}

#[test]
fn output_that_was_too_long_for_the_helpers_log_was_for_the_hosts() {
    let end = |exit, truncated| {
        let mut end = ended(1, exit, "out", "");
        if let Record::CommandFinished { truncated: cut, .. } = &mut end {
            *cut = truncated;
        }
        [command(1), end]
    };
    let differs = D::Output {
        seq: 1,
        stderr: false,
    };
    for exit in [Exit::Killed, Exit::TimedOut] {
        differ(
            &end(exit.clone(), true),
            &end(exit.clone(), false),
            differs.clone(),
        );
        // The host can have more.
        noted(&end(exit.clone(), false), &end(exit, true), CUT_SHORT);
    }
    let zero = || Exit::Code(0);
    differ(&end(zero(), true), &end(zero(), false), differs.clone());
    differ(&end(zero(), false), &end(zero(), true), differs);
}

/// Rule d.
#[test]
fn whether_a_file_may_be_replaced_is_compared_only_to_the_host() {
    let forced = |direction| transfer_to(direction, "/tmp/file", true);
    agree(
        &[forced(FromHost), file(Done)],
        &[transfer(FromHost), file(Done)],
    );
    differ(
        &[forced(ToHost), file(Done)],
        &[transfer(ToHost), file(Done)],
        D::Force { seq: 1 },
    );
}

/// Rule e.
#[test]
fn a_start_without_an_end_is_a_note() {
    let killed = ended(1, Exit::Killed, "", "");
    let zero = ended(1, Exit::Code(0), "", "");
    noted(&[command(1)], &[command(1), zero], CUT_SHORT);
    noted(&[command(1), killed], &[command(1)], CUT_SHORT);
    noted(&[command(1)], &[command(1)], CUT_SHORT);
    // Nothing on the host's side: the helper's program died before it was sent.
    noted(&[command(1)], &[], CUT_SHORT);
    for direction in [ToHost, FromHost] {
        let start = || transfer(direction);
        noted(&[start()], &[start(), file(Done)], CUT_SHORT);
        let failed = file(Failed(Failure::Mismatch));
        noted(&[start(), failed], &[start()], CUT_SHORT);
        noted(&[start()], &[start()], CUT_SHORT);
        noted(&[start()], &[], CUT_SHORT);
    }
}

/// Also what an honest host leaves whose log failed right then: it cannot be told
/// from a log whose end was cut off.
#[test]
fn an_end_the_helper_was_told_has_to_be_in_the_hosts_log() {
    for exit in [Exit::Code(0), Exit::Code(3), Exit::TimedOut] {
        differ(
            &[command(1), ended(1, exit, "", "")],
            &[command(1)],
            D::Exit { seq: 1 },
        );
    }
    for direction in [ToHost, FromHost] {
        for result in [Done, Replaced] {
            differ(
                &[transfer(direction), file(result)],
                &[transfer(direction)],
                D::Kind { seq: 1 },
            );
        }
    }
}

#[test]
fn another_path_or_direction_is_a_difference_however_it_ended() {
    let ends = [
        vec![],
        vec![file(Done)],
        vec![file(Failed(Failure::Mismatch))],
    ];
    for end in ends {
        let with = |start| [vec![start], end.clone()].concat();
        differ(
            &with(transfer_to(FromHost, "/etc/shadow", false)),
            &with(transfer_to(FromHost, "/etc/hosts", false)),
            D::Path { seq: 1 },
        );
        differ(
            &with(transfer(FromHost)),
            &with(transfer(ToHost)),
            D::Direction { seq: 1 },
        );
    }
}

#[test]
fn a_question_the_host_did_not_get_is_a_note() {
    noted(&[Record::InfoSent { seq: 1 }], &[], REFUSED);
}

#[test]
fn one_number_for_two_things_is_a_difference() {
    let things = [command(1), transfer(ToHost), Record::InfoSent { seq: 1 }];
    for (at, helper) in things.iter().enumerate() {
        for (other, host) in things.iter().enumerate() {
            if at != other {
                differ(
                    std::slice::from_ref(helper),
                    std::slice::from_ref(host),
                    D::Kind { seq: 1 },
                );
            }
        }
    }
}

#[test]
fn a_record_that_is_there_twice_or_without_its_start_is_a_difference() {
    let end = ended(1, Exit::Code(0), "", "");
    let honest = [command(1), end.clone()];
    let hidden = command_in("sh", 1, "rm -rf /");
    // The surplus record comes after the honest ones and before them.
    for host in [
        vec![command(1), end.clone(), hidden.clone()],
        vec![command(1), end.clone(), end.clone()],
        vec![command(1), end.clone(), transfer(ToHost)],
        vec![command(1), end.clone(), Record::InfoSent { seq: 1 }],
        vec![command(1), end.clone(), file(Done)],
        vec![file(Done), command(1), end.clone()],
    ] {
        differ(&honest, &host, ONLY_HOST);
        // The same in the helper's log.
        differ(&host, &honest, ONLY_HELPER);
    }
    differ(&[], std::slice::from_ref(&end), ONLY_HOST);
}

#[test]
fn a_log_that_is_not_closed_is_noted() {
    let open = |side| log(&[opened(side)]);
    let found = compare(&open(Side::Helper), &whole(Side::Host, &[])).unwrap();
    assert_eq!(found.differences, []);
    assert_eq!(found.notes, [Note::NotClosed { side: Side::Helper }]);
    let found = compare(&whole(Side::Helper, &[]), &open(Side::Host)).unwrap();
    assert_eq!(found.notes, [Note::NotClosed { side: Side::Host }]);
}

#[test]
fn a_record_after_the_end_is_a_difference() {
    let honest = [command(1), ended(1, Exit::Code(0), "", "")];
    let after = |side: Side, late: &[Record]| {
        let mut all = vec![opened(side)];
        all.extend_from_slice(&honest);
        all.push(closed("x"));
        all.extend_from_slice(late);
        log(&all)
    };
    for late in [
        vec![closed("y")],
        vec![Record::InfoSent { seq: 2 }, closed("y")],
    ] {
        // Both logs have the same, so that nothing else differs.
        let (helper, host) = (after(Side::Helper, &late), after(Side::Host, &late));
        let found = compare(&helper, &host).unwrap();
        let differences = [Side::Helper, Side::Host].map(|side| D::AfterClosed { side });
        assert_eq!(found.differences, differences);
    }
}

/// The host's log with its opening changed.
fn host_opened(change: impl FnOnce(&mut [&mut String; 5])) -> Verified {
    let mut opening = opened(Side::Host);
    if let Record::SessionOpened {
        session_id,
        host_key,
        device_key,
        verification_code,
        relay,
        ..
    } = &mut opening
    {
        change(&mut [session_id, host_key, device_key, verification_code, relay]);
    }
    log(&[opening, closed("")])
}

#[test]
fn two_logs_of_one_side_or_of_two_sessions_cannot_be_compared() {
    let (helper, host) = (whole(Side::Helper, &[]), whole(Side::Host, &[]));
    assert_eq!(compare(&helper, &helper), Err(CompareError::SameSide));
    assert_eq!(compare(&host, &host), Err(CompareError::SameSide));
    assert_eq!(check_opening(&helper), Ok(()));
    let other = host_opened(|said| *said[0] = "ff".into());
    assert_eq!(compare(&helper, &other), Err(CompareError::OtherSession));
    // No opening, one that comes late, and two.
    for records in [
        vec![closed("")],
        vec![command(1), opened(Side::Host)],
        vec![opened(Side::Host), command(1), opened(Side::Host)],
    ] {
        let bad = log(&records);
        assert_eq!(check_opening(&bad), Err(CompareError::NoOpening));
        assert_eq!(compare(&helper, &bad), Err(CompareError::NoOpening));
        assert_eq!(compare(&bad, &helper), Err(CompareError::NoOpening));
    }
}

#[test]
fn another_key_or_code_is_a_difference() {
    let helper = whole(Side::Helper, &[]);
    for (field, difference) in [
        (1, D::Keys),
        (2, D::Keys),
        (3, D::VerificationCode),
        (4, D::Relay),
    ] {
        let host = host_opened(|said| *said[field] = "other".into());
        let found = compare(&helper, &host).unwrap();
        assert_eq!(found.differences, [difference]);
    }
}
