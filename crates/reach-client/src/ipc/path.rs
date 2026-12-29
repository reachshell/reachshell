//! Where the local sockets are, and which sessions there are.

use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::Arc;
use std::time::Duration;

use reach_proto::limits::{IPC_REQUEST_TIMEOUT, IPC_STALL_LIMIT, MAX_SESSION_NAME_LEN};
use tokio::io::{AsyncRead, AsyncWrite};

use super::IpcError;
use crate::platform;

/// The local sockets of one user, one for each running session process.
#[derive(Clone, Debug)]
pub struct LocalSockets {
    pub(crate) place: platform::Place,
    pub(crate) request_timeout: Duration,
    pub(crate) stall_limit: Duration,
    /// See [`LocalSockets::before_a_note`].
    #[cfg(test)]
    pub(crate) note_hook: Option<NoteHook>,
}

/// What a test has run before a note is looked for (`false`) or written
/// (`true`).
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct NoteHook(Arc<dyn Fn(bool) + Send + Sync>);

#[cfg(test)]
impl NoteHook {
    pub(crate) fn run(&self, writing: bool) {
        (self.0)(writing);
    }
}

#[cfg(test)]
impl std::fmt::Debug for NoteHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NoteHook")
    }
}

impl LocalSockets {
    /// Those of the current user: on Unix in `$XDG_RUNTIME_DIR/reachshell`, or
    /// `~/.local/state/reachshell` without it; on Windows in the named-pipe
    /// namespace.
    ///
    /// # Errors
    ///
    /// [`IpcError::Io`] if the system does not say where or who.
    pub fn user() -> Result<Self, IpcError> {
        Ok(Self::new(platform::Place::user()?))
    }

    /// Others than the user's usual ones, told apart by `dir`: on Unix the
    /// sockets are in it, on Windows their pipe names are derived from it.
    pub fn at(dir: &Path) -> Self {
        Self::new(platform::Place::at(dir))
    }

    fn new(place: platform::Place) -> Self {
        Self {
            place,
            request_timeout: IPC_REQUEST_TIMEOUT,
            stall_limit: IPC_STALL_LIMIT,
            #[cfg(test)]
            note_hook: None,
        }
    }

    /// Runs `hook` on the calling thread before a note is taken (`false`) or
    /// left (`true`): a disk that stands still.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn before_a_note(mut self, hook: impl Fn(bool) + Send + Sync + 'static) -> Self {
        self.note_hook = Some(NoteHook(Arc::new(hook)));
        self
    }

    /// Where the notes of ended sessions are kept on Windows, where the sockets
    /// are in no directory: without this, [`LocalSockets::user`] keeps none
    /// there. A relative `directory` keeps none either. On Unix they are with
    /// the sockets and this changes nothing.
    #[must_use]
    pub fn notes_in(mut self, directory: &Path) -> Self {
        self.place.keep_notes_in(directory);
        self
    }

    /// Another [`IPC_REQUEST_TIMEOUT`], for tests.
    #[doc(hidden)]
    #[must_use]
    pub fn request_timeout(mut self, limit: Duration) -> Self {
        self.request_timeout = limit;
        self
    }

    /// Another [`IPC_STALL_LIMIT`], for tests.
    #[doc(hidden)]
    #[must_use]
    pub fn stall_limit(mut self, limit: Duration) -> Self {
        self.stall_limit = limit;
        self
    }

    /// The directory of the sockets, created if need be and checked to be
    /// private; on Windows the named-pipe namespace.
    ///
    /// # Errors
    ///
    /// [`IpcError::UnsafeDirectory`] or [`IpcError::Io`].
    pub fn runtime_dir(&self) -> Result<PathBuf, IpcError> {
        self.place.prepare()
    }

    /// The names of the running sessions, sorted.
    ///
    /// # Errors
    ///
    /// [`IpcError::UnsafeDirectory`] or [`IpcError::Io`].
    pub fn list_sessions(&self) -> Result<Vec<String>, IpcError> {
        let mut names = self.place.list()?;
        names.sort_unstable();
        Ok(names)
    }

    /// The given name, or the name of the only running session.
    ///
    /// # Errors
    ///
    /// [`IpcError::BadName`]; without a name [`IpcError::NoSession`] or
    /// [`IpcError::Ambiguous`].
    pub fn resolve(&self, name: Option<&str>) -> Result<String, IpcError> {
        if let Some(name) = name {
            validate_name(name)?;
            return Ok(name.to_owned());
        }
        let mut names = self.list_sessions()?;
        match names.len() {
            0 => Err(IpcError::NoSession),
            1 => names.pop().ok_or(IpcError::NoSession),
            _ => Err(IpcError::Ambiguous(names)),
        }
    }

    /// The path of the socket, or the name of the pipe, of a session.
    #[doc(hidden)]
    pub fn endpoint_name(&self, name: &str) -> Result<String, IpcError> {
        validate_name(name)?;
        self.place.endpoint(name)
    }

    /// A connection to a session process that nothing has been sent on. For
    /// tests.
    #[doc(hidden)]
    pub async fn connect_raw(
        &self,
        name: &str,
    ) -> Result<impl AsyncRead + AsyncWrite + Send + Unpin + use<>, IpcError> {
        validate_name(name)?;
        self.place.connect(name).await
    }
}

/// The directory of the current user's local sockets; see
/// [`LocalSockets::runtime_dir`].
///
/// # Errors
///
/// [`IpcError::UnsafeDirectory`] or [`IpcError::Io`].
pub fn runtime_dir() -> Result<PathBuf, IpcError> {
    LocalSockets::user()?.runtime_dir()
}

/// Checks a session name. It becomes part of a path or a pipe name, so nothing
/// else than this gets there.
///
/// # Errors
///
/// [`IpcError::BadName`] unless it is 1 to 32 characters of `a-z`, `0-9` and
/// `-`.
pub fn validate_name(name: &str) -> Result<(), IpcError> {
    let allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    if (1..=MAX_SESSION_NAME_LEN).contains(&name.len()) && name.bytes().all(allowed) {
        Ok(())
    } else {
        Err(IpcError::BadName)
    }
}

/// The names of the current user's running sessions.
///
/// # Errors
///
/// See [`LocalSockets::list_sessions`].
pub fn list_sessions() -> Result<Vec<String>, IpcError> {
    LocalSockets::user()?.list_sessions()
}

/// The given name, or the name of the current user's only running session.
///
/// # Errors
///
/// See [`LocalSockets::resolve`].
pub fn resolve(name: Option<&str>) -> Result<String, IpcError> {
    LocalSockets::user()?.resolve(name)
}
