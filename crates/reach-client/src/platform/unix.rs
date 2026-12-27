use std::fs::{self, DirBuilder, File, Metadata, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reach_proto::limits::SESSION_SOCKET_CHECK_INTERVAL;
use tokio::net::{UnixListener, UnixStream};
use tokio::time::sleep;

use crate::ipc::{IpcError, validate_name};

/// Pause after a connection that could not be accepted.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// Creates the directory, and any parent that is missing, for its owner only.
/// One that exists is left as it is.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// For a program that is about to start a child which outlives it. Nothing to do
/// here: a child gets the three standard descriptors it is given and no others
/// of them.
pub fn keep_standard_handles_private() {}

/// Whether group or others have any access to the file.
pub(crate) fn open_to_others(file: &Metadata) -> bool {
    file.permissions().mode() & 0o077 != 0
}

pub(crate) fn user_name() -> Option<String> {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
}

pub(crate) fn machine_name() -> Option<String> {
    let name = rustix::system::uname();
    name.nodename().to_str().ok().map(str::to_owned)
}

/// The directory of the local sockets.
#[derive(Clone, Debug)]
pub(crate) struct Place(PathBuf);

/// Whether nobody but this user can do anything with the directory. A link is
/// not a directory here: where it leads can be changed.
fn check_private(dir: &Path) -> Result<(), IpcError> {
    let found = fs::symlink_metadata(dir)?;
    let own = found.uid() == rustix::process::geteuid().as_raw();
    if found.is_dir() && own && !open_to_others(&found) {
        Ok(())
    } else {
        Err(IpcError::UnsafeDirectory)
    }
}

/// Whether the other end of the socket runs as this user.
fn same_user(stream: &UnixStream) -> bool {
    stream
        .peer_cred()
        .is_ok_and(|peer| peer.uid() == rustix::process::geteuid().as_raw())
}

impl Place {
    pub(crate) fn user() -> Result<Self, IpcError> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute());
        let base = match runtime {
            Some(runtime) => runtime,
            None => std::env::home_dir()
                .filter(|home| home.is_absolute())
                .ok_or_else(|| io::Error::other("there is no home directory"))?
                .join(".local/state"),
        };
        Ok(Self(base.join("reachshell")))
    }

    pub(crate) fn at(dir: &Path) -> Self {
        Self(dir.to_owned())
    }

    /// Creates the directory if need be, and checks it either way.
    pub(crate) fn prepare(&self) -> Result<PathBuf, IpcError> {
        // What is there already is judged by the check, not by this.
        let created = create_private_dir(&self.0);
        match check_private(&self.0) {
            Ok(()) => Ok(self.0.clone()),
            Err(checked) => Err(created.map_or_else(IpcError::from, |()| checked)),
        }
    }

    pub(crate) fn endpoint(&self, name: &str) -> Result<String, IpcError> {
        Ok(self.0.join(name).display().to_string())
    }

    /// The names of the sockets something listens on.
    pub(crate) fn list(&self) -> Result<Vec<String>, IpcError> {
        self.prepare()?;
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.0)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if validate_name(&name).is_ok()
                && entry.file_type()?.is_socket()
                && StdUnixStream::connect(entry.path()).is_ok()
            {
                names.push(name);
            }
        }
        Ok(names)
    }

    pub(crate) async fn connect(&self, name: &str) -> Result<UnixStream, IpcError> {
        match check_private(&self.0) {
            Err(IpcError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                return Err(IpcError::NoSession);
            }
            checked => checked?,
        }
        let stream = UnixStream::connect(self.0.join(name))
            .await
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => IpcError::NoSession,
                _ => IpcError::Io(error),
            })?;
        if same_user(&stream) {
            Ok(stream)
        } else {
            Err(IpcError::Untrusted)
        }
    }

    /// Claims the name and listens on it.
    ///
    /// Whoever holds the lock of a name is the only one to remove or create its
    /// socket, and holds it for as long as it listens. So a session process
    /// cannot remove the socket of a running one, not even while that one is
    /// too busy to answer. The lock file stays: removing it would let two hold
    /// "the" lock.
    pub(crate) async fn bind(&self, name: &str) -> Result<Listener, IpcError> {
        self.prepare()?;
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.0.join(format!("{name}.lock")))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(IpcError::NameInUse),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        let path = self.0.join(name);
        match StdUnixStream::connect(&path) {
            // Something listens, whatever it is: it is left alone.
            Ok(_) => return Err(IpcError::NameInUse),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            // Left behind by a session process that did not end in order.
            Err(error)
                if error.kind() == io::ErrorKind::ConnectionRefused
                    && fs::symlink_metadata(&path)?.file_type().is_socket() =>
            {
                fs::remove_file(&path)?;
            }
            Err(error) => return Err(error.into()),
        }
        let socket = UnixListener::bind(&path).map_err(|error| match error.kind() {
            io::ErrorKind::AddrInUse => IpcError::NameInUse,
            _ => IpcError::Io(error),
        })?;
        let bound = Bound::of(path)?;
        let listener = Listener {
            socket,
            bound,
            _lock: lock,
        };
        // Nobody else gets as far as the socket: the directory keeps them out
        // from before it exists.
        fs::set_permissions(&listener.bound.path, fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }
}

/// The socket file a listener made, told apart from any other by its inode,
/// which is not used again while the socket is bound to it.
#[derive(Clone)]
pub(crate) struct Bound {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Bound {
    fn of(path: PathBuf) -> io::Result<Self> {
        let file = fs::symlink_metadata(&path)?;
        Ok(Self {
            device: file.dev(),
            inode: file.ino(),
            path,
        })
    }

    fn is_there(&self) -> bool {
        fs::symlink_metadata(&self.path)
            .is_ok_and(|file| file.dev() == self.device && file.ino() == self.inode)
    }

    /// Whether a client would still get to the listener: the directory is
    /// private, and the file in it is this one.
    fn is_reachable(&self) -> bool {
        self.path
            .parent()
            .is_some_and(|dir| check_private(dir).is_ok())
            && self.is_there()
    }

    /// Resolves once no client can reach the listener any more, as when the
    /// directory is cleared away at logout.
    pub(crate) async fn lost(self) {
        while self.is_reachable() {
            sleep(SESSION_SOCKET_CHECK_INTERVAL).await;
        }
    }
}

/// A claimed name. Dropping it removes the socket, then gives up the lock.
pub(crate) struct Listener {
    socket: UnixListener,
    bound: Bound,
    _lock: File,
}

impl Listener {
    /// The socket file of this listener, to watch it by.
    pub(crate) fn bound(&self) -> Bound {
        self.bound.clone()
    }

    /// The next client that runs as this user.
    pub(crate) async fn accept(&mut self) -> UnixStream {
        loop {
            match self.socket.accept().await {
                Ok((stream, _)) if same_user(&stream) => return stream,
                Ok(_) => {}
                Err(_) => sleep(ACCEPT_PAUSE).await,
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Another file under the name is not this listener's to remove.
        if self.bound.is_there() {
            let _ = fs::remove_file(&self.bound.path);
        }
    }
}
