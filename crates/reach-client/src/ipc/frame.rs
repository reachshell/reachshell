//! The frames of the local IPC: a length as four bytes, big-endian, and that
//! many bytes of JSON.
//!
//! Both directions are input from outside: a length over [`MAX_IPC_MESSAGE`]
//! is refused before anything is allocated for it.

use reach_proto::exec::Shell;
use reach_proto::limits::MAX_IPC_MESSAGE;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};

use super::IpcError;
use crate::Exit;

const PREFIX: usize = 4;

/// What a local client asks of the session process.
///
/// `Debug` shows the command text; do not log a request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", from = "WireRequest")]
pub enum Request {
    /// The state of the session.
    Status,
    /// Answer once the session is no longer pending.
    Wait,
    /// Run a command.
    Exec {
        /// The shell, or the host's default.
        shell: Option<Shell>,
        /// The command text.
        text: String,
        /// How long the command may run, in seconds.
        timeout_secs: u32,
    },
    /// End the session and the session process.
    Disconnect,
}

/// [`Request`] as it is read. serde lets unknown fields pass on a variant
/// without any, so here every variant has braces.
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum WireRequest {
    Status {},
    Wait {},
    Exec {
        shell: Option<Shell>,
        text: String,
        timeout_secs: u32,
    },
    Disconnect {},
}

impl From<WireRequest> for Request {
    fn from(wire: WireRequest) -> Self {
        match wire {
            WireRequest::Status {} => Self::Status,
            WireRequest::Wait {} => Self::Wait,
            WireRequest::Exec {
                shell,
                text,
                timeout_secs,
            } => Self::Exec {
                shell,
                text,
                timeout_secs,
            },
            WireRequest::Disconnect {} => Self::Disconnect,
        }
    }
}

/// The state of a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Waiting for the host person's approval.
    Pending,
    /// Approved; commands can run.
    Active,
    /// Over.
    Ended,
}

/// Why a request has no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// No session is active.
    NotActive,
    /// The host did not approve the session, or the command was not taken and
    /// did not run.
    Refused,
    /// The connection to the host was lost; the outcome is unknown.
    Lost,
    /// The request could not be understood.
    BadRequest,
}

/// What the session process answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ev", rename_all = "snake_case")]
pub enum Reply {
    /// The answer to [`Request::Status`].
    Status {
        /// The state of the session.
        state: State,
        /// The verification code.
        code: String,
        /// What the host calls itself. The protocol carries no such name yet,
        /// so this is empty.
        host_label: String,
    },
    /// The session is active.
    Approved,
    /// Output of the command: untrusted data from the host.
    Out {
        /// Standard error rather than standard output.
        stderr: bool,
        /// The bytes, in base64.
        data: String,
    },
    /// How the command ended.
    Exit {
        /// What the host reported.
        exit: Exit,
    },
    /// There is no result.
    Error {
        /// What a program can act on.
        kind: ErrorKind,
        /// One line for a person.
        message: String,
    },
    /// The session is over and its name is free.
    Done,
}

impl Reply {
    /// Whether no reply follows this one.
    pub(crate) fn is_last(&self) -> bool {
        !matches!(self, Self::Out { .. })
    }
}

/// The frame of a message.
///
/// # Errors
///
/// [`IpcError::TooLong`] if it is over [`MAX_IPC_MESSAGE`].
pub fn encode<T: Serialize>(message: &T) -> Result<Vec<u8>, IpcError> {
    let body = serde_json::to_vec(message).map_err(|_| IpcError::Protocol)?;
    if body.len() > MAX_IPC_MESSAGE {
        return Err(IpcError::TooLong);
    }
    let length = u32::try_from(body.len()).map_err(|_| IpcError::TooLong)?;
    let mut frame = length.to_be_bytes().to_vec();
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// The request of one whole frame.
///
/// # Errors
///
/// [`IpcError::TooLong`] or [`IpcError::Protocol`].
pub fn decode(frame: &[u8]) -> Result<Request, IpcError> {
    let (prefix, body) = frame
        .split_first_chunk::<PREFIX>()
        .ok_or(IpcError::Protocol)?;
    if length(*prefix)? != body.len() {
        return Err(IpcError::Protocol);
    }
    parse(body)
}

/// The reply of one whole frame, as a client reads it. For the fuzz target.
#[doc(hidden)]
pub fn decode_reply(frame: &[u8]) -> Result<Reply, IpcError> {
    let (prefix, body) = frame
        .split_first_chunk::<PREFIX>()
        .ok_or(IpcError::Protocol)?;
    if length(*prefix)? != body.len() {
        return Err(IpcError::Protocol);
    }
    parse(body)
}

/// Reads one message. A connection that ends first reads as [`IpcError::Lost`].
pub(crate) async fn read<T, R>(from: &mut R) -> Result<T, IpcError>
where
    T: DeserializeOwned,
    R: AsyncRead + Unpin,
{
    let mut prefix = [0; PREFIX];
    from.read_exact(&mut prefix)
        .await
        .map_err(|_| IpcError::Lost)?;
    let mut body = vec![0; length(prefix)?];
    from.read_exact(&mut body)
        .await
        .map_err(|_| IpcError::Lost)?;
    parse(&body)
}

fn length(prefix: [u8; PREFIX]) -> Result<usize, IpcError> {
    usize::try_from(u32::from_be_bytes(prefix))
        .ok()
        .filter(|&length| length <= MAX_IPC_MESSAGE)
        .ok_or(IpcError::TooLong)
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, IpcError> {
    serde_json::from_slice(body).map_err(|_| IpcError::Protocol)
}
