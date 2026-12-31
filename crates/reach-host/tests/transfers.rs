//! Transfers of one file and requests for information, over a whole host with a
//! raw SSH client that sends exactly what a test tells it to.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::disallowed_methods
)]

mod common;
#[path = "common/rig.rs"]
mod rig;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{
    Client, PATIENCE, Reply, STALL, code, collect, handshake_with_window, header, run, sign_in,
};
use reach_audit::{Record, TransferResult};
use reach_host::{Decision, EndReason, HostEvent, SpendReason};
use reach_proto::limits::{
    HELPER_SEND_TIMEOUT, MAX_CONCURRENT_COMMANDS, MAX_REFUSED_COMMANDS, MAX_TRANSFER_PATH_LEN,
    MAX_TRANSFER_SIZE, OUTPUT_EVENT_RESERVE, TRANSFER_BLOCK, TRANSFER_IDLE_LIMIT,
};
use reach_proto::transfer::{
    ACK, Direction, Failure, HostInfo, InfoHeader, PullHeader, PushHeader, REPLACED_LINE, Request,
    encode_request,
};
use rig::{Rig, flood_with_small_pieces, longest_text, sha, tasks_come_to};
use russh::client::Msg;
use sha2::{Digest, Sha256};
use tokio::time::{Instant, sleep, timeout};

type Channel = russh::Channel<Msg>;

/// What a transfer that failed before any content reports.
const NOTHING: &[u8] = b"";

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

fn push_header(seq: u64, path: &Path, size: usize, force: bool) -> Vec<u8> {
    encode_request(&Request::Push(PushHeader {
        seq,
        path: text(path),
        size: size as u64,
        force,
    }))
}

fn pull_header(seq: u64, path: &Path) -> Vec<u8> {
    let path = text(path);
    encode_request(&Request::Pull(PullHeader { seq, path }))
}

fn info_header(seq: u64) -> Vec<u8> {
    encode_request(&Request::Info(InfoHeader { seq }))
}

/// Content in which no two blocks are the same: each begins with its number.
fn content(size: usize) -> Vec<u8> {
    let byte = |at: usize| {
        let (block, within) = (at / TRANSFER_BLOCK, at % TRANSFER_BLOCK);
        match (block as u64).to_be_bytes().get(within) {
            Some(&of_the_number) => of_the_number,
            None => (block + at * 7) as u8,
        }
    };
    (0..size).map(byte).collect()
}

fn sha256(content: &[u8]) -> [u8; 32] {
    Sha256::digest(content).into()
}

/// What a sender puts on the wire: the content and its hash.
fn stream(content: &[u8]) -> Vec<u8> {
    [content, &sha256(content)].concat()
}

async fn open(client: &Client, header: Vec<u8>) -> Channel {
    let channel = client.channel_open_session().await.expect("a channel");
    channel.exec(true, header).await.unwrap();
    channel
}

/// A push whose whole stream is `sent`, without waiting for acknowledgements.
async fn push(client: &Client, header: Vec<u8>, sent: &[u8]) -> Reply {
    let mut channel = open(client, header).await;
    // The host may have refused already; the reply tells.
    let _ = channel.data(sent).await;
    let _ = channel.eof().await;
    collect(&mut channel).await
}

/// Reads until `done` says that enough has come.
async fn until(channel: &mut Channel, reply: &mut Reply, done: impl Fn(&Reply) -> bool) {
    timeout(PATIENCE, async {
        while !done(reply) {
            reply.take(channel.wait().await.expect("the channel stays open"));
        }
    })
    .await
    .expect("in time");
}

/// The blocks that are complete in the first `got` bytes of `size`.
fn blocks(got: usize, size: usize) -> usize {
    if got >= size {
        size.div_ceil(TRANSFER_BLOCK)
    } else {
        got / TRANSFER_BLOCK
    }
}

/// A pull that acknowledges what it gets, as a helper does.
async fn pull(client: &Client, seq: u64, path: &Path) -> Reply {
    let mut channel = open(client, pull_header(seq, path)).await;
    let mut reply = Reply::default();
    let mut acknowledged = 0;
    timeout(PATIENCE, async {
        while let Some(message) = channel.wait().await {
            reply.take(message);
            let Some((size, rest)) = reply.stdout.split_first_chunk::<8>() else {
                continue;
            };
            let size = usize::try_from(u64::from_be_bytes(*size)).unwrap();
            let due = blocks(rest.len(), size) - acknowledged;
            if due > 0 {
                // The last ones may come after the host has closed.
                let _ = channel.data(&vec![ACK; due][..]).await;
                acknowledged += due;
            }
        }
    })
    .await
    .expect("the host closes the channel");
    reply
}

/// The content of a pull that arrived whole.
fn pulled(reply: &Reply) -> &[u8] {
    assert_eq!(reply.exit, Some(0), "{:?}", said(reply));
    let (size, rest) = reply.stdout.split_first_chunk::<8>().unwrap();
    let (content, hash) = rest.split_last_chunk::<32>().unwrap();
    assert_eq!(u64::from_be_bytes(*size), content.len() as u64);
    assert_eq!(hash, Sha256::digest(content).as_slice());
    content
}

fn said(reply: &Reply) -> String {
    String::from_utf8_lossy(&reply.stderr).into_owned()
}

/// The result of a transfer that failed for this reason.
#[track_caller]
fn assert_failed(reply: &Reply, failure: Failure) {
    assert_eq!(said(reply), format!("{}\n", failure.line()));
    assert_eq!(reply.accepted, Some(true));
    assert_eq!(reply.exit, Some(1));
    assert!(reply.eof && reply.closed);
}

fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn directory() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[derive(Debug, PartialEq)]
struct Started {
    direction: Direction,
    path: String,
    size: Option<u64>,
    force: bool,
}

#[derive(Debug, PartialEq)]
struct Finished {
    result: TransferResult,
    size: u64,
    sha256: String,
}

fn finished(result: TransferResult, content: &[u8]) -> Finished {
    Finished {
        result,
        size: content.len() as u64,
        sha256: sha(content),
    }
}

fn failed(failure: Failure, content: &[u8]) -> Finished {
    finished(TransferResult::Failed(failure), content)
}

/// The two events of transfer `wanted`, which have to be the next ones.
async fn shown(rig: &mut Rig, wanted: u64) -> (Started, Finished) {
    let started = match rig.event().await {
        HostEvent::TransferStarted {
            seq,
            direction,
            path,
            size,
            force,
        } => {
            assert_eq!(seq, wanted);
            Started {
                direction,
                path,
                size,
                force,
            }
        }
        other => panic!("{other:?}"),
    };
    (started, shown_end(rig, wanted).await)
}

async fn shown_end(rig: &mut Rig, wanted: u64) -> Finished {
    match rig.event().await {
        HostEvent::TransferFinished {
            seq,
            result,
            size,
            sha256,
        } => {
            assert_eq!(seq, wanted);
            Finished {
                result,
                size,
                sha256,
            }
        }
        other => panic!("{other:?}"),
    }
}

/// The two records of transfer `wanted`.
fn recorded(records: &[Record], wanted: u64) -> (Started, Finished) {
    let mut found = records.iter().filter(|record| {
        matches!(record,
            Record::TransferStarted { seq, .. } | Record::TransferFinished { seq, .. }
                if *seq == wanted)
    });
    let started = match found.next() {
        Some(Record::TransferStarted {
            direction,
            path,
            force,
            ..
        }) => Started {
            direction: *direction,
            path: path.clone(),
            // The log has the size of what came, not of what was stated.
            size: None,
            force: *force,
        },
        other => panic!("{other:?}"),
    };
    let ended = match found.next() {
        Some(Record::TransferFinished {
            result,
            size,
            sha256,
            ..
        }) => Finished {
            result: result.clone(),
            size: *size,
            sha256: sha256.clone(),
        },
        other => panic!("{other:?}"),
    };
    assert_eq!(found.next(), None);
    (started, ended)
}

/// Ends the session from the helper's side and returns the log.
async fn end(mut rig: Rig, client: Client) -> Vec<Record> {
    client
        .disconnect(russh::Disconnect::ByApplication, "", "")
        .await
        .unwrap();
    rig.ends_with(EndReason::HelperDisconnected, SpendReason::SessionEnded)
        .await;
    rig.records()
}

#[tokio::test]
async fn a_push_arrives_and_is_shown_and_logged() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    // No block, less than one, exactly one, and some with a short last one.
    let sizes = [0, 1, TRANSFER_BLOCK, 3 * TRANSFER_BLOCK + 5];
    for (seq, size) in (1..).zip(sizes) {
        let target = dir.path().join(format!("file {size}"));
        let sent = content(size);
        let reply = push(
            &client,
            push_header(seq, &target, size, false),
            &stream(&sent),
        )
        .await;
        assert_eq!((said(&reply).as_str(), reply.exit), ("", Some(0)));
        assert_eq!(reply.accepted, Some(true));
        assert!(reply.eof && reply.closed);
        assert_eq!(reply.stdout, vec![ACK; blocks(size, size)], "{size}");
        assert!(std::fs::read(&target).unwrap() == sent, "{size}");
        let started = Started {
            direction: Direction::ToHost,
            path: text(&target),
            size: Some(size as u64),
            force: false,
        };
        let ended = finished(TransferResult::Done, &sent);
        assert_eq!(shown(&mut rig, seq).await, (started, ended));
    }
    assert_eq!(names(dir.path()).len(), sizes.len(), "nothing else is left");
    let records = end(rig, client).await;
    for (seq, size) in (1..).zip(sizes) {
        let started = Started {
            direction: Direction::ToHost,
            path: text(&dir.path().join(format!("file {size}"))),
            size: None,
            force: false,
        };
        let ended = finished(TransferResult::Done, &content(size));
        assert_eq!(recorded(&records, seq), (started, ended));
    }
}

#[tokio::test]
async fn a_pull_is_sent_and_shown_and_logged() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let sizes = [0, 1, TRANSFER_BLOCK, 3 * TRANSFER_BLOCK + 5];
    let started = |size: usize| Started {
        direction: Direction::FromHost,
        path: text(&dir.path().join(format!("file {size}"))),
        size: None,
        force: false,
    };
    for (seq, size) in (1..).zip(sizes) {
        let source = dir.path().join(format!("file {size}"));
        std::fs::write(&source, content(size)).unwrap();
        let reply = pull(&client, seq, &source).await;
        assert_eq!(reply.accepted, Some(true));
        assert!(pulled(&reply) == content(size), "{size}");
        assert!(reply.eof && reply.closed && reply.stderr.is_empty());
        let ended = finished(TransferResult::Done, &content(size));
        assert_eq!(shown(&mut rig, seq).await, (started(size), ended));
    }
    let records = end(rig, client).await;
    for (seq, size) in (1..).zip(sizes) {
        let ended = finished(TransferResult::Done, &content(size));
        assert_eq!(recorded(&records, seq), (started(size), ended));
    }
}

/// More than may be on the way at once, in both directions.
#[tokio::test]
async fn a_file_larger_than_the_blocks_on_the_way_goes_both_ways() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let target = dir.path().join("large");
    let sent = content(40 * TRANSFER_BLOCK + 1);
    let mut channel = open(&client, push_header(1, &target, sent.len(), false)).await;
    let mut reply = Reply::default();
    for (n, block) in stream(&sent).chunks(TRANSFER_BLOCK).enumerate() {
        until(&mut channel, &mut reply, |reply| {
            reply.stdout.len() + 16 > n.min(40)
        })
        .await;
        channel.data(block).await.unwrap();
    }
    channel.eof().await.unwrap();
    let rest = collect(&mut channel).await;
    assert_eq!((said(&rest).as_str(), rest.exit), ("", Some(0)));
    assert!(std::fs::read(&target).unwrap() == sent);

    let reply = pull(&client, 2, &target).await;
    assert!(pulled(&reply) == sent);
}

/// The whole push is on its way while the host person has not decided: the
/// helper sends header and content as soon as it has a channel. It is that push,
/// and not a missing one, that writes nothing: approved, the same one arrives.
#[tokio::test]
async fn a_push_before_approval_writes_nothing() {
    for approved in [false, true] {
        let mut rig = Rig::new().await;
        let mut client = rig.client().await;
        assert!(sign_in(&mut client, rig.secret()).await);
        assert!(matches!(
            rig.event().await,
            HostEvent::ApprovalRequested { .. }
        ));
        let dir = directory();
        let target = dir.path().join("file");
        let header = push_header(1, &target, 3, false);
        let mut pushed = Box::pin(async {
            let mut channel = client.channel_open_session().await.ok()?;
            channel.exec(true, header).await.ok()?;
            channel.data(stream(b"new").as_slice()).await.ok()?;
            channel.eof().await.ok()?;
            Some(collect(&mut channel).await)
        });
        let early = timeout(Duration::from_millis(500), &mut pushed).await;
        assert!(early.is_err(), "answered before approval: {early:?}");
        assert_eq!(names(dir.path()), [""; 0]);
        if approved {
            rig.handle.decide(Decision::Code(code())).await;
            // The next event: nothing of the push was shown before it.
            assert!(matches!(rig.event().await, HostEvent::SessionActive { .. }));
            assert_eq!(pushed.await.unwrap().exit, Some(0));
            assert_eq!(std::fs::read(&target).unwrap(), b"new");
        } else {
            rig.handle.decide(Decision::Deny).await;
            assert!(pushed.await.is_none(), "the held channel was accepted");
            let before = rig
                .ends_with(EndReason::HostDisconnected, SpendReason::Denied)
                .await;
            assert!(before.is_empty(), "{before:?}");
            assert_eq!(names(dir.path()), [""; 0]);
        }
    }
}

#[tokio::test]
async fn an_existing_file_is_replaced_only_if_asked() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let target = dir.path().join("file");
    std::fs::write(&target, b"old").unwrap();
    let refused = push(&client, push_header(1, &target, 3, false), &stream(b"new")).await;
    assert_failed(&refused, Failure::Exists);
    assert_eq!(std::fs::read(&target).unwrap(), b"old");
    let ended = shown(&mut rig, 1).await.1;
    assert_eq!(ended, failed(Failure::Exists, NOTHING));

    let reply = push(&client, push_header(2, &target, 3, true), &stream(b"new")).await;
    assert_eq!((said(&reply).as_str(), reply.exit), ("", Some(0)));
    let result = [&[ACK], REPLACED_LINE.as_bytes(), b"\n"].concat();
    assert_eq!(reply.stdout, result, "the acknowledgement, then the line");
    assert_eq!(std::fs::read(&target).unwrap(), b"new");
    let (started, ended) = shown(&mut rig, 2).await;
    assert!(started.force);
    assert_eq!(ended, finished(TransferResult::Replaced, b"new"));
    assert_eq!(names(dir.path()), ["file"]);
    let records = end(rig, client).await;
    let (started, ended) = recorded(&records, 2);
    assert!(started.force);
    assert_eq!(ended.result, TransferResult::Replaced);
}

/// Allowed to replace is not replaced.
#[tokio::test]
async fn a_push_that_replaced_nothing_does_not_say_so() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let target = dir.path().join("file");
    let reply = push(&client, push_header(1, &target, 3, true), &stream(b"new")).await;
    assert_eq!((said(&reply).as_str(), reply.exit), ("", Some(0)));
    assert_eq!(reply.stdout, [ACK]);
    let ended = shown(&mut rig, 1).await.1;
    assert_eq!(ended, finished(TransferResult::Done, b"new"));
}

/// What is known before any content is said at once, shown and logged like any
/// transfer.
#[tokio::test]
async fn what_can_be_refused_at_once_is_and_is_shown_and_logged() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let missing = dir.path().join("missing");
    let large = dir.path().join("large");
    let file = std::fs::File::create(&large).unwrap();
    file.set_len(MAX_TRANSFER_SIZE + 1).unwrap();
    let cases = [
        (
            push_header(1, &missing.join("file"), 1, false),
            Failure::NoParent,
        ),
        (push_header(2, dir.path(), 1, true), Failure::IsADirectory),
        (pull_header(3, &missing), Failure::NotFound),
        (pull_header(4, dir.path()), Failure::NotAFile),
        (pull_header(5, &large), Failure::TooLarge),
    ];
    for (seq, (header, failure)) in (1..).zip(cases.clone()) {
        // Nothing is sent: the host does not wait for it.
        let reply = collect(&mut open(&client, header).await).await;
        assert_failed(&reply, failure);
        assert!(reply.stdout.is_empty(), "no size before a failure");
        assert_eq!(shown(&mut rig, seq).await.1, failed(failure, NOTHING));
    }
    assert_eq!(names(dir.path()), ["large"]);
    let records = end(rig, client).await;
    for (seq, (_, failure)) in (1..).zip(cases) {
        assert_eq!(recorded(&records, seq).1, failed(failure, NOTHING));
    }
}

/// Commands start in the home directory, and so does a relative path.
#[cfg(unix)]
#[tokio::test]
async fn a_relative_path_is_taken_from_the_home_directory() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    std::fs::write(dir.path().join("file"), b"found").unwrap();
    let home = std::env::home_dir().unwrap().canonicalize().unwrap();
    let up: PathBuf = home.components().skip(1).map(|_| "..").collect();
    let down = dir.path().canonicalize().unwrap();
    let named = up.join(down.strip_prefix("/").unwrap()).join("file");
    assert!(named.is_relative());
    assert_eq!(pulled(&pull(&client, 1, &named).await), b"found");
    assert_eq!(shown(&mut rig, 1).await.0.path, text(&named));
}

/// The session goes on and nothing is in the directory after a push that failed
/// with a mismatch, having written `arrived`.
async fn assert_nothing_came(rig: &mut Rig, client: &Client, dir: &Path, seq: u64, arrived: &[u8]) {
    let ended = shown(rig, seq).await.1;
    assert_eq!(ended, failed(Failure::Mismatch, arrived));
    assert_eq!(names(dir), [""; 0]);
    let after = collect(&mut open(client, info_header(seq + 1)).await).await;
    assert_eq!(after.exit, Some(0), "the session lives on");
    assert!(matches!(rig.event().await, HostEvent::InfoSent { .. }));
}

#[tokio::test]
async fn a_push_with_a_wrong_hash_leaves_nothing_and_says_mismatch() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let target = dir.path().join("file");
    let sent = content(TRANSFER_BLOCK + 9);
    let mut wrong = stream(&sent);
    *wrong.last_mut().unwrap() ^= 1;
    let reply = push(&client, push_header(1, &target, sent.len(), false), &wrong).await;
    assert_failed(&reply, Failure::Mismatch);
    assert_nothing_came(&mut rig, &client, dir.path(), 1, &sent).await;
}

#[tokio::test]
async fn a_push_cut_short_leaves_nothing() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let target = dir.path().join("file");
    let sent = content(TRANSFER_BLOCK + 9);
    let whole = stream(&sent);
    // In the content, before the hash, and within it.
    let cuts = [
        0,
        TRANSFER_BLOCK,
        TRANSFER_BLOCK + 3,
        sent.len(),
        whole.len() - 1,
    ];
    let mut seq = 1;
    for cut in cuts {
        let header = push_header(seq, &target, sent.len(), false);
        let reply = push(&client, header, &whole[..cut]).await;
        assert_failed(&reply, Failure::Mismatch);
        let arrived = &sent[..cut.min(sent.len())];
        assert_nothing_came(&mut rig, &client, dir.path(), seq, arrived).await;
        seq += 2;
    }
    // Without the end of file, a closed channel is a cut too, wherever it is.
    for cut in [TRANSFER_BLOCK, whole.len()] {
        let header = push_header(seq, &target, sent.len(), false);
        let mut channel = open(&client, header).await;
        channel.data(&whole[..cut]).await.unwrap();
        let written = blocks(cut, sent.len());
        let mut reply = Reply::default();
        until(&mut channel, &mut reply, |reply| {
            reply.stdout.len() == written
        })
        .await;
        channel.close().await.unwrap();
        let arrived = &sent[..cut.min(sent.len())];
        assert_nothing_came(&mut rig, &client, dir.path(), seq, arrived).await;
        seq += 2;
    }
}

#[tokio::test]
async fn a_push_with_more_bytes_than_stated_fails() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let target = dir.path().join("file");
    let mut long = stream(b"content");
    long.push(0);
    // The end of the file is not waited for.
    let mut channel = open(&client, push_header(1, &target, 7, false)).await;
    channel.data(&long[..]).await.unwrap();
    let reply = collect(&mut channel).await;
    assert_failed(&reply, Failure::Mismatch);
    let ended = shown(&mut rig, 1).await.1;
    assert_eq!(ended.result, TransferResult::Failed(Failure::Mismatch));
    assert_eq!(names(dir.path()), [""; 0]);
}

/// One thread for everything that blocks, so that a test can hold the disk by
/// holding that thread. The holding ends with the returned sender.
fn on_one_disk_thread(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap()
        .block_on(test);
}

fn hold_the_disk() -> std::sync::mpsc::Sender<()> {
    let (release, held) = std::sync::mpsc::channel();
    tokio::task::spawn_blocking(move || held.recv());
    release
}

/// Returns once the host has handled everything `client` sent before.
async fn all_handled(client: &Client) {
    let mut channel = open(client, b"not a header".to_vec()).await;
    let mut reply = Reply::default();
    until(&mut channel, &mut reply, |reply| reply.accepted.is_some()).await;
    assert_eq!(reply.accepted, Some(false));
}

/// How much the host holds then is checked beside the code, in `transfer.rs`.
#[test]
fn a_sender_that_ignores_acknowledgements_is_failed_and_memory_stays_bounded() {
    on_one_disk_thread(async {
        let mut rig = Rig::new().await;
        let client = rig.session().await;
        let dir = directory();
        let sent = content(20 * TRANSFER_BLOCK);
        for (seq, overrun) in [(1, 0), (2, 1), (3, 3 * TRANSFER_BLOCK)] {
            let target = dir.path().join(format!("file {seq}"));
            let header = push_header(seq, &target, sent.len(), false);
            let mut channel = open(&client, header).await;
            assert!(matches!(
                rig.event().await,
                HostEvent::TransferStarted { .. }
            ));
            let held = hold_the_disk();
            let ahead = 16 * TRANSFER_BLOCK + overrun;
            channel.data(&sent[..ahead]).await.unwrap();
            all_handled(&client).await;
            drop(held);
            if overrun > 0 {
                assert_failed(&collect(&mut channel).await, Failure::Overrun);
                let ended = shown_end(&mut rig, seq).await;
                assert_eq!(ended.result, TransferResult::Failed(Failure::Overrun));
                assert_eq!(names(dir.path()), ["file 1"]);
                continue;
            }
            // Sixteen blocks are allowed: the rest follows and all is well.
            let mut reply = Reply::default();
            until(&mut channel, &mut reply, |reply| reply.stdout.len() == 16).await;
            channel.data(&stream(&sent)[ahead..]).await.unwrap();
            channel.eof().await.unwrap();
            assert_eq!(collect(&mut channel).await.exit, Some(0));
            let ended = shown_end(&mut rig, seq).await;
            assert_eq!(ended, finished(TransferResult::Done, &sent));
        }
    });
}

/// A disk that does not come back holds a transfer no longer than a helper that
/// says nothing, and what it still does later changes nothing at the target.
#[test]
fn a_disk_that_stands_still_fails_the_transfer() {
    on_one_disk_thread(async {
        let mut rig = Rig::new().await;
        let client = rig.session().await;
        let dir = directory();
        let sent = content(TRANSFER_BLOCK + 1);
        let whole = stream(&sent);
        // Held while content is written, and when only the end is left to do.
        for (seq, before, written) in [(1, TRANSFER_BLOCK, 1), (2, sent.len(), 2)] {
            let target = dir.path().join("file");
            let mut channel = open(&client, push_header(seq, &target, sent.len(), false)).await;
            channel.data(&whole[..before]).await.unwrap();
            let mut reply = Reply::default();
            until(&mut channel, &mut reply, |reply| {
                reply.stdout.len() == written
            })
            .await;
            let held = hold_the_disk();
            channel.data(&whole[before..]).await.unwrap();
            channel.eof().await.unwrap();
            all_handled(&client).await;
            tokio::time::pause();
            tokio::time::advance(TRANSFER_IDLE_LIMIT + Duration::from_secs(1)).await;
            tokio::time::resume();
            // The task sees the limit before the disk is back.
            all_handled(&client).await;
            drop(held);
            until(&mut channel, &mut reply, |reply| reply.closed).await;
            assert_failed(&reply, Failure::Stalled);
            let ended = shown(&mut rig, seq).await.1;
            assert_eq!(ended, failed(Failure::Stalled, &sent[..before]));
            // The disk works off what waited for it in order.
            tokio::task::spawn_blocking(|| ()).await.unwrap();
            assert_eq!(names(dir.path()), [""; 0]);
        }
    });
}

/// The host person may end the session, or the helper take the push back, while
/// the finished content is still on its way to the disk. The file does not get
/// its name afterwards.
#[test]
fn a_push_ended_while_its_content_is_saved_does_not_appear() {
    on_one_disk_thread(async {
        for by_the_host in [true, false] {
            let mut rig = Rig::new().await;
            let client = rig.session().await;
            let dir = directory();
            let target = dir.path().join("file");
            std::fs::write(&target, b"old").unwrap();
            let sent = content(TRANSFER_BLOCK);
            let mut channel = open(&client, push_header(1, &target, sent.len(), true)).await;
            channel.data(sent.as_slice()).await.unwrap();
            let mut reply = Reply::default();
            until(&mut channel, &mut reply, |reply| reply.stdout.len() == 1).await;
            let held = hold_the_disk();
            channel.data(sha256(&sent).as_slice()).await.unwrap();
            channel.eof().await.unwrap();
            all_handled(&client).await;
            if by_the_host {
                rig.handle.disconnect().await;
                // Long enough for every task of the session to know.
                sleep(Duration::from_secs(1)).await;
            } else {
                channel.signal(russh::Sig::TERM).await.unwrap();
                all_handled(&client).await;
            }
            drop(held);
            let ended = shown(&mut rig, 1).await.1;
            assert_eq!(ended, failed(Failure::Mismatch, &sent));
            assert_eq!(names(dir.path()), ["file"]);
            assert_eq!(std::fs::read(&target).unwrap(), b"old");
        }
    });
}

/// The search for shells is a step on the disk like any other.
#[test]
fn information_a_disk_that_stands_still_holds_back_is_given_up() {
    on_one_disk_thread(async {
        let mut rig = Rig::new().await;
        let client = rig.session().await;
        // The record is written on the same thread, and is let through: the
        // second holding is queued behind it and before the search.
        let before = hold_the_disk();
        let mut channel = open(&client, info_header(1)).await;
        all_handled(&client).await;
        let _held = hold_the_disk();
        drop(before);
        assert!(matches!(rig.event().await, HostEvent::InfoSent { .. }));
        all_handled(&client).await;
        tokio::time::pause();
        tokio::time::advance(TRANSFER_IDLE_LIMIT + Duration::from_secs(1)).await;
        tokio::time::resume();
        let reply = collect(&mut channel).await;
        assert_eq!(
            (said(&reply).as_str(), reply.exit),
            (
                "reachshell: the host could not run the command\n",
                Some(125)
            )
        );
        assert_eq!(reply.stdout, NOTHING);
    });
}

/// Reads a channel to its end, however long that takes on a clock that jumps.
async fn collect_late(channel: &mut Channel) -> Reply {
    let mut reply = Reply::default();
    while let Some(message) = timeout(5 * TRANSFER_IDLE_LIMIT, channel.wait())
        .await
        .expect("the host gives the transfer up")
    {
        reply.take(message);
    }
    reply
}

#[tokio::test(start_paused = true)]
async fn a_transfer_without_progress_for_sixty_seconds_fails_and_frees_its_place() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let soon = Duration::from_secs(5);

    let target = dir.path().join("file");
    let began = Instant::now();
    let mut channel = open(&client, push_header(1, &target, TRANSFER_BLOCK, false)).await;
    channel.data(&b"half a block"[..]).await.unwrap();
    // A few bytes now and then are no progress: only a block is.
    sleep(TRANSFER_IDLE_LIMIT / 2).await;
    channel.data(&b"and a bit"[..]).await.unwrap();
    let reply = collect_late(&mut channel).await;
    assert_failed(&reply, Failure::Stalled);
    let took = began.elapsed();
    assert!(took >= TRANSFER_IDLE_LIMIT && took < TRANSFER_IDLE_LIMIT + soon);
    assert_eq!(
        shown(&mut rig, 1).await.1,
        failed(Failure::Stalled, NOTHING)
    );
    assert_eq!(names(dir.path()), [""; 0]);

    let source = dir.path().join("source");
    let sent = content(20 * TRANSFER_BLOCK);
    std::fs::write(&source, &sent).unwrap();
    let began = Instant::now();
    let mut channel = open(&client, pull_header(2, &source)).await;
    let reply = collect_late(&mut channel).await;
    assert_failed(&reply, Failure::Stalled);
    let took = began.elapsed();
    assert!(took >= TRANSFER_IDLE_LIMIT && took < TRANSFER_IDLE_LIMIT + soon);
    // No more than may be on the way was sent.
    assert!(reply.stdout[8..] == sent[..16 * TRANSFER_BLOCK]);
    let ended = shown(&mut rig, 2).await.1;
    assert_eq!(
        ended,
        failed(Failure::Stalled, &sent[..16 * TRANSFER_BLOCK])
    );
    tasks_come_to(&rig, 0).await;
}

/// The limit is on standing still, not on how long the whole takes.
#[tokio::test(start_paused = true)]
async fn a_slow_transfer_that_moves_is_not_given_up() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let nearly = TRANSFER_IDLE_LIMIT - Duration::from_secs(5);
    let source = dir.path().join("source");
    let sent = content(19 * TRANSFER_BLOCK);
    std::fs::write(&source, &sent).unwrap();
    let mut channel = open(&client, pull_header(1, &source)).await;
    for _ in 0..3 {
        sleep(nearly).await;
        channel.data(&[ACK][..]).await.unwrap();
    }
    let reply = collect_late(&mut channel).await;
    assert!(pulled(&reply) == sent);

    let target = dir.path().join("target");
    let sent = content(3 * TRANSFER_BLOCK);
    let mut channel = open(&client, push_header(2, &target, sent.len(), false)).await;
    for piece in stream(&sent).chunks(TRANSFER_BLOCK) {
        sleep(nearly).await;
        channel.data(piece).await.unwrap();
    }
    channel.eof().await.unwrap();
    assert_eq!(collect_late(&mut channel).await.exit, Some(0));
    assert_eq!(shown(&mut rig, 1).await.1.result, TransferResult::Done);
    assert_eq!(shown(&mut rig, 2).await.1.result, TransferResult::Done);
}

#[tokio::test]
async fn a_receiver_that_says_anything_but_acknowledged_is_failed() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let source = dir.path().join("source");
    std::fs::write(&source, content(40 * TRANSFER_BLOCK)).unwrap();
    // Another byte, and more acknowledgements than there were blocks.
    for (seq, answer) in [(1, vec![ACK, b'!']), (2, vec![ACK; 17])] {
        let mut channel = open(&client, pull_header(seq, &source)).await;
        let mut reply = Reply::default();
        until(&mut channel, &mut reply, |reply| {
            reply.stdout.len() == 8 + 16 * TRANSFER_BLOCK
        })
        .await;
        channel.data(&answer[..]).await.unwrap();
        until(&mut channel, &mut reply, |reply| reply.closed).await;
        assert_failed(&reply, Failure::Mismatch);
        let ended = shown(&mut rig, seq).await.1;
        assert_eq!(ended.result, TransferResult::Failed(Failure::Mismatch));
    }
}

/// The last block needs no further permission, so nothing looks at what the
/// helper said in the meantime unless the end does.
#[test]
fn what_a_receiver_says_wrong_during_the_last_block_fails_the_pull() {
    on_one_disk_thread(async {
        let mut rig = Rig::new().await;
        let client = rig.session().await;
        let dir = directory();
        let source = dir.path().join("source");
        std::fs::write(&source, content(17 * TRANSFER_BLOCK)).unwrap();
        // Another byte, and more acknowledgements than there were blocks.
        for (seq, wrong) in [(1, vec![b'!']), (2, vec![ACK; 17])] {
            let mut channel = open(&client, pull_header(seq, &source)).await;
            let mut reply = Reply::default();
            until(&mut channel, &mut reply, |reply| {
                reply.stdout.len() == 8 + 16 * TRANSFER_BLOCK
            })
            .await;
            // The host has the permission for the last block and waits to read it.
            let held = hold_the_disk();
            channel.data(&[ACK][..]).await.unwrap();
            all_handled(&client).await;
            channel.data(&wrong[..]).await.unwrap();
            all_handled(&client).await;
            drop(held);
            until(&mut channel, &mut reply, |reply| reply.closed).await;
            assert_failed(&reply, Failure::Mismatch);
            let ended = shown(&mut rig, seq).await.1;
            assert_eq!(ended.result, TransferResult::Failed(Failure::Mismatch));
        }
    });
}

/// A transfer whose channel was closed or signalled, or whose session ended,
/// before its start was recorded does nothing on the disk afterwards: the
/// reasons below could only come from a look at it.
#[test]
fn a_transfer_given_up_before_it_began_does_not_touch_the_disk() {
    on_one_disk_thread(async {
        let mut rig = Rig::new().await;
        let client = rig.session().await;
        let dir = directory();
        let there = dir.path().join("there");
        std::fs::write(&there, b"old").unwrap();
        let missing = dir.path().join("missing");
        let headers = [
            push_header(1, &there, 3, false),
            pull_header(2, &missing),
            push_header(3, &there, 3, false),
            pull_header(4, &missing),
        ];
        for (seq, header) in (1..).zip(headers) {
            // The record of the start waits for the disk.
            let held = hold_the_disk();
            let channel = open(&client, header).await;
            all_handled(&client).await;
            if seq <= 2 {
                channel.signal(russh::Sig::TERM).await.unwrap();
            } else {
                channel.close().await.unwrap();
            }
            all_handled(&client).await;
            drop(held);
            let ended = shown(&mut rig, seq).await.1;
            assert_eq!(ended, failed(Failure::Mismatch, NOTHING), "{seq}");
        }
        assert_eq!(names(dir.path()), ["there"]);

        // The same for the end of the session.
        let held = hold_the_disk();
        let _channel = open(&client, pull_header(5, &missing)).await;
        all_handled(&client).await;
        rig.handle.disconnect().await;
        // Long enough for every task of the session to know.
        sleep(Duration::from_secs(1)).await;
        drop(held);
        let ended = shown(&mut rig, 5).await.1;
        assert_eq!(ended, failed(Failure::Mismatch, NOTHING));
    });
}

#[tokio::test]
async fn a_pull_of_a_file_that_grows_fails() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let source = dir.path().join("source");
    // One block more than may be on the way, so that the host has to wait.
    let content = content(17 * TRANSFER_BLOCK);
    std::fs::write(&source, &content).unwrap();
    let mut channel = open(&client, pull_header(1, &source)).await;
    let mut reply = Reply::default();
    let sent = 8 + 16 * TRANSFER_BLOCK;
    until(&mut channel, &mut reply, |reply| reply.stdout.len() == sent).await;
    let mut file = std::fs::File::options().append(true).open(&source).unwrap();
    file.write_all(b"more").unwrap();
    channel.data(&[ACK; 16][..]).await.unwrap();
    until(&mut channel, &mut reply, |reply| reply.closed).await;
    assert_failed(&reply, Failure::Mismatch);
    let ended = shown(&mut rig, 1).await.1;
    assert_eq!(ended.result, TransferResult::Failed(Failure::Mismatch));
}

/// A file that says it is empty and is not arrives neither empty nor at all.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_pull_of_a_file_without_a_true_size_fails() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let reply = pull(&client, 1, Path::new("/proc/version")).await;
    assert_failed(&reply, Failure::Mismatch);
    assert_eq!(reply.stdout, NOTHING);
    let ended = shown(&mut rig, 1).await.1;
    assert_eq!(ended, failed(Failure::Mismatch, NOTHING));
}

/// The rule for a helper that takes nothing at all holds for transfers too, and
/// comes before their own limit.
#[tokio::test]
async fn a_pull_the_connection_does_not_take_ends_the_session() {
    let mut rig = Rig::new().await;
    // Less than the blocks that may be on the way.
    let stream = rig.dial().await;
    let mut client = handshake_with_window(stream, rig.invite.host_key, 32 * 1024)
        .await
        .unwrap();
    assert!(sign_in(&mut client, rig.secret()).await);
    rig.approve().await;
    let dir = directory();
    let source = dir.path().join("source");
    std::fs::write(&source, content(40 * TRANSFER_BLOCK)).unwrap();
    // Never read, so the window stays used up.
    let _unread = open(&client, pull_header(1, &source)).await;
    sleep(STALL).await;
    tokio::time::pause();
    tokio::time::advance(HELPER_SEND_TIMEOUT + Duration::from_secs(1)).await;
    tokio::time::resume();
    rig.ends_with(EndReason::HelperStalled, SpendReason::SessionEnded)
        .await;
    let ended = recorded(&rig.records(), 1).1;
    assert_eq!(ended.result, TransferResult::Failed(Failure::Stalled));
}

/// How a helper breaks off a pull.
#[derive(Debug, Clone, Copy)]
enum BreakOff {
    Signal,
    WrongAnswer,
    Silence,
}

/// The record never has less than the helper got. The transfer fails here while
/// a block waits for the connection, which takes nothing then: that block must
/// not go out afterwards without being counted. Everything that was counted
/// still arrives, so here the two are the same.
#[tokio::test]
async fn a_failed_pull_is_recorded_with_all_that_the_helper_got() {
    for how in [BreakOff::Signal, BreakOff::WrongAnswer, BreakOff::Silence] {
        let mut rig = Rig::new().await;
        let stream = rig.dial().await;
        // Less than a block, so that the queue of the connection fills up.
        let mut client = handshake_with_window(stream, rig.invite.host_key, 32 * 1024)
            .await
            .unwrap();
        assert!(sign_in(&mut client, rig.secret()).await);
        rig.approve().await;
        let dir = directory();
        let source = dir.path().join("source");
        let sent = content(40 * TRANSFER_BLOCK);
        std::fs::write(&source, &sent).unwrap();
        let mut channel = open(&client, pull_header(1, &source)).await;
        let mut reply = Reply::default();
        until(&mut channel, &mut reply, |reply| reply.stdout.len() >= 8).await;
        // Until the next block has to wait. Were this too short, less would be
        // tested and nothing would fail.
        sleep(STALL).await;
        let failure = match how {
            BreakOff::Signal => {
                channel.signal(russh::Sig::TERM).await.unwrap();
                // The end is seen while the block still waits.
                sleep(STALL).await;
                Failure::Mismatch
            }
            BreakOff::WrongAnswer => {
                channel.data(&b"!"[..]).await.unwrap();
                Failure::Mismatch
            }
            // Reads everything and acknowledges nothing.
            BreakOff::Silence => Failure::Stalled,
        };
        if matches!(how, BreakOff::Silence) {
            until(&mut channel, &mut reply, |reply| {
                reply.stdout.len() == 8 + 16 * TRANSFER_BLOCK
            })
            .await;
            all_handled(&client).await;
            tokio::time::pause();
            tokio::time::advance(TRANSFER_IDLE_LIMIT + Duration::from_secs(1)).await;
            tokio::time::resume();
        }
        until(&mut channel, &mut reply, |reply| reply.closed).await;
        assert_failed(&reply, failure);
        let got = &reply.stdout[8..];
        assert!(*got == sent[..got.len()]);
        let ended = failed(failure, got);
        assert_eq!(shown(&mut rig, 1).await.1, ended, "{how:?}");
        let records = end(rig, client).await;
        assert_eq!(recorded(&records, 1).1, ended, "{how:?}");
    }
}

/// A helper that closes the channel of a pull, or signals, ends it.
#[tokio::test]
async fn a_pull_nobody_wants_any_more_ends() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let source = dir.path().join("source");
    std::fs::write(&source, content(40 * TRANSFER_BLOCK)).unwrap();
    for seq in [1, 2] {
        let mut channel = open(&client, pull_header(seq, &source)).await;
        let mut reply = Reply::default();
        until(&mut channel, &mut reply, |reply| {
            reply.stdout.len() == 8 + 16 * TRANSFER_BLOCK
        })
        .await;
        if seq == 1 {
            channel.close().await.unwrap();
        } else {
            channel.signal(russh::Sig::TERM).await.unwrap();
            until(&mut channel, &mut reply, |reply| reply.closed).await;
            assert_failed(&reply, Failure::Mismatch);
        }
        let ended = shown(&mut rig, seq).await.1;
        assert_eq!(ended.result, TransferResult::Failed(Failure::Mismatch));
        tasks_come_to(&rig, 0).await;
    }
}

#[tokio::test]
async fn the_ninth_channel_is_refused_also_when_transfers_hold_places() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let source = dir.path().join("source");
    std::fs::write(&source, content(40 * TRANSFER_BLOCK)).unwrap();
    let mut running = Vec::new();
    for seq in 1..=MAX_CONCURRENT_COMMANDS as u64 {
        let header = if seq % 2 == 0 {
            pull_header(seq, &source)
        } else {
            push_header(seq, &dir.path().join(format!("file {seq}")), 1, false)
        };
        running.push(open(&client, header).await);
    }
    tasks_come_to(&rig, MAX_CONCURRENT_COMMANDS).await;
    assert!(matches!(
        client.channel_open_session().await,
        Err(russh::Error::ChannelOpenFailure(_))
    ));
    // Each kind gives its place back.
    for (n, channel) in running.drain(..2).enumerate() {
        channel.close().await.unwrap();
        tasks_come_to(&rig, MAX_CONCURRENT_COMMANDS - 1 - n).await;
    }
    let one = client.channel_open_session().await.unwrap();
    let another = client.channel_open_session().await.unwrap();
    assert!(client.channel_open_session().await.is_err());
    drop((one, another));
}

#[tokio::test]
async fn a_transfer_number_must_rise_like_a_command_number() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let target = dir.path().join("file");
    let first = push(&client, push_header(5, &target, 1, false), &stream(b"a")).await;
    assert_eq!(first.exit, Some(0));
    shown(&mut rig, 5).await;
    let other = dir.path().join("other");
    for header in [
        push_header(5, &other, 0, false),
        push_header(4, &other, 0, false),
        pull_header(5, &target),
        info_header(5),
        header(5, 60).into_bytes(),
    ] {
        let reply = push(&client, header, b"").await;
        assert_eq!(reply.accepted, Some(false));
        assert_eq!(reply.exit, Some(125));
        assert!(said(&reply).starts_with("reachshell: "), "{reply:?}");
        assert!(reply.stdout.is_empty());
    }
    assert!(rig.events.try_recv().is_err(), "nothing was reported");
    assert_eq!(names(dir.path()), ["file"]);
    // The three kinds share one sequence.
    let info = collect(&mut open(&client, info_header(6)).await).await;
    assert_eq!(info.exit, Some(0));
    let old = run(&client, &header(6, 60), b"exit 0").await;
    assert_eq!(old.accepted, Some(false));
    assert_eq!(run(&client, &header(7, 60), b"exit 0").await.exit, Some(0));
    assert_eq!(pull(&client, 7, &target).await.accepted, Some(false));
    assert!(pulled(&pull(&client, 8, &target).await) == b"a");
}

/// Content ahead of its request would be lost, and the rest taken for the file.
#[tokio::test]
async fn content_sent_before_the_request_refuses_the_transfer() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let mut channel = client.channel_open_session().await.unwrap();
    channel.data(&b"early"[..]).await.unwrap();
    let header = push_header(1, &dir.path().join("file"), 0, false);
    channel.exec(true, header).await.unwrap();
    let reply = collect(&mut channel).await;
    assert_eq!((reply.accepted, reply.exit), (Some(false), Some(125)));
    assert_eq!(
        said(&reply),
        "reachshell: command text came before its request\n"
    );
    assert!(rig.events.try_recv().is_err(), "nothing was reported");
}

/// How a session can end in the middle of a transfer.
#[derive(Clone, Copy, Debug)]
enum End {
    HostDisconnects,
    HelperDisconnects,
    ConnectionDrops,
}

#[tokio::test]
async fn disconnect_in_the_middle_removes_the_beside_file() {
    for how in [
        End::HostDisconnects,
        End::HelperDisconnects,
        End::ConnectionDrops,
    ] {
        let mut rig = Rig::new().await;
        let client = rig.session().await;
        let dir = directory();
        let target = dir.path().join("file");
        std::fs::write(&target, b"old").unwrap();
        let sent = content(2 * TRANSFER_BLOCK);
        let mut channel = open(&client, push_header(1, &target, sent.len(), true)).await;
        channel.data(&sent[..TRANSFER_BLOCK]).await.unwrap();
        let mut reply = Reply::default();
        until(&mut channel, &mut reply, |reply| reply.stdout.len() == 1).await;
        assert_eq!(names(dir.path()).len(), 2, "one file beside the target");
        let ended = match how {
            End::HostDisconnects => {
                rig.handle.disconnect().await;
                EndReason::HostDisconnected
            }
            End::HelperDisconnects => {
                let bye = russh::Disconnect::ByApplication;
                client.disconnect(bye, "", "").await.unwrap();
                EndReason::HelperDisconnected
            }
            End::ConnectionDrops => {
                drop(channel);
                drop(client);
                // Nobody said goodbye.
                EndReason::ConnectionLost
            }
        };
        let events = rig.ends_with(ended, SpendReason::SessionEnded).await;
        // At once, and not some time after the end.
        assert_eq!(names(dir.path()), ["file"], "{how:?}");
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        assert!(
            matches!(
                events.last(),
                Some(HostEvent::TransferFinished {
                    result: TransferResult::Failed(Failure::Mismatch),
                    ..
                })
            ),
            "{events:?}"
        );
        let records = rig.records();
        let arrived = failed(Failure::Mismatch, &sent[..TRANSFER_BLOCK]);
        assert_eq!(recorded(&records, 1).1, arrived);
        assert!(matches!(records.last(), Some(Record::SessionClosed { .. })));
    }
}

/// Without a live view nothing is written: as for a command.
#[tokio::test]
async fn a_transfer_the_front_end_does_not_take_writes_nothing() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    // Exactly the whole backlog; nothing is read from here on.
    for seq in 1..=16 {
        let reply = run(&client, &header(seq, 60), &longest_text("exit 0")).await;
        assert_eq!(reply.exit, Some(0));
    }
    let dir = directory();
    let target = dir.path().join("file");
    let reply = push(&client, push_header(17, &target, 1, false), &stream(b"a")).await;
    // Not one of the reasons a transfer fails for: it was not begun.
    assert_eq!(
        (said(&reply).as_str(), reply.exit),
        ("reachshell: the host cannot show the command\n", Some(125))
    );
    assert_eq!(names(dir.path()), [""; 0]);
    let end = loop {
        match rig.event().await {
            HostEvent::SessionEnded { reason } => break reason,
            HostEvent::TransferStarted { .. } => panic!("there was no room for it"),
            _ => {}
        }
    };
    assert_eq!(end, EndReason::HostClosed);
}

/// Room for one event only, and for none: an end that cannot be shown ends the
/// session, and what cannot be shown at all is not said.
#[tokio::test]
async fn what_the_front_end_does_not_take_ends_the_session() {
    // Side by side, because each waits for the time an event has to be taken.
    let with_room_for = async |room| {
        let mut rig = Rig::new().await;
        let client = rig.session().await;
        // Output fills all but the places it may not take, and is not logged
        // piece by piece: each question is, and synced. Its start is among the
        // output's events and its end is one more.
        flood_with_small_pieces(&rig, &client).await;
        let full = 1 + (OUTPUT_EVENT_RESERVE - 1 - room) as u64;
        for seq in 2..=full {
            let reply = collect(&mut open(&client, info_header(seq)).await).await;
            assert_eq!(reply.exit, Some(0));
        }
        let dir = directory();
        let target = dir.path().join("file");
        if room == 1 {
            let header = push_header(full + 1, &target, 1, false);
            push(&client, header, &stream(b"a")).await;
            assert!(target.exists(), "its start was shown");
        } else {
            let reply = collect(&mut open(&client, info_header(full + 1)).await).await;
            assert_ne!(reply.exit, Some(0));
            assert!(reply.stdout.is_empty(), "said without being shown");
        }
        let end = loop {
            if let HostEvent::SessionEnded { reason } = rig.event().await {
                break reason;
            }
        };
        assert_eq!(end, EndReason::HostClosed);
    };
    tokio::join!(with_room_for(1), with_room_for(0));
}

#[tokio::test]
async fn information_names_version_system_user_elevation_and_shells() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let reply = collect(&mut open(&client, info_header(3)).await).await;
    assert_eq!((said(&reply).as_str(), reply.exit), ("", Some(0)));
    let line = reply.stdout.strip_suffix(b"\n").expect("one line");
    assert!(!line.contains(&b'\n'));
    let info: HostInfo = serde_json::from_slice(line).unwrap();
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(info.os, std::env::consts::OS);
    assert_eq!(info.arch, std::env::consts::ARCH);
    assert_eq!(info.elevated, reach_host::is_elevated());
    assert_eq!(info.default_shell, reach_host::Runner::default_shell());
    assert!(info.shells.contains(&info.default_shell), "{info:?}");
    let says = |program: &str, argument: &str| {
        let output = std::process::Command::new(program)
            .arg(argument)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    if cfg!(windows) {
        assert_eq!(info.release, None);
        assert_eq!(info.user, std::env::var("USERNAME").unwrap());
    } else {
        assert_eq!(info.release, Some(says("uname", "-r")));
        assert_eq!(info.user, says("id", "-un"));
    }
    match rig.event().await {
        HostEvent::InfoSent { seq } => assert_eq!(seq, 3),
        other => panic!("{other:?}"),
    }
    let records = end(rig, client).await;
    assert_eq!(records[1], Record::InfoSent { seq: 3 });
    assert_eq!(records.len(), 3);
}

/// Only a header that is refused counts: a transfer that fails is shown and
/// logged, like a command that fails.
#[tokio::test]
async fn refused_transfers_count_as_refusals_no_more_than_commands_do() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let dir = directory();
    let long = PathBuf::from("a".repeat(MAX_TRANSFER_PATH_LEN + 1));
    let target = dir.path().join("file");
    let too_large = MAX_TRANSFER_SIZE as usize + 1;
    for n in 0..MAX_REFUSED_COMMANDS {
        let header = match n % 3 {
            0 => pull_header(1, &long),
            1 => push_header(1, &target, too_large, false),
            _ => br#"{"op":"push","seq":1}"#.to_vec(),
        };
        let reply = collect(&mut open(&client, header).await).await;
        assert_eq!(reply.accepted, Some(false), "{n}");
        assert_eq!(reply.exit, Some(125), "{n}");
        assert!(said(&reply).starts_with("reachshell: "), "{reply:?}");
    }
    assert!(rig.events.try_recv().is_err(), "nothing was reported");
    for seq in 1..=3 {
        assert_failed(&pull(&client, seq, &target).await, Failure::NotFound);
        shown(&mut rig, seq).await;
    }
    // One more than there may be.
    open(&client, pull_header(9, &long)).await;
    rig.ends_with(EndReason::TooManyRefusals, SpendReason::SessionEnded)
        .await;
}
