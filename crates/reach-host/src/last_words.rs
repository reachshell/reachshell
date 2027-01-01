//! What a program with a host says at its end, on a standard error that perhaps
//! nobody reads.
//!
//! Of a panic that is where it was, and not what it said: that can quote anything, a
//! helper's text or a secret among it.

use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// How long a line may take. Whoever says it has something to end after it.
const SAID_WITHIN: Duration = Duration::from_secs(1);

/// Writes to standard error which thread panicked and at which place of the
/// source. For a panic hook, in the place of the one that is there from the
/// beginning; what the panic does to the program is that hook's to say.
///
/// It takes as long as [`say_on_standard_error`].
pub fn say_where_it_panicked(panic: &PanicHookInfo<'_>) {
    let thread = thread::current();
    let name = thread.name().unwrap_or("<unnamed>");
    let line = match panic.location() {
        Some(at) => format!("thread '{name}' panicked at {at}"),
        None => format!("thread '{name}' panicked"),
    };
    say_on_standard_error(line);
}

/// Writes a line to standard error, and returns within about a second also if that
/// takes nothing: a pipe that nobody empties, or a terminal that was stopped. The
/// line is lost then.
pub fn say_on_standard_error(mut line: String) {
    line.push('\n');
    write_within(SAID_WITHIN, io::stderr(), line);
}

fn write_within(limit: Duration, mut to: impl Write + Send + 'static, line: String) {
    // On a thread of its own, since no write can be given up. Its lock on standard
    // error can be held by the thread that panics, which only costs the line.
    let (tell, told) = mpsc::channel();
    let writes = thread::Builder::new().spawn(move || {
        let _ = to.write_all(line.as_bytes());
        let _ = tell.send(());
    });
    // Without the thread there is no line, and nothing to wait for.
    if writes.is_ok() {
        let _ = told.recv_timeout(limit);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// Takes nothing until its other end is dropped.
    struct Full(mpsc::Receiver<()>);

    impl Write for Full {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let _ = self.0.recv_timeout(Duration::from_secs(20));
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct Told(mpsc::Sender<Vec<u8>>);

    impl Write for Told {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            // Slower than whoever does not wait at all.
            thread::sleep(Duration::from_millis(50));
            self.0.send(bytes.to_vec()).unwrap();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_line_that_is_not_taken_holds_nobody_up() {
        let (_empties, full) = mpsc::channel();
        let begin = Instant::now();
        write_within(Duration::from_millis(100), Full(full), "x\n".to_owned());
        assert!(begin.elapsed() < Duration::from_secs(15));
    }

    /// The program can end right after it.
    #[test]
    fn a_line_that_is_taken_is_written_when_it_returns() {
        let (tell, told) = mpsc::channel();
        write_within(Duration::from_secs(60), Told(tell), "x\n".to_owned());
        assert_eq!(told.try_recv().unwrap(), b"x\n");
    }
}
