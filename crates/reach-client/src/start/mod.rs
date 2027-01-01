//! Starting a session process that stays when the program that started it goes.
//!
//! [`start_session`] is the one way to do it, for every program that starts one:
//! it hands over the invite and hears the one line of answer. What both sides of
//! that have to agree on is here too.

mod platform;

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reach_proto::code::VerificationCode;
use reach_proto::ids::SessionId;
use reach_proto::limits::{CONNECT_TIMEOUT, ENDED_NOTE_MAX_AGE};
use reach_transfer::blocking;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::time::timeout;
use zeroize::Zeroizing;

use crate::ipc::{LocalSockets, validate_name};

pub use platform::{Detached, spawn_detached};

/// Counted up when anything changes between [`start_session`] and the session
/// process: its arguments, what it reads, what it answers. All builds so far have
/// the same version, which so cannot tell two of them apart.
pub const SESSION_START_VERSION: u32 = 1;

/// Starts the line that carries the verification code.
pub const CODE: &str = "code ";
/// Starts the line that says why there is no session.
pub const ERROR: &str = "error ";
/// The line of a session process that was given another number than its own
/// [`SESSION_START_VERSION`], or none. It has not read the invite.
pub const OTHER_VERSION: &str = "other-version";
/// The line of a session process whose name another one serves. It has dialled
/// nothing.
pub const NAME_IN_USE: &str = "name-in-use";

/// Longest answer of a session process, in bytes.
const MAX_ANSWER: u64 = 4096;

/// How long a session process has for its answer. Reaching the relay, pairing and
/// signing in each have their own limit, so only one that is stuck takes longer.
pub const START_PATIENCE: Duration = CONNECT_TIMEOUT.saturating_mul(6);

/// How long the look at the notes may take. The disk may stand still, and without
/// that look there is a session all the same.
const LOOK_LIMIT: Duration = Duration::from_secs(5);

/// Which variables of this program's environment a process started by
/// [`spawn_detached`] does not get. On Windows, where the system takes no notice
/// of it, the case of letters makes no difference.
#[derive(Clone, Copy, Debug)]
pub enum Withheld<'a> {
    /// The one of this name.
    Name(&'a str),
    /// Every one whose name begins with this.
    Prefix(&'a str),
}

/// The name of a session whose helper chose none: `host-` and the first four
/// characters of its ID.
pub fn default_name(session: &SessionId) -> String {
    let id = session.to_string();
    format!("host-{}", id.chars().take(4).collect::<String>())
}

/// What a session process is started with, beside the invite.
pub struct StartRequest<'a> {
    /// The command-line program.
    pub program: &'a Path,
    /// The helper's local name for the session.
    pub name: &'a str,
    /// The label the host person is shown.
    pub label: &'a str,
    /// Which variables it does not get.
    pub withheld: Withheld<'a>,
    /// Where it starts, if not in the directory of its caller.
    pub directory: Option<&'a Path>,
    /// Variables it gets beside those of its caller, also where their names are
    /// withheld. Empty outside tests.
    pub given: &'a [(OsString, OsString)],
}

/// Why there is no session.
#[derive(Debug)]
pub enum StartError {
    /// The program could not be started, or cannot be heard.
    Program(io::Error),
    /// The program is from another version. The invite was not read.
    OtherVersion,
    /// A session process already serves the name. Nothing was dialled.
    NameInUse,
    /// The reason, in the words of the session process: one line, which is shown only
    /// as any text from outside is. Also for a name that is none, which is found out
    /// here, in the words it would use.
    Told(String),
    /// It ended without a line, or said what is no answer.
    Silent,
    /// No line came in time. The session process was told to end, and `ended` is
    /// what the system said to that.
    Late {
        /// Whether it could be told.
        ended: io::Result<()>,
    },
}

/// A session process that is connected and waits for the approval.
pub struct Started {
    /// What the helper tells the host person.
    pub code: VerificationCode,
    /// What stands where the note of this session would go, and why it cannot be
    /// removed: this session can leave no note.
    pub in_place_of_note: Option<(PathBuf, io::Error)>,
}

/// Starts a session process, hands it the invite on its standard input and waits
/// for its answer, [`START_PATIENCE`] at most. The look at the notes before that has
/// a short limit of its own. Needs a tokio runtime.
///
/// A session process that gives no code is ended, and so is one whose start is
/// dropped before it answers: it has the invite. One that gave its code stays.
///
/// # Errors
///
/// As [`StartError`] says.
pub async fn start_session(
    request: &StartRequest<'_>,
    invite: &Zeroizing<String>,
    sockets: &LocalSockets,
) -> Result<Started, StartError> {
    start_session_with(request, invite, sockets, START_PATIENCE).await
}

/// [`start_session`] with another limit than [`START_PATIENCE`].
///
/// # Errors
///
/// As [`start_session`].
#[doc(hidden)]
pub async fn start_session_with(
    request: &StartRequest<'_>,
    invite: &Zeroizing<String>,
    sockets: &LocalSockets,
    patience: Duration,
) -> Result<Started, StartError> {
    validate_name(request.name).map_err(|error| StartError::Told(error.to_string()))?;
    let (notes, name) = (sockets.clone(), request.name.to_owned());
    let look = move || {
        notes.clear_old_notes(ENDED_NOTE_MAX_AGE);
        notes.in_place_of_note(&name)
    };
    start_after(look, request, invite, patience).await
}

/// Starts it once `look` has said what stands in the place of its note, or has taken
/// too long for that.
async fn start_after(
    look: impl FnOnce() -> Option<(PathBuf, io::Error)> + Send + 'static,
    request: &StartRequest<'_>,
    invite: &Zeroizing<String>,
    patience: Duration,
) -> Result<Started, StartError> {
    let looked = timeout(LOOK_LIMIT.min(patience), blocking(look)).await;
    let in_place_of_note = looked.ok().and_then(Result::ok).flatten();

    let arguments = [
        "session-daemon".into(),
        format!("--name={}", request.name).into(),
        format!("--label={}", request.label).into(),
        format!("--start-version={SESSION_START_VERSION}").into(),
    ];
    let mut child = spawn_detached(
        request.program,
        &arguments,
        request.withheld,
        request.given,
        request.directory,
    )
    .map_err(StartError::Program)?;
    let (input, output) = (child.input.take(), child.output.take());
    let child = Unanswered(Some(child));
    let Some(output) = output else {
        let why = io::Error::other("the session process cannot be heard");
        return Err(StartError::Program(why));
    };
    let answered = timeout(patience, async {
        if let Some(mut input) = input {
            // A child that is already gone says why on its own.
            let _ = input.write_all(invite.as_bytes()).await;
            let _ = input.flush().await;
        }
        hear(output).await
    });
    let Ok(answer) = answered.await else {
        return Err(StartError::Late { ended: child.end() });
    };
    let code = understand(&answer)?;
    child.keep();
    Ok(Started {
        code,
        in_place_of_note,
    })
}

/// A session process that has not given its code: dropped, it is ended.
struct Unanswered(Option<Detached>);

impl Unanswered {
    /// It has a session and lives on.
    fn keep(mut self) {
        if let Some(child) = self.0.take() {
            child.let_go();
        }
    }

    fn end(mut self) -> io::Result<()> {
        self.end_now()
    }

    fn end_now(&mut self) -> io::Result<()> {
        let Some(mut child) = self.0.take() else {
            return Ok(());
        };
        let ended = child.kill();
        child.let_go();
        ended
    }
}

impl Drop for Unanswered {
    fn drop(&mut self) {
        // Nobody is left to tell if it cannot be ended.
        let _ = self.end_now();
    }
}

/// What a session process says, up to the end of its first line, its own end or
/// [`MAX_ANSWER`] bytes. Nothing if that is no text.
async fn hear(output: impl AsyncRead + Unpin) -> String {
    let mut answer = String::new();
    let mut output = BufReader::new(output.take(MAX_ANSWER));
    match output.read_line(&mut answer).await {
        Ok(_) => answer,
        Err(_) => String::new(),
    }
}

/// The code in an answer, or why there is none. Only a whole line counts: one that
/// was cut off could say something else than was meant.
fn understand(answer: &str) -> Result<VerificationCode, StartError> {
    let line = answer.strip_suffix('\n').ok_or(StartError::Silent)?;
    match line.trim_end() {
        OTHER_VERSION => Err(StartError::OtherVersion),
        NAME_IN_USE => Err(StartError::NameInUse),
        line => match (line.strip_prefix(CODE), line.strip_prefix(ERROR)) {
            (Some(code), _) if code.len() == 6 => code.parse().map_err(|_| StartError::Silent),
            (_, Some(why)) => Err(StartError::Told(why.to_owned())),
            _ => Err(StartError::Silent),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_six_digits_and_nothing_else() {
        let code = |code: &str| understand(&format!("{CODE}{code}\n")).ok();
        assert_eq!(code("483921"), "483921".parse().ok());
        for none in ["", "48392", "4839211", "48392x", "483 921", "\u{1b}[2J48"] {
            assert_eq!(code(none), None, "{none:?}");
        }
        for none in ["483921\n", "code 483921", "Code 483921\n"] {
            assert!(
                matches!(understand(none), Err(StartError::Silent)),
                "{none:?}"
            );
        }
    }

    #[test]
    fn the_look_at_the_notes_has_five_seconds() {
        assert_eq!(LOOK_LIMIT, Duration::from_secs(5));
    }

    /// As on a disk that stands still. That the program is then asked for shows that
    /// the start went on.
    #[tokio::test]
    async fn a_look_at_the_notes_that_never_ends_does_not_hold_up_the_start() {
        let (release, released) = std::sync::mpsc::channel::<()>();
        let look = move || {
            let _ = released.recv();
            None
        };
        let request = StartRequest {
            program: Path::new("/nonexistent/program"),
            name: "fw",
            label: "test",
            withheld: Withheld::Prefix("REACHSHELL_"),
            directory: None,
            given: &[],
        };
        let invite = Zeroizing::new("made up".to_owned());
        let started = start_after(look, &request, &invite, Duration::from_millis(50));
        let started = timeout(Duration::from_secs(20), started).await;
        // The runtime of this test waits for the thread of the look.
        drop(release);
        let why = started.expect("it waits for the look").err();
        assert!(matches!(why, Some(StartError::Program(_))), "{why:?}");
    }

    #[tokio::test]
    async fn no_more_than_the_longest_answer_is_read() {
        let said = [b'x'; 5000];
        let mut left = &said[..];
        assert_eq!(hear(&mut left).await.len(), 4096);
        assert_eq!(left.len(), 5000 - 4096);
        // What is no text is no answer.
        assert_eq!(hear(&b"error \xff\n"[..]).await, "");
    }
}
