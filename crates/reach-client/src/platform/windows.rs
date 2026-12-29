use std::borrow::Cow;
use std::ffi::c_void;
use std::fs::{File, Metadata, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::ptr::null_mut;
use std::task::{Context, Poll};
use std::time::Duration;

use interprocess::local_socket::tokio::{Listener as PipeListener, Stream};
use interprocess::local_socket::traits::tokio::Listener as _;
use interprocess::os::windows::named_pipe::PipeListenerOptions;
use interprocess::os::windows::named_pipe::local_socket::tokio::Listener as LocalListener;
use interprocess::os::windows::named_pipe::pipe_mode::Bytes;
use interprocess::os::windows::named_pipe::tokio::{DuplexPipeStream, PipeListener as Instances};
use interprocess::os::windows::security_descriptor::SecurityDescriptor;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::sleep;
use widestring::{U16CStr, U16CString};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetSecurityInfo, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    ACE_HEADER, ACL, GetAce, GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation,
    INHERIT_ONLY_ACE, LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    PSID, SYSTEM_MANDATORY_LABEL_ACE, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel,
};
use windows_sys::Win32::System::Pipes::DisconnectNamedPipe;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::{
    Label, label_is_own, only_label, pipe_descriptor, pipe_is_elevated, pipe_owner_is_trusted,
};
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
/// `READ_CONTROL`: only to ask an object for its owner and label.
const READ_CONTROL: u32 = 0x0002_0000;
/// `SYSTEM_MANDATORY_LABEL_ACE_TYPE`.
const LABEL_ENTRY: u8 = 17;
/// Room for a label in the information of a token, in 8-byte words: a pointer,
/// the attributes and a SID, which has at most 68 bytes.
const TOKEN_LABEL_WORDS: usize = 16;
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

/// The last number of a SID, which in one of an integrity level is the level.
///
/// # Safety
///
/// `sid` points to a valid SID that stays allocated for the call.
unsafe fn last_number_of(sid: PSID) -> io::Result<u32> {
    // SAFETY: the caller vouches for the SID. The count is a part of it.
    let count = unsafe { *GetSidSubAuthorityCount(sid) };
    let last = count
        .checked_sub(1)
        .ok_or_else(|| io::Error::other("the integrity level has no number"))?;
    // SAFETY: as above, and `last` is below the count, so that the pointer
    // leads to a number inside the SID.
    Ok(unsafe { *GetSidSubAuthority(sid, u32::from(last)) })
}

/// The integrity level in a token that was opened to query it.
fn level_in(token: BorrowedHandle<'_>) -> io::Result<u32> {
    let mut room = [0_u64; TOKEN_LABEL_WORDS];
    let size = u32::try_from(size_of_val(&room)).map_err(io::Error::other)?;
    let mut used = 0;
    // SAFETY: the handle is open for as long as it is borrowed, `size` is the
    // size of `room` in bytes, and both out pointers are to locals.
    let read = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenIntegrityLevel,
            room.as_mut_ptr().cast(),
            size,
            &mut used,
        )
    };
    if read == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: on success `room` begins with this structure, for which it is large
    // enough and, as 8-byte words, aligned.
    let label = unsafe { room.as_ptr().cast::<TOKEN_MANDATORY_LABEL>().read() };
    // SAFETY: the SID is a valid one inside `room`, which outlives the call.
    unsafe { last_number_of(label.Label.Sid) }
}

/// The integrity level of this process.
fn own_level() -> io::Result<u32> {
    let mut token = null_mut();
    // SAFETY: the handle of the current process is always valid and is not
    // closed; the out pointer is to a local.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call above opened this handle, and nothing else owns it.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    level_in(token.as_handle())
}

/// The integrity label of the object behind an open handle; `None` if it has
/// none of its own, which Windows treats as Medium, or more than one.
fn label_of(object: BorrowedHandle<'_>) -> io::Result<Option<Label>> {
    Ok(only_label(&labels_of(object)?))
}

/// All integrity labels that apply to the object behind an open handle, as far
/// as Windows gives them back.
fn labels_of(object: BorrowedHandle<'_>) -> io::Result<Vec<Label>> {
    let mut list: *mut ACL = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: the handle is open for as long as it is borrowed. The two out
    // pointers are to locals; the parts not asked for may be null.
    let status = unsafe {
        GetSecurityInfo(
            object.as_raw_handle(),
            SE_KERNEL_OBJECT,
            LABEL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut list,
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status.cast_signed()));
    }
    // `list` points into the descriptor, which lives to the end of this function.
    let _descriptor = Allocated(descriptor);
    let mut labels = Vec::new();
    if list.is_null() {
        return Ok(labels);
    }
    // SAFETY: `list` is not null, so it is the list the call above returned.
    let count = unsafe { (*list).AceCount };
    for index in 0..u32::from(count) {
        let mut entry: *mut c_void = null_mut();
        // SAFETY: the list is still allocated and `index` is below its count; the
        // out pointer is to a local.
        if unsafe { GetAce(list, index, &mut entry) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: every entry of a list begins with this header, and entries are
        // aligned to four bytes, more than it needs.
        let header = unsafe { entry.cast::<ACE_HEADER>().read() };
        // An entry that is only handed down says nothing of the object itself.
        if header.AceType != LABEL_ENTRY || u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        let entry = entry.cast::<SYSTEM_MANDATORY_LABEL_ACE>();
        // SAFETY: an entry of this type has this layout, aligned to four bytes.
        let mask = unsafe { (*entry).Mask };
        // SAFETY: as above; only the address is taken, at which the SID begins.
        let sid = unsafe { &raw mut (*entry).SidStart };
        // SAFETY: the system hands out valid lists, so this is a valid SID, and
        // the descriptor it is in is still allocated.
        let level = unsafe { last_number_of(sid.cast()) }?;
        labels.push(Label { level, mask });
    }
    Ok(labels)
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

/// Creates the first instance of a pipe with a security descriptor. It fails if
/// the name exists, whoever made it, and if the pipe does not have the label of
/// the integrity level `level`: then it is closed again, with nobody served.
fn create_pipe(pipe: &str, descriptor: &str, level: u32) -> Result<PipeListener, IpcError> {
    let unusable = |_| io::Error::other("the SID is not usable");
    let descriptor = U16CString::from_str(descriptor).map_err(unusable)?;
    let path = U16CString::from_str(format!("{PIPES}{pipe}")).map_err(unusable)?;
    let mut options = PipeListenerOptions::new();
    options.path = Cow::Owned(path);
    options.security_descriptor = Some(SecurityDescriptor::deserialize(&descriptor)?);
    // The listener for `tokio` does not show its handle, this one does.
    let first = options.create_duplex::<Bytes>().map_err(|error| {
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
    })?;
    let first = OwnedHandle::from(first);
    // All instances of a pipe share the label of the first.
    if !label_is_own(label_of(first.as_handle())?, level) {
        return Err(IpcError::Unlabelled);
    }
    let instances = Instances::<Bytes, Bytes>::from_handle_and_options(first, options)?;
    Ok(LocalListener::from(instances).into())
}

/// Opens the pipe `path` of the session `name` as a client and makes sure that it
/// belongs to `sid`. `level` is the integrity level this is done with.
async fn open_pipe(name: &str, path: &str, sid: &str, level: u32) -> Result<File, IpcError> {
    let file = loop {
        let opened = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(path);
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
                return Err(why_denied(name, path, sid, level).await);
            }
            Err(error) => return Err(error.into()),
        }
    };
    if owner_of(file.as_handle()).is_ok_and(|owner| pipe_owner_is_trusted(&owner, sid)) {
        Ok(file)
    } else {
        Err(IpcError::Untrusted)
    }
}

/// Why this process may not open the pipe `path`: it is that of an elevated
/// session process of the same user, or somebody else has taken the name. The
/// pipe is opened once more, only to ask for its owner and label.
async fn why_denied(name: &str, path: &str, sid: &str, level: u32) -> IpcError {
    let asked = loop {
        let opened = OpenOptions::new()
            .access_mode(READ_CONTROL)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(path);
        match opened {
            // Bounded by the caller's time limit.
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                sleep(PIPE_PAUSE).await;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return IpcError::NoSession,
            Err(_) => return IpcError::Untrusted,
            Ok(file) => break file,
        }
    };
    let (owner, label) = (owner_of(asked.as_handle()), label_of(asked.as_handle()));
    match (owner, label) {
        (Ok(owner), Ok(label)) if pipe_is_elevated(&owner, sid, label, level) => {
            IpcError::Elevated(name.to_owned())
        }
        _ => IpcError::Untrusted,
    }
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
        let file = open_pipe(name, &path, &sid, own_level()?).await?;
        let stream = DuplexPipeStream::<Bytes>::try_from(OwnedHandle::from(file))
            .map_err(|_| io::Error::other("the pipe cannot be used"))?;
        Ok(Unlingering(stream))
    }

    /// Claims the name and listens on it. The first instance of a pipe can be
    /// created only once, and the pipe is gone when its process is, so nothing
    /// is ever left over or taken over.
    ///
    /// Nothing is served on a pipe that does not carry the integrity level of
    /// this process (invariant 10).
    pub(crate) async fn bind(&self, name: &str) -> Result<Listener, IpcError> {
        self.bind_with(name, pipe_descriptor).await
    }

    /// [`Place::bind`] with the security descriptor that `descriptor` gives for
    /// the SID and the integrity level of this process.
    async fn bind_with(
        &self,
        name: &str,
        descriptor: impl Fn(&str, u32) -> String,
    ) -> Result<Listener, IpcError> {
        let (sid, level) = (own_sid()?, own_level()?);
        let pipe = format!("{}{name}", self.prefix(&sid));
        let descriptor = descriptor(&sid, level);
        let mut tries = 1;
        let listener = loop {
            match create_pipe(&pipe, &descriptor, level) {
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
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::ptr::null;

    use tokio::net::windows::named_pipe::ServerOptions;
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::{
        DuplicateTokenEx, GetLengthSid, SID_AND_ATTRIBUTES, SecurityImpersonation,
        SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_DUPLICATE, TOKEN_IMPERSONATE,
        TokenImpersonation,
    };
    use windows_sys::Win32::System::Threading::SetThreadToken;

    use super::*;

    const LOW: u32 = 0x1000;
    const MEDIUM: u32 = 0x2000;
    /// `SE_GROUP_INTEGRITY`.
    const INTEGRITY: u32 = 0x20;

    /// The check that guards every request, on the pipe of this very process.
    #[tokio::test]
    async fn the_owner_check_accepts_the_own_pipe() {
        let place = Place::at(Path::new("owner-check"));
        let mut listener = place.bind("one").await.unwrap();
        let (client, _server) = tokio::join!(place.connect("one"), listener.accept());
        let client = client.unwrap();
        let owner = owner_of(client.0.as_handle()).unwrap();
        let sid = own_sid().unwrap();
        // Not the group of administrators, also where this process is elevated.
        assert_eq!(owner, sid);
    }

    /// The level below that of this process. A pipe without a label counts as
    /// Medium, so beside an elevated process only this one shows that there is
    /// one.
    fn one_level_down() -> u32 {
        match own_level().unwrap() {
            level if level > MEDIUM => MEDIUM,
            level if level > LOW => LOW,
            _ => 0,
        }
    }

    /// Gives the calling thread, and it alone, the token of this process with the
    /// integrity level `level`.
    fn lower_this_thread(level: u32) {
        let text = U16CString::from_str(format!("S-1-16-{level}")).unwrap();
        let (mut own, mut lowered) = (null_mut(), null_mut());
        let mut sid: PSID = null_mut();
        // SAFETY: the handle of the current process is always valid; the out
        // pointer is to a local.
        let opened = unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY, &mut own)
        };
        assert_ne!(opened, 0, "{}", io::Error::last_os_error());
        // SAFETY: the call above opened this handle, and nothing else owns it.
        let own = unsafe { OwnedHandle::from_raw_handle(own) };
        // SAFETY: the token is open, no attributes are given, and the out pointer
        // is to a local.
        let copied = unsafe {
            DuplicateTokenEx(
                own.as_raw_handle(),
                TOKEN_ADJUST_DEFAULT | TOKEN_IMPERSONATE | TOKEN_QUERY,
                null(),
                SecurityImpersonation,
                TokenImpersonation,
                &mut lowered,
            )
        };
        assert_ne!(copied, 0, "{}", io::Error::last_os_error());
        // SAFETY: as for the first handle.
        let lowered = unsafe { OwnedHandle::from_raw_handle(lowered) };
        // SAFETY: `text` is a NUL-terminated string, the out pointer is to a
        // local.
        let read = unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut sid) };
        assert_ne!(read, 0, "{}", io::Error::last_os_error());
        let _sid = Allocated(sid);
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: sid,
                Attributes: INTEGRITY,
            },
        };
        // SAFETY: `sid` is the valid SID of the call above.
        let length = unsafe { GetLengthSid(sid) };
        let size = u32::try_from(size_of_val(&label)).unwrap() + length;
        // SAFETY: the token is open, `label` is the structure this class takes,
        // and it and its SID outlive the call.
        let set = unsafe {
            SetTokenInformation(
                lowered.as_raw_handle(),
                TokenIntegrityLevel,
                (&raw const label).cast(),
                size,
            )
        };
        assert_ne!(set, 0, "{}", io::Error::last_os_error());
        // SAFETY: no thread is named, which means the calling one, and the token
        // is one to impersonate with. The thread keeps a reference of its own.
        let taken = unsafe { SetThreadToken(null(), lowered.as_raw_handle()) };
        assert_ne!(taken, 0, "{}", io::Error::last_os_error());
    }

    /// What a client with the level `level` gets at the pipe of session `name`.
    async fn open_with(place: &Place, name: &str, level: u32) -> Result<(), IpcError> {
        let sid = own_sid().unwrap();
        let path = format!("{PIPES}{}{name}", place.prefix(&sid));
        let name = name.to_owned();
        // A thread of its own: its token goes with it.
        let client = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            lower_this_thread(level);
            runtime
                .block_on(open_pipe(&name, &path, &sid, level))
                .map(drop)
        });
        tokio::task::spawn_blocking(|| client.join().unwrap())
            .await
            .unwrap()
    }

    /// What another program of the system says of a process with this token. The
    /// other tests here take the level from [`own_level`] on both sides and would
    /// not notice if it were wrong.
    #[test]
    fn invariant_10_the_own_level_is_the_one_the_system_shows() {
        let output = std::process::Command::new("whoami")
            .args(["/groups", "/fo", "csv", "/nh"])
            .output()
            .unwrap();
        let groups = String::from_utf8_lossy(&output.stdout);
        let level = groups
            .split('"')
            .find_map(|field| field.strip_prefix("S-1-16-"))
            .unwrap();
        assert_eq!(own_level().unwrap().to_string(), level);
    }

    #[tokio::test]
    async fn invariant_10_the_pipe_reads_back_the_level_of_this_process() {
        let place = Place::at(Path::new("label"));
        let mut listener = place.bind("one").await.unwrap();
        // The first instance and the one that is made when it is taken.
        for _ in 0..2 {
            let (client, _server) = tokio::join!(place.connect("one"), listener.accept());
            let label = label_of(client.unwrap().0.as_handle()).unwrap();
            assert!(label_is_own(label, own_level().unwrap()), "{label:?}");
        }
    }

    #[tokio::test]
    async fn invariant_10_a_lowered_token_cannot_open_the_pipe() {
        let place = Place::at(Path::new("lowered"));
        let mut listener = place.bind("one").await.unwrap();
        for _ in 0..2 {
            let refused = open_with(&place, "one", one_level_down()).await;
            assert!(
                matches!(&refused, Err(IpcError::Elevated(name)) if name == "one"),
                "{refused:?}"
            );
            // The client that asked for the owner, and is gone.
            let _ = listener.accept().await;
        }
        // It is the level that was refused, not the copied token.
        let own = own_level().unwrap();
        open_with(&place, "one", own).await.unwrap();
    }

    /// Whoever could add an instance to the pipe would be handed clients of the
    /// session, which trust it: the owner is that of the whole pipe.
    #[tokio::test]
    async fn invariant_10_a_lowered_token_cannot_add_an_instance_to_the_pipe() {
        let place = Place::at(Path::new("instance"));
        let _listener = place.bind("one").await.unwrap();
        let path = format!("{PIPES}{}", place.endpoint("one").unwrap());
        let add = |level| {
            let path = path.clone();
            let adding = std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                lower_this_thread(level);
                runtime
                    .block_on(async { ServerOptions::new().create(&path) })
                    .map(drop)
            });
            adding.join().unwrap()
        };
        let refused = add(one_level_down()).unwrap_err();
        assert_eq!(refused.raw_os_error(), Some(ERROR_ACCESS_DENIED));
        // It is the label that refuses, not the access list or the copied token.
        add(own_level().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn invariant_10_a_pipe_without_the_own_level_is_not_served() {
        let place = Place::at(Path::new("unlabelled"));
        let bare = |sid: &str| format!("O:{sid}D:P(A;;GA;;;{sid})");
        let (own, lower) = (own_level().unwrap(), one_level_down());
        for (case, label) in [
            ("no label", String::new()),
            ("a lower level", format!("S:(ML;;NW;;;S-1-16-{lower})")),
            // Meant for what is made inside the object, not for the object.
            (
                "a label to hand down",
                format!("S:(ML;OICIIO;NW;;;S-1-16-{own})"),
            ),
        ] {
            let bound = place
                .bind_with("one", |sid, _| format!("{}{label}", bare(sid)))
                .await;
            assert!(matches!(bound, Err(IpcError::Unlabelled)), "{case}");
            // Nothing is left of it, and the name is free.
            assert!(place.list().unwrap().is_empty(), "{case}");
        }
        place.bind("one").await.unwrap();
    }

    /// Whichever comes first. The failure says what Windows made of them.
    #[tokio::test]
    async fn invariant_10_a_pipe_with_a_second_label_is_not_served() {
        let place = Place::at(Path::new("two labels"));
        let (own, lower) = (own_level().unwrap(), one_level_down());
        let mut served = Vec::new();
        for (first, second) in [(own, lower), (lower, own), (own, own)] {
            let bound = place
                .bind_with("one", |sid, _| {
                    let labels = format!("(ML;;NW;;;S-1-16-{first})(ML;;NW;;;S-1-16-{second})");
                    format!("O:{sid}D:P(A;;GA;;;{sid})S:{labels}")
                })
                .await;
            match bound {
                Err(IpcError::Unlabelled) => {}
                Err(error) => served.push(format!("{first}, {second}: {error:?}")),
                Ok(mut listener) => {
                    let (client, _server) = tokio::join!(place.connect("one"), listener.accept());
                    let kept = labels_of(client.unwrap().0.as_handle()).unwrap();
                    let lowered = open_with(&place, "one", lower).await;
                    served.push(format!("{first}, {second}: {kept:?}, lowered {lowered:?}"));
                }
            }
        }
        assert!(served.is_empty(), "{served:#?}");
    }

    /// A pipe that refuses for another reason than its level.
    #[tokio::test]
    async fn a_refusal_without_a_higher_level_is_not_called_elevation() {
        let place = Place::at(Path::new("squatted"));
        // The user may only read the descriptor.
        let _listener = place
            .bind_with("one", |sid, level| {
                format!("O:{sid}D:P(A;;RC;;;{sid})S:(ML;;NW;;;S-1-16-{level})")
            })
            .await
            .unwrap();
        let refused = place.connect("one").await.map(drop);
        assert!(matches!(refused, Err(IpcError::Untrusted)), "{refused:?}");
    }
}
