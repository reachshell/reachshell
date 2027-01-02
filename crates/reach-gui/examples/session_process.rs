//! Stands in for the command-line program that comes with the app, as a session process:
//! it says which program it is and what it was given, in a file, and then a verification
//! code. On Unix it then answers as the process of an active session does. It is no part
//! of the product, and has no session.
#![allow(clippy::expect_used)] // A helper program of a test.

use std::fmt::Write as _;
use std::io::{self, Read as _, Write as _};
use std::path::PathBuf;
use std::time::Duration;

/// Longer than any test takes. Each of them ends it before.
const LIVES: Duration = Duration::from_secs(600);

fn main() -> io::Result<()> {
    let place = PathBuf::from(std::env::var_os("STAND_IN_TELLS").expect("where to tell"));
    let number = std::process::id();
    let mut got = format!("number {number}\n");
    // By the name it was started by, which a link to it has of its own.
    let program = std::env::args_os().next().unwrap_or_default();
    let _ = writeln!(got, "program {}", program.to_string_lossy());
    let _ = writeln!(got, "directory {}", std::env::current_dir()?.display());
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy();
        if name.starts_with("REACHSHELL_") {
            let _ = writeln!(got, "variable {name}");
        }
    }
    io::stdin().read_to_end(&mut Vec::new())?;
    #[cfg(unix)]
    let listener = unix::listens()?;
    // Whole as soon as it has its name.
    let unfinished = place.join(format!("{number}.part"));
    std::fs::write(&unfinished, got)?;
    std::fs::rename(unfinished, place.join(format!("{number}.started")))?;

    let mut output = io::stdout().lock();
    output.write_all(b"code 483921\n")?;
    output.flush()?;
    #[cfg(unix)]
    unix::answers(listener, place.join(format!("{number}.was_told_to_end")));
    std::thread::sleep(LIVES);
    Ok(())
}

#[cfg(unix)]
mod unix {
    use std::io::{self, Read as _, Write as _};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;

    use reach_client::ipc::LocalSockets;
    use reach_client::ipc::frame::{ErrorKind, Reply, Request, State, decode, encode};

    /// At the usual place of a session with the name it was given.
    pub fn listens() -> io::Result<UnixListener> {
        let mut arguments = std::env::args();
        let name = arguments.find_map(|one| Some(one.strip_prefix("--name=")?.to_owned()));
        let sockets = LocalSockets::user().map_err(io::Error::other)?;
        let directory = sockets.runtime_dir().map_err(io::Error::other)?;
        UnixListener::bind(directory.join(name.expect("a name")))
    }

    /// Each client on a thread of its own. `was_told` is a file that is there once one of
    /// them wanted the session to end.
    pub fn answers(listener: UnixListener, was_told: PathBuf) {
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let was_told = was_told.clone();
                std::thread::spawn(move || answer(client, &was_told));
            }
        });
    }

    fn answer(mut client: UnixStream, was_told: &std::path::Path) -> io::Result<()> {
        let mut frame = vec![0; 4];
        client.read_exact(&mut frame)?;
        let length = frame
            .iter()
            .fold(0, |sum, byte| sum * 256 + u64::from(*byte));
        client.try_clone()?.take(length).read_to_end(&mut frame)?;
        let request = decode(&frame).map_err(io::Error::other)?;
        let reply = match request {
            Request::Status => Reply::Status {
                state: State::Active,
                code: "483921".to_owned(),
                host_label: String::new(),
            },
            Request::Wait => Reply::Approved,
            Request::Log => Reply::NoLogYet,
            Request::Disconnect => {
                std::fs::write(was_told, "")?;
                Reply::Done
            }
            _ => Reply::Error {
                kind: ErrorKind::BadRequest,
                message: "not in this test".to_owned(),
            },
        };
        client.write_all(&encode(&reply).map_err(io::Error::other)?)?;
        if reply == Reply::Done {
            std::process::exit(0);
        }
        Ok(())
    }
}
