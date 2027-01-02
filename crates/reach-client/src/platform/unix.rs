use std::fs::{self, DirBuilder, File, Metadata, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reach_proto::limits::SESSION_SOCKET_CHECK_INTERVAL;
use rustix::fs::OFlags;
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

/// Opens a file to read that only this user can have written: a regular one,
/// their own and closed to others, and no link to one.
pub(crate) fn open_own_file(path: &Path) -> io::Result<File> {
    // Without blocking: opening a pipe would wait for a writer.
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(path)?;
    // Of the file that is open, so that it cannot be swapped in between.
    if written_only_by(&file.metadata()?, this_user()) {
        Ok(file)
    } else {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

/// Whether a file could not be replaced because somebody has it open. That keeps
/// nobody from it here.
pub(crate) fn is_held_open(_refused: &io::Error) -> bool {
    false
}

/// Whether it is a regular file that only `user`, or root, can have written.
fn written_only_by(found: &Metadata, user: u32) -> bool {
    found.is_file() && found.uid() == user && !open_to_others(found)
}

/// The directory of the local sockets.
#[derive(Clone, Debug)]
pub(crate) struct Place(PathBuf);

/// Whether nobody but this user can do anything with the directory. A link is
/// not a directory here: where it leads can be changed.
fn check_private(dir: &Path) -> Result<(), IpcError> {
    let found = fs::symlink_metadata(dir)?;
    let own = found.uid() == this_user();
    if found.is_dir() && own && !open_to_others(&found) {
        Ok(())
    } else {
        Err(IpcError::UnsafeDirectory)
    }
}

/// A socket that waits for nothing and that no program started meanwhile
/// inherits: it is made so in one step.
#[cfg(target_os = "linux")]
fn socket_that_does_not_wait() -> rustix::io::Result<std::os::fd::OwnedFd> {
    use rustix::net::{AddressFamily, SocketFlags, SocketType};

    let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
    rustix::net::socket_with(AddressFamily::UNIX, SocketType::STREAM, flags, None)
}

/// The same in steps, since macOS has no other way: a program that another thread
/// starts between the first two inherits a socket that is connected to nothing.
#[cfg(not(target_os = "linux"))]
fn socket_that_does_not_wait() -> rustix::io::Result<std::os::fd::OwnedFd> {
    use rustix::net::{AddressFamily, SocketType};

    let socket = rustix::net::socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
    rustix::io::fcntl_setfd(&socket, rustix::io::FdFlags::CLOEXEC)?;
    rustix::io::ioctl_fionbio(&socket, true)?;
    Ok(socket)
}

/// Finds out whether something listens on the socket at `path`, without waiting
/// for it: an ordinary connect waits, for as long as it takes, where as many
/// connections wait to be taken as the listener lets wait. Such a socket counts
/// as listened on, where the system tells it from one that nothing listens on.
/// Linux does. macOS refuses both alike, so a session process whose queue is
/// full (128 clients) is not listed there. Its lock would tell, but not help: a
/// request to it is refused the same way.
fn knock(path: &Path) -> io::Result<()> {
    use rustix::io::Errno;
    let address = rustix::net::SocketAddrUnix::new(path)?;
    let socket = socket_that_does_not_wait()?;
    match rustix::net::connect(&socket, &address) {
        Ok(()) | Err(Errno::AGAIN) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// The user this process runs as.
fn this_user() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Whether the other end of the socket runs as `user`. macOS no longer says
/// so of a client that has left, which is then not served: its request, whatever
/// it was, is not carried out. Linux still says so.
fn runs_as(stream: &UnixStream, user: u32) -> bool {
    stream.peer_cred().is_ok_and(|peer| peer.uid() == user)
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

    /// The directory of the notes of ended sessions: that of the sockets.
    ///
    /// It is made either way, as it is for the sockets.
    pub(crate) fn note_dir(&self, _make: bool) -> Result<PathBuf, IpcError> {
        // A relative one is another in every directory a command is run in.
        if !self.0.is_absolute() {
            return Err(IpcError::UnsafeDirectory);
        }
        self.prepare()
    }

    /// Nothing: the notes are with the sockets.
    #[allow(clippy::unused_self)]
    pub(crate) fn keep_notes_in(&mut self, _directory: &Path) {}

    pub(crate) fn endpoint(&self, name: &str) -> Result<String, IpcError> {
        Ok(self.0.join(name).display().to_string())
    }

    /// The names of the sockets something listens on, but for these, which it leaves
    /// alone.
    pub(crate) fn list(&self, known: &[String]) -> Result<Vec<String>, IpcError> {
        self.prepare()?;
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.0)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if validate_name(&name).is_ok()
                && !known.contains(&name)
                && entry.file_type()?.is_socket()
                && knock(&entry.path()).is_ok()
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
        if runs_as(&stream, this_user()) {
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
        match knock(&path) {
            // Something listens, whatever it is: it is left alone.
            Ok(()) => return Err(IpcError::NameInUse),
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
    fn look(&self) -> Look {
        let Some(dir) = self.path.parent() else {
            return Look::Gone;
        };
        match check_private(dir) {
            Ok(()) => {}
            Err(IpcError::Io(error)) => return Look::failed(&error),
            // Open to others, or not a directory: that was seen, not guessed.
            Err(_) => return Look::Gone,
        }
        match fs::symlink_metadata(&self.path) {
            Ok(file) if file.dev() == self.device && file.ino() == self.inode => Look::Reachable,
            Ok(_) => Look::Gone,
            Err(error) => Look::failed(&error),
        }
    }

    /// Resolves once no client can reach the listener any more, as when the
    /// directory is cleared away at logout. A look that could not be taken is
    /// not yet an answer: the next one has to fail too.
    pub(crate) async fn lost(self) {
        let mut failed_before = false;
        loop {
            match self.look() {
                Look::Reachable => failed_before = false,
                Look::Gone => return,
                Look::Unknown if failed_before => return,
                Look::Unknown => failed_before = true,
            }
            sleep(SESSION_SOCKET_CHECK_INTERVAL).await;
        }
    }
}

/// What one look at a socket file found.
enum Look {
    Reachable,
    /// It is not there, or it is another.
    Gone,
    /// It could not be looked at.
    Unknown,
}

impl Look {
    fn failed(error: &io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Self::Gone,
            _ => Self::Unknown,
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
                Ok((stream, _)) if runs_as(&stream, this_user()) => return stream,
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use tokio::task::JoinHandle;
    use tokio::time::Instant;

    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    /// A listener whose directory is inside `parent`, and the watch on it.
    /// The first look is at once, the next ones every five seconds.
    async fn watched(parent: &Path) -> (Listener, JoinHandle<()>, Instant) {
        let listener = Place::at(&parent.join("run")).bind("one").await.unwrap();
        let began = Instant::now();
        let watch = tokio::spawn(listener.bound().lost());
        (listener, watch, began)
    }

    /// Waits for the watch to report the socket lost, and not for ever.
    async fn lost(watch: JoinHandle<()>) {
        tokio::time::timeout(60 * SECOND, watch)
            .await
            .expect("the socket is reported lost")
            .unwrap();
    }

    /// Root can search every directory, so the tests that take that away show
    /// nothing as root. They say that they were not run.
    fn runs_as_root(test: &str) -> bool {
        let root = rustix::process::geteuid().is_root();
        if root {
            use std::io::Write as _;
            // Straight to the stream: what `eprintln!` writes is not shown for
            // a test that passes.
            let _ = writeln!(
                std::io::stderr(),
                "skipped {test}: root can search any directory"
            );
        }
        root
    }

    /// A directory that cannot be searched: what is in it cannot be looked at,
    /// which says nothing about whether it is there.
    fn searchable(dir: &Path, yes: bool) {
        let mode = if yes { 0o700 } else { 0o000 };
        fs::set_permissions(dir, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn scratch() -> (tempfile::TempDir, PathBuf) {
        // Short: a socket's path has little room.
        let dir = tempfile::Builder::new()
            .prefix("rs")
            .tempdir_in("/tmp")
            .unwrap();
        let parent = dir.path().join("p");
        create_private_dir(&parent).unwrap();
        (dir, parent)
    }

    /// That it is so from the first moment cannot be seen from here.
    #[test]
    fn the_socket_to_knock_with_is_not_inherited_and_does_not_wait() {
        let socket = socket_that_does_not_wait().unwrap();
        let inherited = rustix::io::fcntl_getfd(&socket).unwrap();
        assert!(inherited.contains(rustix::io::FdFlags::CLOEXEC));
        let flags = rustix::fs::fcntl_getfl(&socket).unwrap();
        assert!(flags.contains(OFlags::NONBLOCK));
    }

    /// Another user cannot be had in a test, so the check is asked for one.
    #[test]
    fn only_a_private_regular_file_of_the_user_is_their_own() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        fs::write(&path, "").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let found = fs::metadata(&path).unwrap();
        let user = found.uid();
        assert!(written_only_by(&found, user));
        assert!(!written_only_by(&found, user.wrapping_add(1)));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o620)).unwrap();
        assert!(!written_only_by(&fs::metadata(&path).unwrap(), user));
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!written_only_by(&fs::metadata(dir.path()).unwrap(), user));
    }

    #[tokio::test(start_paused = true)]
    async fn one_look_that_fails_does_not_lose_the_socket() {
        if runs_as_root("one_look_that_fails_does_not_lose_the_socket") {
            return;
        }
        let (_dir, parent) = scratch();
        let (_listener, watch, _) = watched(&parent).await;
        sleep(SECOND).await;
        searchable(&parent, false);
        // One look, at five seconds, fails.
        sleep(6 * SECOND).await;
        searchable(&parent, true);
        sleep(15 * SECOND).await;
        assert!(!watch.is_finished());
        // And the failures of long ago do not count towards the next.
        searchable(&parent, false);
        sleep(5 * SECOND).await;
        searchable(&parent, true);
        sleep(10 * SECOND).await;
        assert!(!watch.is_finished());
        watch.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_socket_that_stays_out_of_sight_is_lost_at_the_second_look() {
        if runs_as_root("a_socket_that_stays_out_of_sight_is_lost_at_the_second_look") {
            return;
        }
        let (_dir, parent) = scratch();
        let (_listener, watch, began) = watched(&parent).await;
        sleep(SECOND).await;
        searchable(&parent, false);
        lost(watch).await;
        assert_eq!(began.elapsed(), 2 * SESSION_SOCKET_CHECK_INTERVAL);
        searchable(&parent, true);
    }

    #[tokio::test(start_paused = true)]
    async fn a_socket_that_is_gone_or_another_is_lost_at_once() {
        for replaced in [false, true] {
            let (_dir, parent) = scratch();
            let (_listener, watch, began) = watched(&parent).await;
            sleep(SECOND).await;
            let socket = parent.join("run/one");
            fs::remove_file(&socket).unwrap();
            if replaced {
                fs::write(&socket, b"").unwrap();
            }
            lost(watch).await;
            assert_eq!(began.elapsed(), SESSION_SOCKET_CHECK_INTERVAL, "{replaced}");
        }
    }

    /// Another user cannot be had in a test, so the check is asked for one.
    #[tokio::test]
    async fn the_other_end_of_a_socket_is_told_by_its_user() {
        let (stream, _other) = UnixStream::pair().unwrap();
        let user = this_user();
        assert!(runs_as(&stream, user));
        assert!(!runs_as(&stream, user.wrapping_add(1)));
    }

    #[tokio::test]
    async fn a_session_is_only_missing_where_its_directory_is() {
        let (_dir, parent) = scratch();
        let missing = Place::at(&parent.join("run")).connect("one").await;
        assert!(matches!(missing, Err(IpcError::NoSession)), "{missing:?}");
        // Below a file nothing can be looked at, which is another reason.
        let file = parent.join("file");
        fs::write(&file, "").unwrap();
        let failed = Place::at(&file.join("run")).connect("one").await;
        assert!(matches!(failed, Err(IpcError::Io(_))), "{failed:?}");
    }

    /// Only a socket that nothing listens on is taken for a leftover.
    #[tokio::test]
    async fn what_is_no_socket_is_not_removed_for_a_session_of_its_name() {
        let (_dir, parent) = scratch();
        let place = Place::at(&parent.join("run"));
        let run = place.prepare().unwrap();
        fs::write(run.join("one"), "kept").unwrap();
        assert!(place.bind("one").await.is_err());
        assert_eq!(fs::read(run.join("one")).unwrap(), b"kept");
    }

    /// Linux makes no socket through a link that leads nowhere; macOS does. So
    /// it shows there what a file does that appears after the look for one.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_name_that_is_taken_between_the_look_and_the_claim_is_in_use() {
        let (_dir, parent) = scratch();
        let place = Place::at(&parent.join("run"));
        let link = place.prepare().unwrap().join("one");
        std::os::unix::fs::symlink("nowhere", &link).unwrap();
        let taken = place.bind("one").await.map(drop);
        assert!(matches!(taken, Err(IpcError::NameInUse)), "{taken:?}");
        assert!(fs::symlink_metadata(link).unwrap().is_symlink());
    }

    #[tokio::test]
    async fn a_listener_removes_its_own_socket_and_no_other_file() {
        let (_dir, parent) = scratch();
        let place = Place::at(&parent.join("run"));
        let socket = parent.join("run/one");
        drop(place.bind("one").await.unwrap());
        assert!(!socket.exists());
        let listener = place.bind("one").await.unwrap();
        fs::remove_file(&socket).unwrap();
        fs::write(&socket, "of another").unwrap();
        drop(listener);
        assert_eq!(fs::read(&socket).unwrap(), b"of another");
    }
}
