//! The disconnect control while a command is being started.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reach_audit::{Exit, Record};
use tokio::time::timeout;

use super::Rig;
use super::common::{header_for, start};
use crate::runner::tests::{
    HeldStart, PATIENCE, all_gone, both_run, on_a_plain_thread, two_processes,
};
use crate::{EndReason, SpendReason};

/// Security invariant 6. The program may end as soon as the call returns (a
/// panic hook, an exit), and on Unix nobody would kill then what was just
/// started. So the call comes back only once that is killed too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invariant_6_disconnect_now_returns_once_a_starting_command_is_killed() {
    let mut rig = Rig::new(None).await;
    let client = rig.session().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    let slow = HeldStart::of(&rig.handle.runner);
    let (shell, text) = two_processes(&file);
    let header = header_for(1, &shell.to_string(), 600);
    let _channel = start(&client, &header, text.as_bytes()).await;
    slow.is_held();
    let pids = both_run(&file);

    // Far beyond what this test takes, so that only the start can end the wait,
    // however slowly the test runs. The limit has a test of its own.
    rig.handle.runner.wait_for_starts_at_most(PATIENCE * 10);
    let let_go = Arc::new(AtomicBool::new(false));
    let (handle, seen) = (rig.handle.clone(), let_go.clone());
    let (told, tells) = std::sync::mpsc::channel();
    let returned = on_a_plain_thread(move || {
        handle.disconnect_now();
        told.send(seen.load(Ordering::SeqCst)).unwrap();
    });
    // The session is told to end before the call waits.
    let mut stop = rig.handle.stop.subscribe();
    let told_to_end = crate::connection::stopped(&mut stop);
    let told_to_end = timeout(PATIENCE, told_to_end).await;
    told_to_end.expect("the session is told to end while the start is held");
    // Long enough for a call that does not wait to have come back.
    std::thread::sleep(Duration::from_millis(200));
    let_go.store(true, Ordering::SeqCst);
    slow.let_go();
    returned.recv_timeout(PATIENCE).unwrap();
    assert!(tells.recv().unwrap(), "it did not wait for the start");
    all_gone(&pids);

    assert_eq!(
        rig.ended().await,
        (EndReason::HostDisconnected, SpendReason::SessionEnded)
    );
    let records = rig.records();
    assert!(
        records.iter().any(|record| matches!(
            record,
            Record::CommandFinished {
                exit: Exit::Killed,
                ..
            }
        )),
        "{records:?}"
    );
    assert_eq!(
        records.last(),
        Some(&Record::SessionClosed {
            reason: "host disconnected".to_owned()
        })
    );
}
