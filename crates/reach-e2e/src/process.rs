//! Which processes still run, and a command that starts a small family of
//! them.

use std::time::Duration;

use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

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

/// The processes named in complete `pid:N` lines.
pub fn named(output: &[u8]) -> Vec<u32> {
    let text = String::from_utf8_lossy(output);
    text.split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .filter_map(|line| line.trim().strip_prefix("pid:")?.parse().ok())
        .collect()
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
