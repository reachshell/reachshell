//! The frames of the local IPC: a length as four bytes, big-endian, and that
//! many bytes of JSON.
//!
//! Both directions are input from outside: a length over [`MAX_IPC_MESSAGE`]
//! is refused before anything is allocated for it.

use std::num::NonZeroU64;
use std::path::PathBuf;

use reach_proto::exec::Shell;
use reach_proto::limits::{MAX_IPC_MESSAGE, MAX_LOG_PATH_LEN, TRANSFER_HASH_LEN};
use reach_proto::transfer::{Failure, HostInfo};
use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer, Serialize};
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
    /// Send a file to the host. Its content does not pass through the socket:
    /// the session process opens it.
    Push {
        /// The file on this computer, as an absolute path.
        local: PathBuf,
        /// Where it goes on the host.
        remote: String,
        /// Whether a file that is there is replaced.
        force: bool,
    },
    /// Fetch a file from the host.
    Pull {
        /// The file on the host.
        remote: String,
        /// Where it goes on this computer, as an absolute path.
        local: PathBuf,
        /// Whether a file that is there is replaced.
        force: bool,
    },
    /// Ask the host what it is.
    Info,
    /// Which audit log is that of the session. Nothing is asked of the host.
    Log,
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
    Push {
        local: PathBuf,
        remote: String,
        force: bool,
    },
    Pull {
        remote: String,
        local: PathBuf,
        force: bool,
    },
    Info {},
    Log {},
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
            WireRequest::Push {
                local,
                remote,
                force,
            } => Self::Push {
                local,
                remote,
                force,
            },
            WireRequest::Pull {
                remote,
                local,
                force,
            } => Self::Pull {
                remote,
                local,
                force,
            },
            WireRequest::Info {} => Self::Info,
            WireRequest::Log {} => Self::Log,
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
    /// The host did not approve the session, the command was not taken and did
    /// not run, or the host's answer about itself is none. The session, if there
    /// is one, goes on.
    Refused,
    /// The session process serves as many requests as it can. Nothing was asked
    /// of the host, and the request can be sent again later.
    Busy,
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
    /// The file was transferred.
    Transferred {
        /// Bytes of content.
        size: u64,
        /// Their SHA-256, in lowercase hex. A reply with anything else here is
        /// not read.
        #[serde(deserialize_with = "digest")]
        sha256: String,
        /// Whether a file that was there was replaced.
        replaced: bool,
    },
    /// The file was not transferred, for this reason.
    Failed {
        /// Whether this side found it, rather than the host.
        local: bool,
        /// The reason.
        reason: Failure,
    },
    /// What the host says it is: untrusted data.
    Info {
        /// The host's answer.
        info: HostInfo,
    },
    /// The audit log of the session, as its process wrote it.
    Log {
        /// Where it was created, as an absolute path of 1 to
        /// [`MAX_LOG_PATH_LEN`] bytes. A reply with anything longer, or with a
        /// NUL in it, is not read.
        #[serde(deserialize_with = "log_path")]
        path: String,
        /// How many records the process has written to it. A reply with none is
        /// not read.
        records: NonZeroU64,
        /// The SHA-256 of the line of the last of them without the line's end, in
        /// lowercase hex: what the next line has as `prev`. Through the chain it
        /// stands for all lines up to this one.
        #[serde(deserialize_with = "digest")]
        last_line: String,
        /// Whether the session is over and the process writes nothing more to it, so
        /// that the last of them is the last there is.
        closed: bool,
    },
    /// The session has no audit log before it is approved.
    NoLogYet,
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

/// A SHA-256 as 64 digits of lowercase hex, and nothing else: it is printed.
fn digest<'de, D: Deserializer<'de>>(from: D) -> Result<String, D::Error> {
    let text = String::deserialize(from)?;
    let digit = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    if text.len() == 2 * TRANSFER_HASH_LEN && text.bytes().all(digit) {
        Ok(text)
    } else {
        Err(D::Error::custom("not a SHA-256 in lowercase hex"))
    }
}

/// A path that can be opened. Whether it is absolute is for the system that it
/// is of, and so for whoever opens it.
fn log_path<'de, D: Deserializer<'de>>(from: D) -> Result<String, D::Error> {
    let path = String::deserialize(from)?;
    if is_log_path(&path) {
        Ok(path)
    } else {
        Err(D::Error::custom("not the path of an audit log"))
    }
}

pub(crate) fn is_log_path(path: &str) -> bool {
    (1..=MAX_LOG_PATH_LEN).contains(&path.len()) && !path.contains('\0')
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    /// What the fuzzer starts from. A seed that is refused takes it nowhere, and a word
    /// that the dictionary lacks it has to guess.
    #[test]
    fn each_seed_of_the_fuzz_target_is_what_its_name_says() {
        let fuzz = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz");
        let words = std::fs::read_to_string(fuzz.join("dicts/ipc_frame.dict")).unwrap();
        // Without what stands around each.
        let is_of_it = |c: &char| c.is_ascii_alphanumeric() || *c == '_';
        let words = words.lines().map(|word| word.chars().filter(is_of_it));
        let words: Vec<String> = words.map(Iterator::collect).collect();
        let mut seen = Vec::new();
        for seed in std::fs::read_dir(fuzz.join("seeds/ipc_frame")).unwrap() {
            let seed = seed.unwrap();
            let name = seed.file_name().into_string().unwrap();
            let body = std::fs::read(seed.path()).unwrap();
            let mut bytes = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
            bytes.extend_from_slice(&body);
            let again = match name.strip_prefix("r-") {
                Some(_) => encode(&decode_reply(&bytes).expect(&name)),
                None => encode(&decode(&bytes).expect(&name)),
            };
            let again = again.unwrap();
            let fields: serde_json::Value = serde_json::from_slice(&again[4..]).unwrap();
            let (tag, named) = match name.strip_prefix("r-") {
                Some("busy") => ("kind", "busy"),
                Some("info-more") => ("ev", "info"),
                Some(reply) => ("ev", reply),
                None => ("op", name.split('-').next().unwrap()),
            };
            assert_eq!(fields[tag], named.replace('-', "_"), "{name}");
            for field in fields.as_object().unwrap().keys() {
                let known = words.contains(field);
                assert!(known, "{name}: no word for {field}");
            }
            seen.push(name);
        }
        seen.sort();
        let all = "disconnect exec exec-shell info log pull push r-approved r-busy r-done \
                   r-error r-exit r-failed r-info r-info-more r-log r-no-log-yet r-out \
                   r-status r-transferred status wait";
        assert_eq!(seen.join(" "), all);
    }

    /// The app and the command-line program ask session processes that another
    /// version started: to ask how one is and to end it has to work with each.
    #[test]
    fn the_bytes_of_status_wait_and_disconnect_are_fixed() {
        let requests: [(Request, &[u8]); 3] = [
            (Request::Status, b"\0\0\0\x0f{\"op\":\"status\"}"),
            (Request::Wait, b"\0\0\0\x0d{\"op\":\"wait\"}"),
            (Request::Disconnect, b"\0\0\0\x13{\"op\":\"disconnect\"}"),
        ];
        for (request, bytes) in requests {
            assert_eq!(encode(&request).unwrap(), bytes, "{request:?}");
            assert_eq!(decode(bytes).unwrap(), request);
        }

        let status = Reply::Status {
            state: State::Active,
            code: "123456".to_owned(),
            host_label: String::new(),
        };
        let error = Reply::Error {
            kind: ErrorKind::NotActive,
            message: "why".to_owned(),
        };
        let replies: [(&[u8], Reply); 4] = [
            (
                b"\0\0\0\x40{\"ev\":\"status\",\"state\":\"active\",\"code\":\"123456\",\"host_label\":\"\"}",
                status,
            ),
            (b"\0\0\0\x11{\"ev\":\"approved\"}", Reply::Approved),
            (
                b"\0\0\0\x32{\"ev\":\"error\",\"kind\":\"not_active\",\"message\":\"why\"}",
                error,
            ),
            (b"\0\0\0\x0d{\"ev\":\"done\"}", Reply::Done),
        ];
        for (bytes, reply) in replies {
            assert_eq!(decode_reply(bytes).unwrap(), reply);
        }
    }

    /// An app asks it of session processes that another version started as well.
    #[test]
    fn the_bytes_of_log_and_its_answers_are_fixed() {
        let request = b"\0\0\0\x0c{\"op\":\"log\"}";
        assert_eq!(encode(&Request::Log).unwrap(), request);
        assert_eq!(decode(request).unwrap(), Request::Log);

        let hash = "0123456789abcdef".repeat(4);
        let named = |length: char, closed: bool| {
            format!(
                "\0\0\0{length}{{\"ev\":\"log\",\"path\":\"/logs/a.jsonl\",\"records\":17,\"last_line\":\"{hash}\",\"closed\":{closed}}}"
            )
            .chars()
            .map(|c| u8::try_from(c).unwrap())
            .collect::<Vec<_>>()
        };
        let log = |closed| Reply::Log {
            path: "/logs/a.jsonl".to_owned(),
            records: NonZeroU64::new(17).unwrap(),
            last_line: hash.clone(),
            closed,
        };
        let (open, closed) = (named('\u{8e}', false), named('\u{8d}', true));
        let none = b"\0\0\0\x13{\"ev\":\"no_log_yet\"}";
        for (bytes, reply) in [
            (&open[..], log(false)),
            (&closed, log(true)),
            (none, Reply::NoLogYet),
        ] {
            assert_eq!(encode(&reply).unwrap(), bytes, "{reply:?}");
            assert_eq!(decode_reply(bytes).unwrap(), reply);
        }
    }
}
