//! The audit-log file format: writing, verifying and detecting damage.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use data_encoding::{BASE64, HEXLOWER};
use proptest::prelude::*;
use reach_audit::{
    AuditError, AuditWriter, Exit, MAX_LINE_LEN, OutputDigest, Record, Side, TransferResult,
    Verified, check_opening, verify,
};
use reach_proto::ids::DeviceKeyFingerprint;
use reach_proto::limits::{AUDIT_OUTPUT_CAP, MAX_COMMAND_LEN, MAX_TRANSFER_PATH_LEN};
use reach_proto::transfer::{Direction, Failure};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

fn hex_sha256(bytes: &[u8]) -> String {
    HEXLOWER.encode(&Sha256::digest(bytes))
}

fn opened() -> Record {
    Record::SessionOpened {
        side: Side::Host,
        session_id: "00112233445566778899aabbccddeeff".into(),
        host_key: "SHA256:host".into(),
        device_key: "SHA256:device".into(),
        helper_label: "Dana \"d\" \u{e9}\n".into(),
        verification_code: "123456".into(),
        relay: "wss://relay.example".into(),
        elevated: Some(false),
        version: "0.1.0".into(),
    }
}

fn started(seq: u64) -> Record {
    Record::CommandStarted {
        seq,
        shell: "sh".into(),
        text: "echo hi".into(),
        text_sha256: hex_sha256(b"echo hi"),
    }
}

fn finished(seq: u64, exit: Exit) -> Record {
    Record::CommandFinished {
        seq,
        exit,
        stdout_sha256: hex_sha256(b"hi\n"),
        stderr_sha256: hex_sha256(b""),
        stdout: BASE64.encode(b"hi\n"),
        stderr: String::new(),
        truncated: false,
    }
}

fn closed() -> Record {
    Record::SessionClosed {
        reason: "host disconnected".into(),
    }
}

fn records() -> Vec<Record> {
    vec![
        opened(),
        started(1),
        finished(1, Exit::Code(3)),
        started(2),
        finished(2, Exit::TimedOut),
        closed(),
    ]
}

fn write_log(path: &Path, records: &[Record]) -> [u8; 32] {
    let mut writer = AuditWriter::create(path).unwrap();
    let mut last = [0; 32];
    for (i, record) in records.iter().enumerate() {
        last = writer.append(1_000 + i as u64, record).unwrap();
    }
    last
}

fn new_log() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    write_log(&path, &records());
    (dir, path)
}

/// One valid log, written once: every append syncs to disk, which is slow.
fn sample() -> &'static [u8] {
    static SAMPLE: OnceLock<Vec<u8>> = OnceLock::new();
    SAMPLE.get_or_init(|| fs::read(new_log().1).unwrap())
}

fn verify_bytes(bytes: &[u8]) -> Result<Verified, AuditError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    fs::write(&path, bytes).unwrap();
    verify(&path)
}

fn lines(log: &[u8]) -> Vec<&[u8]> {
    log.strip_suffix(b"\n")
        .unwrap()
        .split(|b| *b == b'\n')
        .collect()
}

fn join(lines: &[&[u8]]) -> Vec<u8> {
    lines
        .iter()
        .flat_map(|l| [l, &b"\n"[..]].concat())
        .collect()
}

/// Keys and value types of a JSON value, with the leaf values blanked.
fn shape(value: &Value) -> Value {
    match value {
        Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), shape(v))).collect(),
        Value::Number(_) => Value::from(0),
        Value::String(_) => Value::from(""),
        other => other.clone(),
    }
}

/// Flips one bit and checks the promise of `verify`: the damage is reported,
/// unless it only changed a value inside the last record, in which case the
/// last hash differs from the one the writer returned.
fn check_flip(index: usize, bit: u8) {
    let original = sample();
    let mut damaged = original.to_vec();
    damaged[index] ^= 1 << bit;
    let Ok(verified) = verify_bytes(&damaged) else {
        return;
    };
    let old = lines(original);
    let new = lines(&damaged);
    let last = old.len() - 1;
    assert_eq!(
        new[..last],
        old[..last],
        "undetected: byte {index} bit {bit}"
    );
    let parse = |line: &[u8]| serde_json::from_slice::<Value>(line).unwrap();
    assert_eq!(
        shape(&parse(new[last])),
        shape(&parse(old[last])),
        "undetected: byte {index} bit {bit}"
    );
    // `shape` blanks all strings; these two the chain and the schema protect.
    for pointer in ["/prev", "/record/type"] {
        assert_eq!(
            parse(new[last]).pointer(pointer),
            parse(old[last]).pointer(pointer),
            "undetected: byte {index} bit {bit}"
        );
    }
    assert_ne!(
        verified.last_hash,
        verify_bytes(original).unwrap().last_hash
    );
}

#[test]
fn written_log_verifies() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    let last = write_log(&path, &records());
    let verified = verify(&path).unwrap();
    assert_eq!(verified.records.len(), 6);
    let expected: Vec<(u64, Record)> = (1_000..).zip(records()).collect();
    assert_eq!(verified.records, expected);
    assert_eq!(verified.last_hash, last);
    let log = fs::read(&path).unwrap();
    assert_eq!(<[u8; 32]>::from(Sha256::digest(lines(&log)[5])), last);
}

#[test]
fn lines_have_the_documented_shape_and_chain() {
    let log = sample();
    let all = lines(log);
    let first = std::str::from_utf8(all[0]).unwrap();
    assert!(first.starts_with(&format!(
        "{{\"prev\":\"{}\",\"time\":1000,\"record\":{{\"type\":\"session_opened\",\"side\":\"host\",",
        "0".repeat(64)
    )));
    let second = std::str::from_utf8(all[1]).unwrap();
    assert!(second.starts_with(&format!("{{\"prev\":\"{}\",", hex_sha256(all[0]))));
}

#[test]
fn only_a_log_that_ends_with_session_closed_is_closed() {
    assert!(verify_bytes(sample()).unwrap().closed);
    let cut = verify_bytes(&join(&lines(sample())[..5])).unwrap();
    assert!(!cut.closed);
}

#[test]
fn longest_command_text_can_be_logged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    // A control character is six bytes in JSON: the worst case.
    let record = Record::CommandStarted {
        seq: u64::MAX,
        shell: "powershell".into(),
        text: "\u{1}".repeat(MAX_COMMAND_LEN),
        text_sha256: "0".repeat(64),
    };
    write_log(&path, std::slice::from_ref(&record));
    assert_eq!(verify(&path).unwrap().records, vec![(1_000, record)]);
}

/// The on-disk format, byte for byte. A change here breaks existing logs.
const GOLDEN: &str = concat!(
    r#"{"prev":"0000000000000000000000000000000000000000000000000000000000000000","time":1000,"record":{"type":"session_opened","side":"helper","session_id":"00112233445566778899aabbccddeeff","host_key":"SHA256:host","device_key":"SHA256:device","helper_label":"Dana","verification_code":"123456","relay":"wss://relay.example","elevated":null,"version":"0.1.0"}}"#,
    "\n",
    r#"{"prev":"4161593eae1a168e2e40d398221b17bae41d523189d5c493a3d9a9f119fe8007","time":1001,"record":{"type":"command_started","seq":1,"shell":"sh","text":"echo hi","text_sha256":"1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f"}}"#,
    "\n",
    r#"{"prev":"015bf715cc888a9ad0066a85f4ece1da6889012063f2fd980131469fd686ca77","time":1002,"record":{"type":"command_finished","seq":1,"exit":{"code":3},"stdout_sha256":"2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e","stderr_sha256":"3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d","stdout":"aGkK","stderr":"","truncated":false}}"#,
    "\n",
    r#"{"prev":"6b963607f45e1549869875f1b94e81a99255f2a5147a505446b80ed1ffc3808d","time":1003,"record":{"type":"transfer_started","seq":2,"direction":"to_host","path":"notes/a b.txt","force":true}}"#,
    "\n",
    r#"{"prev":"9a6cfde5857e4c42535c5e43bb7f59993d471a3034ab282dfa229315e50178a8","time":1004,"record":{"type":"transfer_finished","seq":2,"result":"replaced","size":3,"sha256":"4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c4c"}}"#,
    "\n",
    r#"{"prev":"30782b33cc514e3c878ad1c10270209d7ac21ec7b5eb082f22be000146e33bbb","time":1005,"record":{"type":"info_sent","seq":3}}"#,
    "\n",
    r#"{"prev":"056bf1a08bec99060e17a0e3900458ce92da0c91c11aae4f995da9d2d37bf283","time":1006,"record":{"type":"session_closed","reason":"host disconnected"}}"#,
    "\n",
);

/// The golden log as it was while `elevated` was always a boolean. Logs like it
/// are on disk; never changed.
const BOOLEAN_GOLDEN: &str = concat!(
    r#"{"prev":"0000000000000000000000000000000000000000000000000000000000000000","time":1000,"record":{"type":"session_opened","side":"helper","session_id":"00112233445566778899aabbccddeeff","host_key":"SHA256:host","device_key":"SHA256:device","helper_label":"Dana","verification_code":"123456","relay":"wss://relay.example","elevated":true,"version":"0.1.0"}}"#,
    "\n",
    r#"{"prev":"d0d3f4ebb24696d98841b51a6c8984b2b1f23f320d8e2c615d6a4e0a1402441d","time":1001,"record":{"type":"command_started","seq":1,"shell":"sh","text":"echo hi","text_sha256":"1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f"}}"#,
    "\n",
    r#"{"prev":"cd02c25a5db66c9344ef3418b3e7feea086d1b6514811853bbe3ae1823ee950c","time":1002,"record":{"type":"command_finished","seq":1,"exit":{"code":3},"stdout_sha256":"2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e","stderr_sha256":"3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d","stdout":"aGkK","stderr":"","truncated":false}}"#,
    "\n",
    r#"{"prev":"b19cbbfc87c478060e6f881bfaddd27e82f91eb9455d3a9d802070958b46d061","time":1003,"record":{"type":"session_closed","reason":"host disconnected"}}"#,
    "\n",
);

fn golden_records() -> Vec<Record> {
    vec![
        Record::SessionOpened {
            side: Side::Helper,
            session_id: "00112233445566778899aabbccddeeff".into(),
            host_key: "SHA256:host".into(),
            device_key: "SHA256:device".into(),
            helper_label: "Dana".into(),
            verification_code: "123456".into(),
            relay: "wss://relay.example".into(),
            elevated: None,
            version: "0.1.0".into(),
        },
        Record::CommandStarted {
            seq: 1,
            shell: "sh".into(),
            text: "echo hi".into(),
            text_sha256: "1f".repeat(32),
        },
        Record::CommandFinished {
            seq: 1,
            exit: Exit::Code(3),
            stdout_sha256: "2e".repeat(32),
            stderr_sha256: "3d".repeat(32),
            stdout: "aGkK".into(),
            stderr: String::new(),
            truncated: false,
        },
        Record::TransferStarted {
            seq: 2,
            direction: Direction::ToHost,
            path: "notes/a b.txt".into(),
            force: true,
        },
        Record::TransferFinished {
            seq: 2,
            result: TransferResult::Replaced,
            size: 3,
            sha256: "4c".repeat(32),
        },
        Record::InfoSent { seq: 3 },
        Record::SessionClosed {
            reason: "host disconnected".into(),
        },
    ]
}

#[test]
fn golden_log_is_read_and_reproduced_byte_for_byte() {
    let verified = verify_bytes(GOLDEN.as_bytes()).unwrap();
    let expected: Vec<(u64, Record)> = (1_000..).zip(golden_records()).collect();
    assert_eq!(verified.records, expected);
    assert!(verified.closed);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    write_log(&path, &golden_records());
    assert_eq!(fs::read_to_string(&path).unwrap(), GOLDEN);
}

#[test]
fn a_log_from_before_this_change_with_a_boolean_still_verifies() {
    for (written, elevated) in [("true", true), ("false", false)] {
        // Each line carries the hash of the one before it. Changing the flag in
        // the first line would break the chain at the second, so the log with
        // `false` is the first line alone.
        let log = if elevated {
            BOOLEAN_GOLDEN.to_owned()
        } else {
            let first = BOOLEAN_GOLDEN.lines().next().unwrap();
            first.replace(r#""elevated":true"#, r#""elevated":false"#) + "\n"
        };
        assert!(log.contains(&format!(r#""elevated":{written}"#)));
        let verified = verify_bytes(log.as_bytes()).unwrap();
        assert!(matches!(
            verified.records[0].1,
            Record::SessionOpened { elevated: Some(read), .. } if read == elevated
        ));
    }
    // Unknown is written as `null`, never left out.
    let without = BOOLEAN_GOLDEN
        .lines()
        .next()
        .unwrap()
        .replace(r#""elevated":true,"#, "");
    assert!(matches!(
        verify_bytes((without + "\n").as_bytes()),
        Err(AuditError::Malformed { line: 1 })
    ));
}

#[test]
fn a_transfer_and_information_are_recorded_and_verify() {
    let finished = |seq, result| Record::TransferFinished {
        seq,
        result,
        size: u64::MAX,
        sha256: hex_sha256(b"abc"),
    };
    let records = vec![
        opened(),
        Record::TransferStarted {
            seq: 1,
            direction: Direction::FromHost,
            // The longest path, of bytes that JSON writes as six.
            path: "\u{1}".repeat(MAX_TRANSFER_PATH_LEN),
            force: false,
        },
        finished(1, TransferResult::Done),
        finished(2, TransferResult::Replaced),
        finished(3, TransferResult::Failed(Failure::NotFound)),
        Record::InfoSent { seq: 4 },
        closed(),
    ];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    write_log(&path, &records);
    let expected: Vec<(u64, Record)> = (1_000..).zip(records).collect();
    assert_eq!(verify(&path).unwrap().records, expected);

    let written = fs::read_to_string(&path).unwrap();
    for part in [
        r#""direction":"from_host""#,
        r#""result":"done""#,
        r#""result":"replaced""#,
        r#""result":{"failed":"not_found"}"#,
        r#"{"type":"info_sent","seq":4}"#,
    ] {
        assert!(written.contains(part), "{part}");
    }
}

/// The results and reasons are closed sets.
/// What the fuzzer starts from, in both forms of a fingerprint. A log that is refused
/// at a broken chain takes it nowhere.
#[test]
fn the_seeds_of_the_fuzz_target_are_valid_logs() {
    let seeds = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/seeds/audit_log");
    let mut seen = 0;
    for seed in fs::read_dir(seeds).unwrap() {
        let path = seed.unwrap().path();
        let log = verify(&path);
        let log = log.unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        assert_eq!(check_opening(&log), Ok(()), "{}", path.display());
        let Record::SessionOpened { device_key, .. } = &log.records[0].1 else {
            panic!("no opening");
        };
        assert!(DeviceKeyFingerprint::from_record(device_key).is_ok());
        seen += 1;
    }
    assert!(seen >= 4, "{seen} seeds");
}

#[test]
fn an_unknown_transfer_result_is_refused() {
    for json in [r#""failed""#, r#""ok""#, r#"{"failed":"because"}"#] {
        assert!(
            serde_json::from_str::<TransferResult>(json).is_err(),
            "{json}"
        );
    }
}

#[test]
fn exit_json_forms_are_stable() {
    for (exit, json) in [
        (Exit::Code(3), r#"{"code":3}"#),
        (Exit::TimedOut, r#""timed_out""#),
        (Exit::Killed, r#""killed""#),
    ] {
        assert_eq!(serde_json::to_string(&exit).unwrap(), json);
        assert_eq!(serde_json::from_str::<Exit>(json).unwrap(), exit);
    }
}

#[test]
fn create_refuses_existing_file() {
    let (_dir, path) = new_log();
    let before = fs::read(&path).unwrap();
    assert!(matches!(
        AuditWriter::create(&path),
        Err(AuditError::AlreadyExists)
    ));
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn file_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, path) = new_log();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn empty_file_is_reported() {
    assert!(matches!(verify_bytes(b""), Err(AuditError::Empty)));
}

#[test]
fn missing_file_is_an_io_error() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        verify(&dir.path().join("absent")),
        Err(AuditError::Io(_))
    ));
}

#[test]
fn torn_or_blank_lines_are_malformed() {
    let log = sample();
    assert!(matches!(
        verify_bytes(&log[..log.len() - 1]),
        Err(AuditError::Malformed { line: 6 })
    ));
    assert!(matches!(
        verify_bytes(&[log, b"\n"].concat()),
        Err(AuditError::Malformed { line: 7 })
    ));
    assert!(matches!(
        verify_bytes(b"\n"),
        Err(AuditError::Malformed { line: 1 })
    ));
}

#[test]
fn anything_but_the_exact_written_form_is_malformed() {
    let zeros = "0".repeat(64);
    let good = format!(
        r#"{{"prev":"{zeros}","time":1,"record":{{"type":"session_closed","reason":"r"}}}}"#
    );
    assert!(verify_bytes(format!("{good}\n").as_bytes()).is_ok());
    let bad = [
        good.replace(r#""time":1"#, r#""time":1,"extra":2"#),
        good.replace(r#""reason":"r""#, r#""reason":"r","extra":2"#),
        good.replace(r#""reason":"r""#, r#""reason":"r","reason":"r""#),
        good.replace(r#""time":1"#, r#""time": 1"#),
        good.replace(r#""reason":"r""#, r#""reason":"\u0072""#),
        good.replace(r#""time":1,"#, ""),
        good.replace(r#""time":1"#, r#""time":-1"#),
        good.replace(r#""time":1"#, r#""time":-0"#),
        good.replace(r#""time":1"#, r#""time":1.0"#),
        // One more than the largest.
        good.replace(r#""time":1"#, r#""time":18446744073709551616"#),
        format!("\u{feff}{good}"),
        good.replace(&zeros, &"0".repeat(63)),
        good.replace(&zeros, &"A".repeat(64)),
        format!("{good}{good}"),
        format!("{good}\r"),
        "[]".to_owned(),
        "[".repeat(100_000),
    ];
    for line in bad {
        assert!(
            matches!(
                verify_bytes(format!("{line}\n").as_bytes()),
                Err(AuditError::Malformed { line: 1 })
            ),
            "accepted: {:.200}",
            line
        );
    }
}

#[test]
fn a_line_that_is_not_utf_8_is_malformed() {
    let zeros = "0".repeat(64);
    let around =
        format!(r#"{{"prev":"{zeros}","time":1,"record":{{"type":"session_closed","reason":""#);
    // A lone byte, a surrogate, and a letter in more bytes than it needs.
    for wrong in [&b"\xff"[..], b"\xed\xa0\x80", b"\xc1\xb2"] {
        let line = [around.as_bytes(), wrong, b"\"}}\n"].concat();
        assert!(
            matches!(verify_bytes(&line), Err(AuditError::Malformed { line: 1 })),
            "{wrong:?}"
        );
    }
}

#[test]
fn over_long_line_is_malformed() {
    let mut log = sample().to_vec();
    log.extend(std::iter::repeat_n(b'x', MAX_LINE_LEN + 1));
    log.push(b'\n');
    assert!(matches!(
        verify_bytes(&log),
        Err(AuditError::Malformed { line: 7 })
    ));
}

#[test]
fn append_refuses_a_record_verify_would_reject() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    let mut writer = AuditWriter::create(&path).unwrap();
    let huge = Record::SessionClosed {
        reason: "x".repeat(MAX_LINE_LEN),
    };
    assert!(matches!(writer.append(1, &huge), Err(AuditError::Io(_))));
    writer.append(2, &closed()).unwrap();
    assert_eq!(verify(&path).unwrap().records, vec![(2, closed())]);
}

/// The writer and the verifier agree on where the limit lies.
#[test]
fn a_line_of_exactly_the_longest_length_is_written_and_verifies() {
    let dir = tempfile::tempdir().unwrap();
    let closed_because = |length: usize| Record::SessionClosed {
        reason: "x".repeat(length),
    };
    let bare = dir.path().join("bare");
    write_log(&bare, &[closed_because(0)]);
    let overhead = fs::read(&bare).unwrap().len() - 1;

    let path = dir.path().join("log");
    let mut writer = AuditWriter::create(&path).unwrap();
    let longest = closed_because(MAX_LINE_LEN - overhead);
    // The same time as in the bare log, so that only the reason differs.
    writer.append(1_000, &longest).unwrap();
    assert_eq!(fs::read(&path).unwrap().len(), MAX_LINE_LEN + 1);
    assert_eq!(verify(&path).unwrap().records.len(), 1);
}

#[test]
fn largest_capped_output_fits_in_a_line() {
    let mut digest = OutputDigest::new();
    digest.update(&vec![0xff; AUDIT_OUTPUT_CAP + 1]);
    let (hash, kept, truncated) = digest.finish();
    let record = Record::CommandFinished {
        seq: u64::MAX,
        exit: Exit::Code(i32::MIN),
        stdout_sha256: hash.clone(),
        stderr_sha256: hash,
        stdout: kept.clone(),
        stderr: kept,
        truncated,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    write_log(&path, std::slice::from_ref(&record));
    assert_eq!(verify(&path).unwrap().records, vec![(1_000, record)]);
}

#[test]
fn digest_caps_but_hashes_everything() {
    let mut digest = OutputDigest::new();
    digest.update(&vec![7u8; 3 << 20]);
    let (hash, kept, truncated) = digest.finish();
    assert!(truncated);
    assert_eq!(BASE64.decode(kept.as_bytes()).unwrap().len(), 1 << 20);
    assert_eq!(hash, hex_sha256(&vec![7u8; 3 << 20]));
}

#[test]
fn digest_keeps_the_prefix_across_updates() {
    let all: Vec<u8> = (0..=AUDIT_OUTPUT_CAP).map(|i| (i % 251) as u8).collect();
    for (len, expect_truncated) in [(AUDIT_OUTPUT_CAP, false), (AUDIT_OUTPUT_CAP + 1, true)] {
        let mut digest = OutputDigest::new();
        for chunk in all[..len].chunks(4_097) {
            digest.update(chunk);
        }
        digest.update(b"");
        let (hash, kept, truncated) = digest.finish();
        assert_eq!(truncated, expect_truncated);
        assert_eq!(hash, hex_sha256(&all[..len]));
        assert_eq!(
            BASE64.decode(kept.as_bytes()).unwrap(),
            all[..AUDIT_OUTPUT_CAP]
        );
    }
}

#[test]
fn every_single_bit_flip_is_detected_or_only_changes_a_value_in_the_last_record() {
    for index in 0..sample().len() {
        for bit in 0..8 {
            check_flip(index, bit);
        }
    }
}

/// The limit of a hash chain, pinned: nothing follows the last record, so a
/// well-formed change to it, or removing it, verifies with another last hash.
#[test]
fn changes_to_the_end_of_the_log_show_only_in_the_last_hash() {
    let original = verify_bytes(sample()).unwrap();
    let text = String::from_utf8(sample().to_vec()).unwrap();
    let edited = verify_bytes(
        text.replace("host disconnected", "host disconnecteD")
            .as_bytes(),
    )
    .unwrap();
    assert_ne!(edited.last_hash, original.last_hash);
    let shortened = verify_bytes(&join(&lines(sample())[..5])).unwrap();
    assert_eq!(shortened.records.len(), 5);
    assert_ne!(shortened.last_hash, original.last_hash);
}

proptest! {
    #[test]
    fn verify_never_panics_on_arbitrary_bytes(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let _ = verify_bytes(&bytes);
    }

    #[test]
    fn any_single_bit_change_is_detected_or_only_changes_a_value_in_the_last_record(
        index in any::<prop::sample::Index>(),
        bit in 0u8..8,
    ) {
        check_flip(index.index(sample().len()), bit);
    }

    #[test]
    fn dropping_or_swapping_a_line_fails(a in 0usize..5, b in 0usize..6, drop in any::<bool>()) {
        let mut all = lines(sample());
        if drop {
            // `a` is never the last line: see the test of the chain's limit.
            all.remove(a);
        } else {
            prop_assume!(a != b);
            all.swap(a, b);
        }
        let result = verify_bytes(&join(&all));
        let detected = matches!(
            result,
            Err(AuditError::BrokenChain { .. } | AuditError::Malformed { .. })
        );
        prop_assert!(detected);
    }
}

/// A log that was removed or replaced takes no more records, or the session
/// would go on with a record nobody can find.
#[cfg(unix)]
#[test]
fn nothing_is_appended_to_a_removed_log() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    let mut writer = AuditWriter::create(&path).unwrap();
    writer.append(1, &closed()).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(matches!(
        writer.append(2, &closed()),
        Err(AuditError::Io(_))
    ));
    // For good: a file put back later does not revive the writer.
    assert!(matches!(
        writer.append(3, &closed()),
        Err(AuditError::Io(_))
    ));
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn nothing_is_appended_once_another_file_has_the_logs_name() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    let mut writer = AuditWriter::create(&path).unwrap();
    writer.append(1, &closed()).unwrap();
    let kept = dir.path().join("kept");
    std::fs::rename(&path, &kept).unwrap();
    // A copy with the same bytes is another file all the same.
    std::fs::copy(&kept, &path).unwrap();
    let before = std::fs::read(&kept).unwrap();
    assert!(matches!(
        writer.append(2, &closed()),
        Err(AuditError::Io(_))
    ));
    assert_eq!(std::fs::read(&kept).unwrap(), before);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

/// A link in the log's place is another file too, even one that leads back.
#[cfg(unix)]
#[test]
fn nothing_is_appended_through_a_link_in_the_logs_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    let mut writer = AuditWriter::create(&path).unwrap();
    let kept = dir.path().join("kept");
    std::fs::rename(&path, &kept).unwrap();
    std::os::unix::fs::symlink(&kept, &path).unwrap();
    assert!(matches!(
        writer.append(1, &closed()),
        Err(AuditError::Io(_))
    ));
}

/// Windows keeps the name and the content of an open log from others.
#[cfg(windows)]
#[test]
fn an_open_log_can_be_read_but_not_removed_renamed_or_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    let mut writer = AuditWriter::create(&path).unwrap();
    writer.append(1, &closed()).unwrap();
    assert!(std::fs::remove_file(&path).is_err());
    assert!(std::fs::rename(&path, dir.path().join("kept")).is_err());
    assert!(std::fs::OpenOptions::new().write(true).open(&path).is_err());
    writer.append(2, &closed()).unwrap();
    verify(&path).unwrap();
    drop(writer);
    std::fs::remove_file(&path).unwrap();
}

/// A command of the host's user can empty the log or add to it in place; the
/// name and the file stay the same. Windows lets nobody else write to it.
#[cfg(unix)]
#[test]
fn a_log_changed_in_place_takes_no_further_record() {
    use std::io::Write;
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("emptied");
    let mut writer = AuditWriter::create(&path).unwrap();
    writer.append(1, &opened()).unwrap();
    fs::write(&path, "").unwrap();
    assert!(matches!(
        writer.append(2, &started(1)),
        Err(AuditError::Io(_))
    ));
    assert_eq!(fs::read(&path).unwrap(), b"", "nothing more is written");

    let path = dir.path().join("appended");
    let mut writer = AuditWriter::create(&path).unwrap();
    writer.append(1, &opened()).unwrap();
    let mut other = fs::OpenOptions::new().append(true).open(&path).unwrap();
    other.write_all(b"forged\n").unwrap();
    let before = fs::read(&path).unwrap();
    assert!(matches!(
        writer.append(2, &started(1)),
        Err(AuditError::Io(_))
    ));
    assert_eq!(fs::read(&path).unwrap(), before);

    let path = dir.path().join("untouched");
    let mut writer = AuditWriter::create(&path).unwrap();
    for record in records() {
        writer.append(1, &record).unwrap();
    }
}

#[test]
fn the_directory_of_the_logs_is_made_and_what_is_none_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("reachshell").join("audit");
    for _ in 0..2 {
        reach_audit::prepare_directory(&logs).unwrap();
        assert!(logs.is_dir());
    }
    let file = dir.path().join("file");
    fs::write(&file, "").unwrap();
    assert!(reach_audit::prepare_directory(&file).is_err());
}
