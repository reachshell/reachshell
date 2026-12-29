use std::ffi::c_void;
use std::fs::{File, Metadata, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::ptr::null_mut;
use std::task::{Context, Poll};
use std::time::Duration;

use interprocess::local_socket::tokio::{Listener as PipeListener, Stream};
use interprocess::local_socket::traits::tokio::Listener as _;
use interprocess::local_socket::{GenericNamespaced, ListenerOptions, ToNsName};
use interprocess::os::windows::local_socket::ListenerOptionsExt;
use interprocess::os::windows::named_pipe::pipe_mode::Bytes;
use interprocess::os::windows::named_pipe::tokio::DuplexPipeStream;
use interprocess::os::windows::security_descriptor::SecurityDescriptor;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::sleep;
use widestring::{U16CStr, U16CString};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetSecurityInfo, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
use windows_sys::Win32::System::Pipes::DisconnectNamedPipe;

use super::pipe_owner_is_trusted;
use crate::ipc::{IpcError, validate_name};

/// Creates the directory, and any parent that is missing. A new one inherits
/// the access list of its parent, so the caller chooses a place inside the
/// user's profile.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}

/// Not checked on Windows: access comes from the list the file inherits from
/// its directory.
pub(crate) fn open_to_others(_file: &Metadata) -> bool {
    false
}

/// Opens a regular file to read, and no link to one. Who can have written it
/// is not checked: that is what the access list of its directory says, as for
/// the device key.
pub(crate) fn open_own_file(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

pub(crate) fn user_name() -> Option<String> {
    std::env::var("USERNAME").ok()
}

pub(crate) fn machine_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

/// The named pipes of one user: `reachshell-<user SID>-<session name>`.
#[derive(Clone, Debug)]
pub(crate) struct Place {
    /// Tells the pipes of one test from the user's and from other tests'.
    tag: String,
    /// Where the notes of ended sessions are kept; pipes are in no directory.
    notes: Option<PathBuf>,
}

const PIPES: &str = r"\\.\pipe\";

/// `SECURITY_IDENTIFICATION`: whoever owns the pipe may learn who connects,
/// but not act as them.
const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
/// `FILE_FLAG_OVERLAPPED`, which asynchronous use of the handle needs.
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
/// `FILE_FLAG_OPEN_REPARSE_POINT`: a link is opened as itself.
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_PIPE_BUSY: i32 = 231;
/// Pause while every instance of a pipe is taken, and the first one after a
/// client could not be accepted.
const PIPE_PAUSE: Duration = Duration::from_millis(20);
/// The longest pause between two attempts to accept a client.
const LONGEST_ACCEPT_PAUSE: Duration = Duration::from_secs(1);
/// Tries to claim a name. The pipe of a session process that has just ended
/// stays until the last reply has been taken from it.
const CLAIM_TRIES: u32 = 25;

/// The SID of the user this process runs as.
fn own_sid() -> Result<String, IpcError> {
    let pid = Pid::from_u32(std::process::id());
    let mut system = System::new().map_err(|_| io::Error::other("the system cannot be asked"))?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_user(UpdateKind::Always),
    );
    system
        .process(pid)
        .and_then(|process| process.user_id())
        .map(|user| (**user).to_string())
        .filter(|sid| sid.starts_with("S-1-"))
        .ok_or_else(|| io::Error::other("the current user has no SID").into())
}

/// Memory the system allocated for the caller.
struct Allocated(*mut c_void);

impl Drop for Allocated {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a call that hands out memory for
        // `LocalFree`, and nothing that borrows it outlives this value.
        unsafe { LocalFree(self.0) };
    }
}

/// The SID that owns the object behind an open handle, as `S-1-...`.
///
/// The object itself is asked, not whoever serves it now: its owner was set
/// when it was created, and no user can give it to another one.
fn owner_of(object: BorrowedHandle<'_>) -> io::Result<String> {
    let mut owner: PSID = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: the handle is open for as long as it is borrowed. The two out
    // pointers are to locals; the parts not asked for may be null.
    let status = unsafe {
        GetSecurityInfo(
            object.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status.cast_signed()));
    }
    // `owner` points into the descriptor, which lives to the end of this
    // function.
    let _descriptor = Allocated(descriptor);
    if owner.is_null() {
        return Err(io::Error::other("the object has no owner"));
    }
    let mut text: *mut u16 = null_mut();
    // SAFETY: `owner` is the SID the call above returned, still allocated, and
    // the out pointer is to a local.
    if unsafe { ConvertSidToStringSidW(owner, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _text = Allocated(text.cast());
    // SAFETY: on success `text` is a NUL-terminated string, allocated until
    // `_text` is dropped, after the copy is made.
    Ok(unsafe { U16CStr::from_ptr_str(text) }.to_string_lossy())
}

/// What has to happen to a pipe before its handle is closed.
pub(crate) trait Release {
    fn release(&self);
}

/// The counterpart of the socket file on Unix. A pipe cannot be taken away
/// from the process that holds it, so it is never lost.
pub(crate) struct Bound;

impl Bound {
    /// Never resolves.
    pub(crate) async fn lost(self) {
        std::future::pending().await
    }
}

/// The session process's end of a connection. Whom it is closed on is done
/// with it or given up: what it has not read is thrown away, and the instance
/// goes at once.
impl Release for Stream {
    fn release(&self) {
        let Self::NamedPipe(pipe) = self;
        // Otherwise the handle is kept, in a thread all pipes share, until the
        // client has read everything.
        pipe.inner().assume_flushed();
        // A write still under way keeps the handle open; this cancels it.
        // SAFETY: the handle is the server end of a pipe, which `self` owns
        // and so keeps open for the call. A failure changes nothing.
        unsafe { DisconnectNamedPipe(pipe.inner().as_handle().as_raw_handle()) };
    }
}

/// A client's end of a connection.
impl Release for DuplexPipeStream<Bytes> {
    fn release(&self) {
        self.assume_flushed();
    }
}

/// A pipe whose closing waits for nobody, and which is never flushed: a flush
/// waits for the other end to have read, for as long as that takes.
pub(crate) struct Unlingering<S: Release>(S);

impl<S: Release> Drop for Unlingering<S> {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl<S: Release + AsyncRead + Unpin> AsyncRead for Unlingering<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl<S: Release + AsyncWrite + Unpin> AsyncWrite for Unlingering<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// Creates the first instance of a pipe that only `sid` can open. It fails if
/// the name exists, whoever made it.
fn create_pipe(pipe: &str, sid: &str) -> Result<PipeListener, IpcError> {
    // This user owns it, also where the system would make the Administrators the
    // owner of what an elevated process creates. A protected list with one entry:
    // everything, for this user.
    let access = U16CString::from_str(format!("O:{sid}D:P(A;;GA;;;{sid})"))
        .map_err(|_| io::Error::other("the SID is not usable"))?;
    let name = pipe.to_ns_name::<GenericNamespaced>()?;
    ListenerOptions::new()
        .name(name)
        .security_descriptor(SecurityDescriptor::deserialize(&access)?)
        .create_tokio()
        .map_err(|error| {
            let exists = matches!(
                error.raw_os_error(),
                Some(ERROR_ACCESS_DENIED | ERROR_PIPE_BUSY)
            ) || matches!(
                error.kind(),
                io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
            );
            if exists {
                IpcError::NameInUse
            } else {
                error.into()
            }
        })
}

impl Place {
    pub(crate) fn user() -> Result<Self, IpcError> {
        Ok(Self {
            tag: String::new(),
            notes: None,
        })
    }

    pub(crate) fn at(dir: &Path) -> Self {
        let mut hasher = DefaultHasher::new();
        dir.hash(&mut hasher);
        Self {
            tag: format!(".{:016x}", hasher.finish()),
            notes: Some(dir.join("sessions")),
        }
    }

    pub(crate) fn prepare(&self) -> Result<PathBuf, IpcError> {
        Ok(PathBuf::from(PIPES))
    }

    /// The directory of the notes of ended sessions; a link is not one. Only
    /// writing a note makes it: looking for one leaves nothing behind.
    pub(crate) fn note_dir(&self, make: bool) -> Result<PathBuf, IpcError> {
        let directory = self
            .notes
            .clone()
            .ok_or_else(|| io::Error::other("there is no directory for the notes"))?;
        // A relative one is another in every directory a command is run in.
        if !directory.is_absolute() {
            return Err(IpcError::UnsafeDirectory);
        }
        if make {
            create_private_dir(&directory)?;
        }
        if std::fs::symlink_metadata(&directory)?.is_dir() {
            Ok(directory)
        } else {
            Err(IpcError::UnsafeDirectory)
        }
    }

    pub(crate) fn keep_notes_in(&mut self, directory: &Path) {
        self.notes = Some(directory.to_owned());
    }

    fn prefix(&self, sid: &str) -> String {
        format!("reachshell-{sid}{}-", self.tag)
    }

    pub(crate) fn endpoint(&self, name: &str) -> Result<String, IpcError> {
        Ok(format!("{}{name}", self.prefix(&own_sid()?)))
    }

    /// The names of this user's pipes. Another user can create a pipe that is
    /// listed here; connecting to it is refused.
    pub(crate) fn list(&self) -> Result<Vec<String>, IpcError> {
        let prefix = self.prefix(&own_sid()?);
        let mut names = Vec::new();
        for entry in std::fs::read_dir(PIPES)? {
            let Ok(entry) = entry else { continue };
            if let Some(name) = entry
                .file_name()
                .to_str()
                .and_then(|pipe| pipe.strip_prefix(&prefix))
                && validate_name(name).is_ok()
            {
                names.push(name.to_owned());
            }
        }
        // Each instance of a pipe is listed.
        names.sort_unstable();
        names.dedup();
        Ok(names)
    }

    /// Opens the pipe and makes sure, before anything is sent, that it belongs
    /// to this user.
    pub(crate) async fn connect(
        &self,
        name: &str,
    ) -> Result<Unlingering<DuplexPipeStream<Bytes>>, IpcError> {
        let sid = own_sid()?;
        let path = format!("{PIPES}{}{name}", self.prefix(&sid));
        let file = loop {
            let opened = OpenOptions::new()
                .read(true)
                .write(true)
                .security_qos_flags(SECURITY_IDENTIFICATION)
                .custom_flags(FILE_FLAG_OVERLAPPED)
                .open(&path);
            match opened {
                Ok(file) => break file,
                // Bounded by the caller's time limit.
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    sleep(PIPE_PAUSE).await;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Err(IpcError::NoSession);
                }
                Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
                    return Err(IpcError::Untrusted);
                }
                Err(error) => return Err(error.into()),
            }
        };
        // Elevation that cannot be told is none: that trusts less.
        let elevated = privilege::is_elevated().unwrap_or(false);
        let trusted = owner_of(file.as_handle())
            .is_ok_and(|owner| pipe_owner_is_trusted(&owner, &sid, elevated));
        if !trusted {
            return Err(IpcError::Untrusted);
        }
        let stream = DuplexPipeStream::<Bytes>::try_from(OwnedHandle::from(file))
            .map_err(|_| io::Error::other("the pipe cannot be used"))?;
        Ok(Unlingering(stream))
    }

    /// Claims the name and listens on it. The first instance of a pipe can be
    /// created only once, and the pipe is gone when its process is, so nothing
    /// is ever left over or taken over.
    pub(crate) async fn bind(&self, name: &str) -> Result<Listener, IpcError> {
        let sid = own_sid()?;
        let pipe = format!("{}{name}", self.prefix(&sid));
        let mut tries = 1;
        let listener = loop {
            match create_pipe(&pipe, &sid) {
                Err(IpcError::NameInUse) if tries < CLAIM_TRIES => {
                    tries += 1;
                    sleep(PIPE_PAUSE).await;
                }
                created => break created?,
            }
        };
        Ok(Listener { pipe: listener })
    }
}

/// A claimed name.
pub(crate) struct Listener {
    pipe: PipeListener,
}

impl Listener {
    /// What to watch this listener by.
    #[allow(clippy::unused_self)]
    pub(crate) fn bound(&self) -> Bound {
        Bound
    }

    /// The next client.
    ///
    /// A client that left before it was accepted counts as connected and reads
    /// as gone. A failure is the system's, such as no room for the next
    /// instance; the same pipe is tried again, so that the name is never given
    /// up while the session process lives.
    pub(crate) async fn accept(&mut self) -> Unlingering<Stream> {
        let mut pause = PIPE_PAUSE;
        loop {
            match self.pipe.accept().await {
                Ok(stream) => return Unlingering(stream),
                Err(_) => sleep(pause).await,
            }
            pause = pause.saturating_mul(2).min(LONGEST_ACCEPT_PAUSE);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// The check that guards every request, on the pipe of this very process.
    #[tokio::test]
    async fn the_owner_check_accepts_the_own_pipe() {
        let place = Place::at(Path::new("owner-check"));
        let mut listener = place.bind("one").await.unwrap();
        let (client, _server) = tokio::join!(place.connect("one"), listener.accept());
        let client = client.unwrap();
        let owner = owner_of(client.0.as_handle()).unwrap();
        let sid = own_sid().unwrap();
        let elevated = privilege::is_elevated().unwrap();
        assert!(
            pipe_owner_is_trusted(&owner, &sid, elevated),
            "owner {owner}, user {sid}, elevated {elevated}"
        );
        // Not the group of administrators, whoever that would let in.
        assert_eq!(owner, sid);
    }
}
