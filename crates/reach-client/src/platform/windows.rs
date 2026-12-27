use std::fs::{Metadata, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use std::time::Duration;

use interprocess::local_socket::tokio::{Listener as PipeListener, Stream};
use interprocess::local_socket::traits::tokio::Listener as _;
use interprocess::local_socket::{GenericNamespaced, ListenerOptions, ToNsName};
use interprocess::os::windows::local_socket::ListenerOptionsExt;
use interprocess::os::windows::named_pipe::pipe_mode::Bytes;
use interprocess::os::windows::named_pipe::tokio::DuplexPipeStream;
use interprocess::os::windows::security_descriptor::SecurityDescriptor;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use tokio::time::sleep;
use widestring::U16CString;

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
}

const PIPES: &str = r"\\.\pipe\";

/// `SECURITY_IDENTIFICATION`: whoever owns the pipe may learn who connects,
/// but not act as them.
const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
/// `FILE_FLAG_OVERLAPPED`, which asynchronous use of the handle needs.
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_PIPE_BUSY: i32 = 231;
/// Pause while every instance of a pipe is taken, or before a pipe that broke
/// is made anew.
const PIPE_PAUSE: Duration = Duration::from_millis(20);
/// Tries to claim a name. The pipe of a session process that has just ended
/// stays until the last reply has been taken from it.
const CLAIM_TRIES: u32 = 25;

/// The SID of the user a process runs as; `None` if this user may not know it.
fn user_of(pid: u32) -> Option<String> {
    let pid = Pid::from_u32(pid);
    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_user(UpdateKind::Always),
    );
    system
        .process(pid)?
        .user_id()
        .map(|user| (**user).to_string())
        .filter(|sid| sid.starts_with("S-1-"))
}

fn own_sid() -> Result<String, IpcError> {
    user_of(std::process::id())
        .ok_or_else(|| io::Error::other("the current user has no SID").into())
}

/// Creates the first instance of a pipe that only `sid` can open. It fails if
/// the name exists, whoever made it.
fn create_pipe(pipe: &str, sid: &str) -> Result<PipeListener, IpcError> {
    // A protected list with one entry: everything, for this user.
    let access = U16CString::from_str(format!("D:P(A;;GA;;;{sid})"))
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
        Ok(Self { tag: String::new() })
    }

    pub(crate) fn at(dir: &Path) -> Self {
        let mut hasher = DefaultHasher::new();
        dir.hash(&mut hasher);
        Self {
            tag: format!(".{:016x}", hasher.finish()),
        }
    }

    pub(crate) fn prepare(&self) -> Result<PathBuf, IpcError> {
        Ok(PathBuf::from(PIPES))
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

    /// Opens the pipe and makes sure that a process of this user serves it,
    /// before anything is sent.
    pub(crate) async fn connect(&self, name: &str) -> Result<DuplexPipeStream<Bytes>, IpcError> {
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
        let stream = DuplexPipeStream::<Bytes>::try_from(OwnedHandle::from(file))
            .map_err(|_| io::Error::other("the pipe cannot be used"))?;
        if user_of(stream.server_process_id()?) == Some(sid) {
            Ok(stream)
        } else {
            Err(IpcError::Untrusted)
        }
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
        Ok(Listener {
            pipe: Some(listener),
            name: pipe,
            sid,
        })
    }
}

/// A claimed name.
pub(crate) struct Listener {
    /// `None` only while a broken pipe is being made anew.
    pipe: Option<PipeListener>,
    name: String,
    sid: String,
}

impl Listener {
    /// The next client.
    ///
    /// An instance whose client left before it was accepted stays unusable, so
    /// after a failure the pipe is made anew. That works once no connection is
    /// open any more, and until then nobody new gets in.
    pub(crate) async fn accept(&mut self) -> Stream {
        loop {
            match &self.pipe {
                Some(pipe) => match pipe.accept().await {
                    Ok(stream) => return stream,
                    Err(_) => self.pipe = None,
                },
                None => {
                    self.pipe = create_pipe(&self.name, &self.sid).ok();
                    if self.pipe.is_none() {
                        sleep(PIPE_PAUSE).await;
                    }
                }
            }
        }
    }
}
