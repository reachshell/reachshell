//! Which processes still run, and a command that starts a small family of
//! them.

use std::ffi::{OsStr, OsString};
use std::time::Duration;

use sysinfo::{
    Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, Signal, System, UpdateKind,
};
use tokio::time::timeout;

use crate::rig::PATIENCE;

/// How long a killed process has to be gone.
const GONE_WITHIN: Duration = Duration::from_secs(20);

/// A shell that starts a child, which starts a child of its own, all of them
/// deaf to `SIGTERM`, and names all three before it waits for five minutes.
pub fn family() -> &'static str {
    if cfg!(windows) {
        concat!(
            "$shell = (Get-Process -Id $PID).Path\n",
            "$inner = '$g = Start-Process -FilePath ping.exe -ArgumentList ''-n'',''300'',''127.0.0.1'' ",
            "-PassThru -NoNewWindow; [Console]::Out.WriteLine(''pid:'' + $g.Id); Start-Sleep 300'\n",
            "$c = Start-Process -FilePath $shell -ArgumentList '-NoProfile','-NonInteractive','-Command',",
            "('\"' + $inner + '\"') -PassThru -NoNewWindow\n",
            "[Console]::Out.WriteLine(\"pid:$($c.Id)\")\n",
            "[Console]::Out.WriteLine(\"pid:$PID\")\n",
            "Start-Sleep 300\n",
        )
    } else {
        concat!(
            "trap '' TERM HUP INT\n",
            "sh -c 'sleep 300 & echo pid:$!; wait' &\n",
            "echo pid:$!\n",
            "echo pid:$$\n",
            "wait\n",
        )
    }
}

/// How many processes [`family`] names.
pub const FAMILY: usize = 3;

/// The processes named by a `pid:N` that anything but a digit follows. It need
/// not have a line for itself: all of [`family`] write to one output, and `ping`
/// writes a line in pieces. Not told apart is a digit of `ping` right behind an
/// ID, which would take a piece between the ID and its own newline; both are
/// written as one.
pub fn named(output: &[u8]) -> Vec<u32> {
    let text = String::from_utf8_lossy(output);
    text.split("pid:")
        .skip(1)
        .filter_map(|rest| {
            let end = rest.find(|c: char| !c.is_ascii_digit())?;
            rest[..end].parse().ok()
        })
        .collect()
}

/// Reads the output of [`family`] from `next`, piece by piece, until it has named
/// all its processes. What it said instead is in the panic.
pub async fn family_named(mut next: impl AsyncFnMut() -> Option<Vec<u8>>) -> Vec<u32> {
    let mut said = Vec::new();
    let read = timeout(PATIENCE, async {
        while named(&said).len() < FAMILY {
            match next().await {
                Some(bytes) => said.extend(bytes),
                None => return false,
            }
        }
        true
    })
    .await;
    let why = match read {
        Ok(true) => return named(&said),
        Ok(false) => "the command ended early",
        Err(_) => "timed out: the processes to start",
    };
    panic!("{why}, it said {:?}", String::from_utf8_lossy(&said));
}

/// Whether the system still has a running process with this ID. One that has
/// ended and only waits to be collected does not run.
pub fn alive(pid: u32) -> bool {
    let pid = Pid::from_u32(pid);
    let mut system = System::new().unwrap();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    system.process(pid).is_some_and(|process| {
        !matches!(
            process.status(),
            ProcessStatus::Zombie | ProcessStatus::Dead
        )
    })
}

/// The children of this program that have this variable, as `NAME=value`, each with its
/// number, its arguments and its variables. Only what the test itself has started is among
/// them, whatever else runs.
pub fn children_with(variable: &OsStr) -> Vec<(u32, Vec<OsString>, Vec<OsString>)> {
    let own = Pid::from_u32(std::process::id());
    let mut system = System::new().unwrap();
    let what = ProcessRefreshKind::nothing()
        .with_cmd(UpdateKind::Always)
        .with_environ(UpdateKind::Always);
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, what);
    let processes = system.processes().values();
    processes
        .filter(|process| process.parent() == Some(own) && process.thread_kind().is_none())
        .filter(|process| process.environ().iter().any(|one| one == variable))
        .map(|process| {
            let (arguments, environment) = (process.cmd().to_vec(), process.environ().to_vec());
            (process.pid().as_u32(), arguments, environment)
        })
        .collect()
}

/// Sends a signal to the process with this number. One that has ended gets none.
pub fn signals(pid: u32, signal: Signal) {
    let pid = Pid::from_u32(pid);
    let mut system = System::new().unwrap();
    let what = ProcessRefreshKind::nothing();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, what);
    if let Some(process) = system.process(pid) {
        process.kill_with(signal);
    }
}

/// Waits until none of them runs any more.
///
/// The wait is real time and blocks, so that it holds under a paused clock too.
pub async fn assert_gone(pids: &[u32]) {
    assert!(!pids.is_empty(), "no process to look for");
    let began = std::time::Instant::now();
    loop {
        let left: Vec<u32> = pids.iter().copied().filter(|pid| alive(*pid)).collect();
        if left.is_empty() {
            return;
        }
        assert!(
            began.elapsed() < GONE_WITHIN,
            "processes still alive: {left:?}"
        );
        // Lets the runtime reap, without depending on its clock.
        tokio::task::yield_now().await;
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ping` writes to the same output and its lines in pieces, so that an ID
    /// can come in the middle of one, seen on Windows as it is here, and the rest
    /// of a line right behind an ID.
    #[test]
    fn an_id_in_the_middle_of_a_line_of_ping_is_found() {
        let said = b"pid:5148\r\npid:9932\r\n\r\nPinging 127.0.0.1 pid:10944\r\n\
                     with 32 bytes of data:\r\nReply from pid:77 127.0.0.1: bytes=32\r\npid:12";
        // The last one may still go on.
        assert_eq!(named(said), [5148, 9932, 10944, 77]);
    }

    /// Or a failure on a machine nobody can look at has no cause.
    #[tokio::test(start_paused = true)]
    #[should_panic(expected = r#"timed out: the processes to start, it said "pid:1\nodd""#)]
    async fn a_family_that_is_not_named_in_time_shows_what_was_said() {
        let mut pieces = [b"pid:1\n".to_vec(), b"odd".to_vec()].into_iter();
        family_named(async || match pieces.next() {
            Some(piece) => Some(piece),
            None => std::future::pending().await,
        })
        .await;
    }
}
