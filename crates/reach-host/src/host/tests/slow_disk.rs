//! A session that ends while a step on the disk of a transfer does not return.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use reach_audit::Record;
use reach_proto::limits::{SESSION_END_TIMEOUT, TRANSFER_BLOCK, TRANSFER_IDLE_LIMIT};
use reach_proto::transfer::{ACK, PushHeader, Request, encode_request};
use sha2::{Digest, Sha256};
use tokio::time::{Instant, advance};

use super::Rig;
use super::common::PATIENCE;
use crate::transfer::before_every_step_on_the_disk;
use crate::{EndReason, HostEvent, SpendReason};

/// A disk whose next step, once armed, does not return until it is let go.
struct Disk {
    armed: Arc<AtomicBool>,
    stands: mpsc::Receiver<()>,
    go_on: mpsc::Sender<()>,
}

impl Disk {
    fn new() -> Self {
        let armed = Arc::new(AtomicBool::new(false));
        let (standing, stands) = mpsc::channel();
        let (go_on, released) = mpsc::channel::<()>();
        let (is_armed, released) = (armed.clone(), Mutex::new(released));
        before_every_step_on_the_disk(Some(Arc::new(move || {
            if is_armed.swap(false, Ordering::SeqCst) {
                standing.send(()).unwrap();
                let _ = released.lock().unwrap().recv();
            }
        })));
        Self {
            armed,
            stands,
            go_on,
        }
    }

    fn stand_still_at_the_next_step(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        before_every_step_on_the_disk(None);
    }
}

fn names(directory: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(directory).unwrap();
    entries
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

/// Lets what runs beside the test come to `done`, without moving the clock.
async fn come_to(what: &str, done: impl Fn() -> bool) {
    let began = std::time::Instant::now();
    while !done() {
        assert!(began.elapsed() < PATIENCE, "{what}");
        std::thread::sleep(Duration::from_millis(2));
        tokio::task::yield_now().await;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Create,
    Write,
    Sync,
}

/// The `PATH` leads to a disk that stands still, where a command that names no shell has
/// it looked for. The session goes on meanwhile, and ends without waiting for it.
#[tokio::test]
async fn looking_for_the_usual_shell_holds_nothing_up() {
    let disk = Disk::new();
    let mut rig = Rig::new(None).await;
    let client = rig.session().await;
    disk.stand_still_at_the_next_step();
    let channel = client.channel_open_session().await.unwrap();
    let header = br#"{"seq":1,"shell":null,"timeout_secs":60}"#;
    channel.exec(true, &header[..]).await.unwrap();
    channel.data(&b"exit 0"[..]).await.unwrap();
    channel.eof().await.unwrap();
    come_to("the look that stands still", || {
        disk.stands.try_recv().is_ok()
    })
    .await;
    // One that names its shell is not held up.
    let mut other = client.channel_open_session().await.unwrap();
    let shell = crate::Runner::default_shell();
    let header = format!(r#"{{"seq":2,"shell":"{shell}","timeout_secs":60}}"#);
    other.exec(true, header).await.unwrap();
    other.data(&b"exit 7"[..]).await.unwrap();
    other.eof().await.unwrap();
    let status = async {
        loop {
            match other.wait().await.expect("the channel stays open") {
                russh::ChannelMsg::ExitStatus { exit_status } => break exit_status,
                _ => continue,
            }
        }
    };
    assert_eq!(tokio::time::timeout(PATIENCE, status).await, Ok(7));

    rig.handle.disconnect_now();
    // Not even for as long as an end waits for what is still being recorded.
    let closed = tokio::time::timeout(SESSION_END_TIMEOUT / 2, rig.handle.closed()).await;
    assert!(closed.is_ok(), "it waits for the disk");
    let started = |record: &Record| matches!(record, Record::CommandStarted { seq: 1, .. });
    assert!(!rig.records().iter().any(started), "it was not started");
    disk.go_on.send(()).unwrap();
}

/// The disk stands still under a push, and the helper leaves. The session ends
/// all the same once the time for recording is over, long before the limit of a
/// step on the disk, and the host core stops with that step still not back. The
/// log has the start of the transfer and no end of it. No file has the target's
/// name; the one beside it stays for as long as the step does and goes when the
/// disk is back.
#[tokio::test(start_paused = true)]
async fn a_session_ends_while_a_step_on_the_disk_stands_still() {
    for step in [Step::Create, Step::Write, Step::Sync] {
        let disk = Disk::new();
        let mut rig = Rig::new(None).await;
        let client = rig.session().await;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("file");
        let content = vec![7; TRANSFER_BLOCK];
        let header = encode_request(&Request::Push(PushHeader {
            seq: 1,
            path: target.to_str().unwrap().to_owned(),
            size: (content.len() + usize::from(step == Step::Write)) as u64,
            force: false,
        }));

        if step == Step::Create {
            disk.stand_still_at_the_next_step();
        }
        let mut channel = client.channel_open_session().await.unwrap();
        channel.exec(true, header).await.unwrap();
        if step != Step::Create {
            come_to("the file beside the target", || {
                names(dir.path()).len() == 1
            })
            .await;
        }
        if step == Step::Write {
            disk.stand_still_at_the_next_step();
            // Less than a whole block is not written yet.
            channel.data(&content[..]).await.unwrap();
        }
        if step == Step::Sync {
            channel.data(&content[..]).await.unwrap();
            loop {
                match channel.wait().await.expect("the channel stays open") {
                    russh::ChannelMsg::Data { data } => {
                        assert_eq!(&data[..], [ACK]);
                        break;
                    }
                    _ => continue,
                }
            }
            disk.stand_still_at_the_next_step();
            let hash: [u8; 32] = Sha256::digest(&content).into();
            channel.data(&hash[..]).await.unwrap();
            channel.eof().await.unwrap();
        }
        come_to("the step that stands still", || {
            disk.stands.try_recv().is_ok()
        })
        .await;

        let bye = russh::Disconnect::ByApplication;
        client.disconnect(bye, "", "").await.unwrap();
        let began = Instant::now();
        let mut events = Vec::new();
        let spent = loop {
            tokio::select! {
                biased;
                event = rig.events.recv() => match event.expect("an event") {
                    HostEvent::InviteSpent { reason } => break reason,
                    event => events.push(event),
                },
                () = async {
                    std::thread::sleep(Duration::from_millis(2));
                    tokio::task::yield_now().await;
                    advance(Duration::from_millis(100)).await;
                } => {}
            }
        };
        let took = began.elapsed();
        assert!(
            took >= SESSION_END_TIMEOUT && took < TRANSFER_IDLE_LIMIT / 2,
            "{step:?}: {took:?}"
        );
        assert_eq!(spent, SpendReason::SessionEnded, "{step:?}");
        let ended = HostEvent::SessionEnded {
            reason: EndReason::HelperDisconnected,
        };
        assert!(
            matches!(events.last(), Some(last) if format!("{last:?}") == format!("{ended:?}")),
            "{step:?}: {events:?}"
        );
        // The host core stops, with the step still not back.
        tokio::select! {
            () = rig.handle.closed() => {}
            () = come_to("the host core to stop", || false) => {}
        }

        let records = rig.records();
        let of_the_transfer: Vec<&Record> = records
            .iter()
            .filter(|record| {
                matches!(
                    record,
                    Record::TransferStarted { .. } | Record::TransferFinished { .. }
                )
            })
            .collect();
        assert!(
            matches!(
                of_the_transfer[..],
                [Record::TransferStarted { seq: 1, .. }]
            ),
            "{step:?}: {of_the_transfer:?}"
        );
        assert!(
            matches!(records.last(), Some(Record::SessionClosed { reason }) if reason == "helper disconnected"),
            "{step:?}: {:?}",
            records.last()
        );
        let beside = usize::from(step != Step::Create);
        let there = names(dir.path());
        assert_eq!(there.len(), beside, "{step:?}: {there:?}");
        assert!(!target.exists(), "{step:?}");

        // The disk is back: the step ends, and what it held goes with it.
        disk.go_on.send(()).unwrap();
        come_to("the file beside the target to go", || {
            names(dir.path()).is_empty()
        })
        .await;
    }
}
