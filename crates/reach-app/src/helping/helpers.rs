//! What the helper's task has of the session processes of this user, the relay and the
//! disk. Tests put another in the place of [`RealHelpers`](super::RealHelpers).
//!
//! # Questions to a session process
//!
//! [`status`](Helpers::status), [`wait`](Helpers::wait), [`end`](Helpers::end) and
//! [`named_log`](Helpers::named_log) each take one connection, and hold it until the
//! process answers or the connection ends. They have no limit: a process that was only
//! stopped can answer after hours. Without a connection they are over within the limit for
//! making one. Whoever gives one up and asks again takes one connection more, and a process
//! that does not take them has room for few: on macOS 128 wait at most, also those that were
//! closed, and the next is refused like one to a process that is gone.

use std::num::NonZeroU64;
use std::path::PathBuf;

use reach_audit::{FollowError, Record};
use reach_client::Checked;
use reach_client::ipc::IpcError;
use reach_client::ipc::frame::{ErrorKind, State};
use reach_client::start::StartError;
use reach_proto::setup::RelaySetup;
use zeroize::Zeroizing;

use super::SessionName;

/// The helper's sessions, as their processes, notes and logs have them.
///
/// The functions that are not `async` block on the disk, which may stand still: they
/// are for a thread on which that holds up nothing. What is `async` has the limit that
/// its doc comment names, or none, and takes no thread while it waits for a process.
pub trait Helpers: Send + Sync + 'static {
    /// A log that was found, and is held open.
    type Log: Send + 'static;

    /// The sessions of this user that have a process, but for those of these names, to
    /// which it makes no connection. None also if they cannot be listed. It can take as
    /// long as the disk does.
    fn list(&self, known: &[SessionName]) -> impl Future<Output = Vec<SessionName>> + Send;

    /// Asks the relay of `setup` whether it lets that in. Over within the time limit
    /// of a connection; dropped, it gives up.
    fn check(&self, setup: &RelaySetup) -> impl Future<Output = Checked> + Send;

    /// Starts a session process and hands it the invite. Gives the verification code, in
    /// ASCII.
    /// Without a `label`, or with one of which nothing is left, the helper is called as
    /// in a terminal. Over within
    /// [`START_PATIENCE`](reach_client::start::START_PATIENCE) and the look at the notes
    /// before it. Dropped before it answers, it ends the process.
    fn start(
        &self,
        name: SessionName,
        label: Option<&str>,
        invite: &Zeroizing<String>,
    ) -> impl Future<Output = Result<[u8; 6], StartError>> + Send;

    /// How a session is, and its verification code in ASCII. Any error but
    /// [`IpcError::NoSession`] and [`IpcError::Elevated`] says that there is no answer now,
    /// also because the process is busy: [`IpcError::Unreached`] that there was no
    /// connection, and [`IpcError::Lost`] that it ended.
    fn status(
        &self,
        name: SessionName,
    ) -> impl Future<Output = Result<(State, [u8; 6]), IpcError>> + Send;

    /// Waits until the session is approved. Else gives why there is none, in the words of
    /// its process; without words if that is gone. With [`ErrorKind::Busy`] nothing was
    /// waited for, and it can be asked again.
    fn wait(
        &self,
        name: SessionName,
    ) -> impl Future<Output = Result<(), (ErrorKind, String)>> + Send;

    /// Ends a session and waits until its process says so.
    fn end(&self, name: SessionName) -> impl Future<Output = Result<(), IpcError>> + Send;

    /// The note that the last session of this name left. It stays.
    fn read_note(&self, name: SessionName) -> Option<(ErrorKind, String)>;

    /// Which log the session process says is its own.
    ///
    /// What it says is a claim: a log is taken by [`Helpers::open_log`] alone.
    fn named_log(&self, name: SessionName) -> impl Future<Output = LogAnswer> + Send;

    /// Opens the log that a session process named, if it is the one that process wrote and
    /// that of the wanted session. Else there is none, and nothing else is looked for. To
    /// know it, it reads and verifies all that was named, and keeps none of it. Of a log
    /// longer than 64 MiB there is none.
    fn open_log(&self, named: &NamedLog, wanted: &Wanted) -> Option<Self::Log>;

    /// Reads on in a log as far as its process has just named it, and adds no record behind
    /// that to `out`. A call checks 64 MiB at most, or adds a piece of about 16 MiB at most.
    /// True if all that was named has been added.
    ///
    /// # Errors
    ///
    /// If a line does not verify or the log is not as it was named. Nothing was added then,
    /// and nothing more is read.
    fn read_log(
        &self,
        log: &mut Self::Log,
        named: &NamedLog,
        out: &mut Vec<(u64, Record)>,
    ) -> Result<bool, FollowError>;

    /// The path that a log was opened at.
    fn log_path(&self, log: &Self::Log) -> PathBuf;
}

/// Of which session a log has to be. It is always one of the helper's side.
pub enum Wanted {
    /// That of a session that was started in this run.
    OfThisRun {
        /// The session ID of the invite, as it is written.
        session_id: String,
        /// The fingerprint of the host key in the invite, as
        /// [`HostKeyFingerprint`](reach_proto::ids::HostKeyFingerprint) is written.
        host_key: String,
        /// The verification code that its process gave.
        code: [u8; 6],
    },
    /// That of a session which the app found running, of which it has only the
    /// verification code.
    Other {
        /// The verification code that its process gives.
        code: [u8; 6],
    },
}

/// What a session process says when it is asked for its log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogAnswer {
    /// This one.
    Is(NamedLog),
    /// Nothing now: it is busy, did not answer in time, is gone, or has no log yet. It can
    /// be asked again.
    NotNow,
    /// None, whenever it is asked: it cannot say, or is of a version that does not know the
    /// question.
    None,
}

/// A log as a session process names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedLog {
    /// Where the process created it.
    pub path: PathBuf,
    /// How many records the process had written when it was asked.
    pub records: NonZeroU64,
    /// The SHA-256 of the line of the last of them, in lowercase hex.
    pub last_line: String,
    /// Whether the process writes nothing more: the last of them is the last there is.
    pub closed: bool,
}

/// No sessions, and none that can be started: for a test that is about the host's side.
#[doc(hidden)]
pub struct NoHelpers;

impl Helpers for NoHelpers {
    type Log = std::convert::Infallible;

    async fn list(&self, _: &[SessionName]) -> Vec<SessionName> {
        Vec::new()
    }

    async fn check(&self, _: &RelaySetup) -> Checked {
        Checked::NotAsked(reach_client::Trouble::Other)
    }

    async fn start(
        &self,
        _: SessionName,
        _: Option<&str>,
        _: &Zeroizing<String>,
    ) -> Result<[u8; 6], StartError> {
        Err(StartError::Silent)
    }

    async fn status(&self, _: SessionName) -> Result<(State, [u8; 6]), IpcError> {
        Err(IpcError::NoSession)
    }

    async fn wait(&self, _: SessionName) -> Result<(), (ErrorKind, String)> {
        Err((ErrorKind::Lost, String::new()))
    }

    async fn end(&self, _: SessionName) -> Result<(), IpcError> {
        Err(IpcError::NoSession)
    }

    fn read_note(&self, _: SessionName) -> Option<(ErrorKind, String)> {
        None
    }

    async fn named_log(&self, _: SessionName) -> LogAnswer {
        LogAnswer::None
    }

    fn open_log(&self, _: &NamedLog, _: &Wanted) -> Option<Self::Log> {
        None
    }

    fn read_log(
        &self,
        log: &mut Self::Log,
        _: &NamedLog,
        _: &mut Vec<(u64, Record)>,
    ) -> Result<bool, FollowError> {
        match *log {}
    }

    fn log_path(&self, log: &Self::Log) -> PathBuf {
        match *log {}
    }
}
