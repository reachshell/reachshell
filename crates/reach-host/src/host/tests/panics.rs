//! A panic in the task of a request ends the session, as a disconnect does.
//! Security invariants 5 and 6.

use std::time::Duration;

use data_encoding::{BASE64, HEXLOWER};
use reach_audit::{Exit, Record, TransferResult};
use reach_proto::limits::TRANSFER_BLOCK;
use reach_proto::transfer::{Failure, InfoHeader, PullHeader, PushHeader, Request, encode_request};
use sha2::{Digest, Sha256};
use tokio::time::timeout;

use super::Rig;
use russh::ChannelMsg;

use super::common::{PATIENCE, Reply, collect, header, header_for, native, start};
use crate::runner::tests::{all_gone, both_run, two_processes};
use crate::{EndReason, HostEvent, PanicAt, SpendReason};

/// Longest the end may take: no time limit of the host or the helper is waited out.
const SOON: Duration = Duration::from_secs(10);

/// Takes events to the last one. Gives them.
async fn to_the_end(rig: &mut Rig) -> Vec<HostEvent> {
    timeout(SOON, async {
        let mut events = Vec::new();
        while let Some(event) = rig.events.recv().await {
            events.push(event);
        }
        events
    })
    .await
    .expect("the host ends")
}

/// What the session says of its end, to the person and in the log.
fn assert_the_host_failed(events: &[HostEvent], records: &[Record], under: &str) {
    let [
        ..,
        HostEvent::SessionEnded { reason },
        HostEvent::InviteSpent { reason: spent },
    ] = events
    else {
        panic!("no end: {events:?}");
    };
    assert_eq!(*reason, EndReason::HostFailed);
    assert_eq!(*spent, SpendReason::SessionEnded);
    let Some(Record::SessionClosed { reason }) = records.last() else {
        panic!("not closed: {:?}", records.last());
    };
    let under = format!("the host failed{under}");
    assert_eq!(*reason, under);
}

async fn reply(channel: &mut russh::Channel<russh::client::Msg>) -> Reply {
    timeout(SOON, collect(channel))
        .await
        .expect("the helper waits for an end")
}

fn killed(seq: u64, records: &[Record]) -> bool {
    let end = |record: &Record| matches!(record, Record::CommandFinished { seq: of, exit: Exit::Killed, .. } if *of == seq);
    records.iter().any(end)
}

/// The command that fails and the one beside it: both are killed, and both have
/// an end, in the log and in the live view. The helper of the one that failed is
/// told that it has ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invariant_6_a_panic_in_the_task_of_a_command_ends_the_session() {
    let mut rig = Rig::new(None).await;
    let client = rig.session().await;
    let dir = tempfile::tempdir().unwrap();
    let (beside, own, go) = (
        dir.path().join("beside"),
        dir.path().join("own"),
        dir.path().join("go"),
    );
    let (shell, text) = two_processes(&beside);
    let header = |seq| header_for(seq, &shell.to_string(), 600);
    let _beside = start(&client, &header(1), text.as_bytes()).await;
    let mut pids = both_run(&beside);

    // It says something once it is told to.
    let (_, text) = two_processes(&own);
    let speaks = if cfg!(windows) {
        format!(
            "while (-not (Test-Path '{}')) {{ Start-Sleep -Milliseconds 10 }}\n\
             [Console]::Out.WriteLine('spoken')\nStart-Sleep 60\n",
            go.display()
        )
    } else {
        format!(
            "while [ ! -e '{}' ]; do sleep 0.01; done\necho spoken\nwait\n",
            go.display()
        )
    };
    let stays = native("wait\n", "Start-Sleep 60\n");
    let text = text.strip_suffix(stays).unwrap().to_owned() + &speaks;
    let mut fails = start(&client, &header(2), text.as_bytes()).await;
    pids.extend(both_run(&own));
    rig.handle.plant_a_panic(PanicAt::Work);
    std::fs::write(&go, "").unwrap();

    let reply = reply(&mut fails).await;
    assert_eq!(reply.exit, Some(125), "{reply:?}");
    let events = to_the_end(&mut rig).await;
    all_gone(&pids);
    let records = rig.records();
    assert_the_host_failed(&events, &records, " under command 2");
    for seq in [1, 2] {
        assert!(killed(seq, &records), "{seq}: {records:?}");
        let shown = |event: &HostEvent| matches!(event, HostEvent::CommandFinished { seq: of, exit: Exit::Killed, .. } if *of == seq);
        assert!(events.iter().any(shown), "{seq}: {events:?}");
    }
    // Why, in the record of the one that failed.
    let why = records.iter().find_map(|record| match record {
        Record::CommandFinished { seq: 2, stderr, .. } => Some(stderr),
        _ => None,
    });
    let why = BASE64.decode(why.unwrap().as_bytes()).unwrap();
    assert_eq!(
        String::from_utf8(why).unwrap(),
        "reachshell: the host failed and ended the session\n"
    );
}

/// The end in the log says how much of the file had moved, in both directions.
#[tokio::test]
async fn a_panic_in_the_task_of_a_transfer_ends_the_session() {
    let content = vec![7; TRANSFER_BLOCK + 1];
    for to_host in [true, false] {
        let mut rig = Rig::new(None).await;
        let client = rig.session().await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        let path = file.to_str().unwrap().to_owned();
        let request = if to_host {
            Request::Push(PushHeader {
                seq: 1,
                path,
                size: content.len() as u64,
                force: false,
            })
        } else {
            std::fs::write(&file, &content).unwrap();
            Request::Pull(PullHeader { seq: 1, path })
        };
        rig.handle.plant_a_panic(PanicAt::Work);
        let header = String::from_utf8(encode_request(&request)).unwrap();
        let sent = if to_host { content.as_slice() } else { &[] };
        let mut channel = start(&client, &header, sent).await;
        let reply = reply(&mut channel).await;
        assert_eq!(reply.exit, Some(1), "{reply:?}");

        let events = to_the_end(&mut rig).await;
        let records = rig.records();
        assert_the_host_failed(&events, &records, " under transfer 1");
        let end = records.iter().find_map(|record| match record {
            Record::TransferFinished {
                result,
                size,
                sha256,
                ..
            } => Some((result.clone(), *size, sha256.clone())),
            _ => None,
        });
        let moved = &content[..TRANSFER_BLOCK];
        let hash = HEXLOWER.encode(&Sha256::digest(moved));
        let failed = TransferResult::Failed(Failure::Io);
        assert_eq!(end, Some((failed, moved.len() as u64, hash)), "{to_host}");
        let shown = |event: &HostEvent| matches!(event, HostEvent::TransferFinished { .. });
        assert!(events.iter().any(shown), "{events:?}");
        // Nothing beside the target, and no target.
        let left = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(left, usize::from(!to_host));
    }
}

/// Before a request is in the log there is nothing to end in it.
#[tokio::test]
async fn a_panic_before_the_record_ends_the_session_too() {
    let info = encode_request(&Request::Info(InfoHeader { seq: 1 }));
    let info = String::from_utf8(info).unwrap();
    for header in [info, header(1, 60)] {
        let mut rig = Rig::new(None).await;
        let client = rig.session().await;
        rig.handle.plant_a_panic(PanicAt::Begin);
        let mut channel = start(&client, &header, b"exit 0").await;
        assert_eq!(reply(&mut channel).await.exit, Some(125));
        let events = to_the_end(&mut rig).await;
        let records = rig.records();
        assert_the_host_failed(&events, &records, "");
        assert_eq!(records.len(), 2, "{records:?}");
    }
}

/// Also if what looks after the request goes down with it.
#[tokio::test]
async fn a_task_that_is_lost_ends_the_session() {
    let mut rig = Rig::new(None).await;
    let client = rig.session().await;
    rig.handle.plant_a_panic(PanicAt::Outside);
    let _channel = start(&client, &header(1, 60), b"exit 0").await;
    let events = to_the_end(&mut rig).await;
    assert_the_host_failed(&events, &rig.records(), "");
    assert!(rig.handle.a_request_failed());
}

/// The line is one of its own, also after output that ended without a new line.
/// What is kept of much output does not reach to it; the last record of the
/// session names the command then, as always.
#[tokio::test]
async fn the_log_says_that_the_host_failed_whatever_the_command_wrote() {
    for size in [3, 2 * 1024 * 1024] {
        let mut rig = Rig::new(None).await;
        let client = rig.session().await;
        let dir = tempfile::tempdir().unwrap();
        let go = dir.path().join("go");
        let text = if cfg!(windows) {
            format!(
                "[Console]::Error.Write('x' * {size})\n\
                 while (-not (Test-Path '{}')) {{ Start-Sleep -Milliseconds 10 }}\n\
                 [Console]::Out.WriteLine('spoken')\nStart-Sleep 600\n",
                go.display()
            )
        } else {
            format!(
                "head -c {size} /dev/zero | tr '\\0' x >&2\n\
                 while [ ! -e '{}' ]; do sleep 0.01; done\necho spoken\nsleep 600\n",
                go.display()
            )
        };
        let mut channel = start(&client, &header(1, 900), text.as_bytes()).await;
        let mut errors = 0;
        timeout(PATIENCE, async {
            while errors < size {
                if let Some(ChannelMsg::ExtendedData { data, .. }) = channel.wait().await {
                    errors += data.len();
                }
            }
        })
        .await
        .expect("all of standard error");
        rig.handle.plant_a_panic(PanicAt::Work);
        std::fs::write(&go, "").unwrap();

        let events = to_the_end(&mut rig).await;
        let records = rig.records();
        assert_the_host_failed(&events, &records, " under command 1");
        let end = records.iter().find_map(|record| match record {
            Record::CommandFinished {
                stderr, truncated, ..
            } => Some((BASE64.decode(stderr.as_bytes()).unwrap(), *truncated)),
            _ => None,
        });
        let (kept, truncated) = end.unwrap();
        assert_eq!(truncated, size > 3);
        if !truncated {
            assert_eq!(
                String::from_utf8(kept).unwrap(),
                "xxx\nreachshell: the host failed and ended the session\n"
            );
        }
    }
}

/// Whatever else is the reason in the end, the program can know that it failed.
#[tokio::test]
async fn a_request_that_failed_is_known_also_if_the_log_fails_after_it() {
    // The session and the start of the command, not its end.
    let mut rig = Rig::new(Some(2)).await;
    let client = rig.session().await;
    assert!(!rig.handle.a_request_failed());
    rig.handle.plant_a_panic(PanicAt::Work);
    let _channel = start(&client, &header(1, 60), b"echo spoken").await;
    assert_eq!(rig.ended().await.0, EndReason::AuditFailed);
    assert!(rig.handle.a_request_failed());
}

/// The step owned what it broke: that transfer fails, with a record of it, and the
/// session goes on.
#[tokio::test]
async fn a_panic_in_a_step_on_the_disk_fails_only_that_step() {
    let mut rig = Rig::new(None).await;
    let client = rig.session().await;
    let dir = tempfile::tempdir().unwrap();
    let push = encode_request(&Request::Push(PushHeader {
        seq: 1,
        path: dir.path().join("file").to_str().unwrap().to_owned(),
        size: 1,
        force: false,
    }));
    rig.handle.plant_a_panic(PanicAt::Disk);
    let push = String::from_utf8(push).unwrap();
    let mut channel = start(&client, &push, b"x").await;
    assert_eq!(reply(&mut channel).await.exit, Some(1));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

    let mut channel = start(&client, &header(2, 60), b"exit 0").await;
    assert_eq!(reply(&mut channel).await.exit, Some(0));
    assert!(!rig.handle.a_request_failed());
    rig.handle.disconnect().await;
    assert_eq!(rig.ended().await.0, EndReason::HostDisconnected);
    let io = TransferResult::Failed(Failure::Io);
    let failed = |record: &Record| matches!(record, Record::TransferFinished { result, .. } if *result == io);
    assert!(rig.records().iter().any(failed));
}
