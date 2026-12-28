//! Lining up the two logs of one session. Every log here is written by the
//! writer and verified before it is compared.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;

use data_encoding::{BASE64, HEXLOWER};
use reach_audit::{
    AuditWriter, CompareError, Comparison, Difference, Exit, Note, Record, Side, TransferResult,
    Verified, check_opening, compare, verify,
};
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
        host_key: "SHA256:host".into(),
        device_key: "SHA256:device".into(),
        // Sanitised, elevated and of another version on the host's side.
        helper_label: if host { "anna?" } else { "anna\u{7}" }.into(),
        verification_code: "123456".into(),
        relay: "wss://relay.example".into(),
        elevated: host.then_some(true),
        version: if host { "0.2.0" } else { "0.1.0" }.into(),
    }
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

#[test]
fn a_pull_the_helper_did_not_keep_is_a_note() {
    for failure in [Failure::Mismatch, Failure::NoSpace] {
        for (size, content) in [(0, ""), (1, "f"), (4, "file")] {
            noted(
                &[transfer(FromHost), moved(Failed(failure), size, content)],
                &[transfer(FromHost), file(Done)],
                Note::NotKept { seq: 1 },
            );
        }
    }
}

#[test]
fn a_pull_of_more_or_other_content_than_the_host_sent_is_a_difference() {
    for (size, content) in [(5, "file!"), (4, "elif")] {
        differ(
            &[
                transfer(FromHost),
                moved(Failed(Failure::Mismatch), size, content),
            ],
            &[transfer(FromHost), file(Done)],
            D::Content { seq: 1 },
        );
    }
    // A host that is done has not broken these rules.
    for failure in [Failure::TooLarge, Failure::Overrun] {
        differ(
            &[transfer(FromHost), moved(Failed(failure), 0, "")],
            &[transfer(FromHost), file(Done)],
            D::Kind { seq: 1 },
        );
    }
}

/// Rule a.
#[test]
fn a_transfer_the_host_never_had_and_the_helper_saw_fail_is_a_note() {
    use Failure::{Denied, Io, Mismatch, NotFound, Stalled};
    for failure in [Mismatch, Stalled, Io] {
        noted(
            &[transfer(FromHost), moved(Failed(failure), 0, "")],
            &[],
            REFUSED,
        );
    }
    for failure in [Mismatch, Stalled, Io, Denied, NotFound] {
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
            differ(&[transfer(direction), file(result)], &[], ONLY_HELPER);
        }
        for failure in [
            Exists,
            IsADirectory,
            NoParent,
            NoSpace,
            NotAFile,
            Overrun,
            TooLarge,
        ] {
            let end = moved(Failed(failure), 0, "");
            differ(&[transfer(direction), end], &[], ONLY_HELPER);
        }
    }
    for failure in [NotFound, Denied] {
        let end = moved(Failed(failure), 0, "");
        differ(&[transfer(FromHost), end], &[], ONLY_HELPER);
    }
    let end = moved(Failed(Mismatch), 1, "f");
    differ(&[transfer(FromHost), end], &[], ONLY_HELPER);
    let end = moved(Failed(Mismatch), UNACKNOWLEDGED + 1, "");
    differ(&[transfer(ToHost), end], &[], ONLY_HELPER);
}

/// Rule b.
#[test]
fn a_push_whose_end_the_helper_did_not_see_is_a_note() {
    for failure in [Failure::Mismatch, Failure::Stalled] {
        for host in [Done, Replaced] {
            noted(
                &[transfer(ToHost), file(Failed(failure))],
                &[transfer(ToHost), file(host.clone())],
                Note::EndUnseen { seq: 1 },
            );
            // The host is done only after the hash, which the helper sends last.
            for (size, content) in [(0, ""), (1, "f"), (5, "file!"), (4, "elif")] {
                differ(
                    &[transfer(ToHost), moved(Failed(failure), size, content)],
                    &[transfer(ToHost), file(host.clone())],
                    D::Content { seq: 1 },
                );
            }
        }
    }
}

#[test]
fn a_push_that_failed_otherwise_cannot_be_done_in_the_hosts_log() {
    use Failure::{
        Denied, Exists, Io, IsADirectory, NoParent, NoSpace, NotAFile, NotFound, Overrun, TooLarge,
    };
    for failure in [
        Exists,
        IsADirectory,
        NoParent,
        NoSpace,
        NotAFile,
        Overrun,
        TooLarge,
        // Reading its own file failed, so the helper did not send all of it.
        Denied,
        NotFound,
        Io,
    ] {
        for host in [Done, Replaced] {
            differ(
                &[transfer(ToHost), file(Failed(failure))],
                &[transfer(ToHost), file(host)],
                D::Kind { seq: 1 },
            );
        }
    }
}

#[test]
fn a_reason_only_the_host_can_state_has_to_be_in_its_log() {
    let helper = [transfer(ToHost), moved(Failed(Failure::Exists), 0, "")];
    noted(&helper, &helper, CUT_SHORT);
    let other = moved(Failed(Failure::Stalled), 0, "");
    differ(&helper, &[transfer(ToHost), other], D::Kind { seq: 1 });
    // Also what an honest host leaves that could not write the end.
    differ(&helper, &[transfer(ToHost)], D::Kind { seq: 1 });
}

/// Rule c.
#[test]
fn only_a_replacement_on_the_helpers_own_disk_is_unknown_to_the_host() {
    agree(
        &[transfer(FromHost), file(Replaced)],
        &[transfer(FromHost), file(Done)],
    );
    for (helper, host) in [(Done, Replaced), (Replaced, Done)] {
        differ(
            &[transfer(ToHost), file(helper)],
            &[transfer(ToHost), file(host)],
            D::Kind { seq: 1 },
        );
    }
    // The host replaces nothing when it sends a file.
    for helper in [Done, Replaced, Failed(Failure::Mismatch)] {
        differ(
            &[transfer(FromHost), file(helper)],
            &[transfer(FromHost), file(Replaced)],
            D::Kind { seq: 1 },
        );
    }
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

/// Rule f.
#[test]
fn a_transfer_done_for_the_helper_cannot_have_failed_on_the_host() {
    for direction in [ToHost, FromHost] {
        for helper in [Done, Replaced] {
            differ(
                &[transfer(direction), file(helper)],
                &[transfer(direction), file(Failed(Failure::Mismatch))],
                D::Kind { seq: 1 },
            );
        }
    }
}

/// Rule g.
#[test]
fn a_transfer_both_sides_call_failed_is_a_note() {
    for direction in [ToHost, FromHost] {
        noted(
            &[transfer(direction), moved(Failed(Failure::Mismatch), 0, "")],
            &[transfer(direction), file(Failed(Failure::Stalled))],
            CUT_SHORT,
        );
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
