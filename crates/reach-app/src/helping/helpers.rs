//! What the helper's task has of the session processes of this user, the relay and the
//! disk. Tests put another in the place of [`RealHelpers`](super::RealHelpers).

use std::ffi::OsString;
use std::io;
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
/// its doc comment names, or none.
pub trait Helpers: Send + Sync + 'static {
    /// A log that was found, and is held open.
    type Log: Send;

    /// The sessions of this user that have a process. None also if they cannot be
    /// listed. It can take as long as the disk does.
    fn list(&self) -> impl Future<Output = Vec<SessionName>> + Send;

    /// Asks the relay of `setup` whether it lets that in. Over within the time limit
    /// of a connection; dropped, it gives up.
    fn check(&self, setup: &RelaySetup) -> impl Future<Output = Checked> + Send;

    /// Starts a session process and hands it the invite. Gives the verification code.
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

    /// How a session is, and its verification code. Over within the time limits of a
    /// request. Any error but [`IpcError::NoSession`] and [`IpcError::Elevated`] says
    /// that there is no answer now, also because the process is busy.
    fn status(
        &self,
        name: SessionName,
    ) -> impl Future<Output = Result<(State, [u8; 6]), IpcError>> + Send;

    /// Waits until the session is approved. Else gives why there is none, in the words of
    /// its process; without words if that is gone. With [`ErrorKind::Busy`] nothing was
    /// waited for, and it can be asked again. It has no limit: a person decides.
    fn wait(
        &self,
        name: SessionName,
    ) -> impl Future<Output = Result<(), (ErrorKind, String)>> + Send;

    /// Ends a session and waits until its process says so. Over within the time limits of
    /// that request.
    fn end(&self, name: SessionName) -> impl Future<Output = Result<(), IpcError>> + Send;

    /// The note that the last session of this name left. It stays.
    fn read_note(&self, name: SessionName) -> Option<(ErrorKind, String)>;

    /// The names of the logs that by their name can be of the session whose ID begins
    /// with these 8 characters: what is there before a session is approved is not its
    /// log, and under such a name none is taken later.
    ///
    /// # Errors
    ///
    /// They cannot be listed. Then nobody knows which log is new, and none is to be looked
    /// for.
    fn log_names(&self, id8: &str) -> io::Result<Vec<OsString>>;

    /// Looks once for the log of a session.
    fn find_log(&self, wanted: &Wanted) -> FoundLog<Self::Log>;

    /// Reads on in a log, by 16 MiB at most.
    /// True if its end was reached.
    ///
    /// # Errors
    ///
    /// As [`Following::read_more`](reach_audit::Following::read_more). The records before
    /// the error are in `out`.
    fn read_log(
        &self,
        log: &mut Self::Log,
        out: &mut Vec<(u64, Record)>,
    ) -> Result<bool, FollowError>;

    /// The path that a log was found at.
    fn log_path(&self, log: &Self::Log) -> PathBuf;
}

/// Which log is looked for: always one of the helper's side.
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
        /// What [`Helpers::log_names`] gave before the approval was possible.
        there_before: Vec<OsString>,
    },
    /// That of a session which the app found running, of which it has only the
    /// verification code. A log that is closed is not of one that runs, and if one with
    /// this code is, none is taken.
    Other {
        /// The verification code that its process gives.
        code: [u8; 6],
    },
}

/// What a look for a log came to. Which of several is the right one nothing can tell, so
/// none of them is taken.
pub enum FoundLog<L> {
    /// The only one that fits.
    One(L),
    /// None fits, there are more than are looked at, or one that can be the right one cannot
    /// be read or does not show what it is.
    None,
    /// More than one fits.
    Several,
}
