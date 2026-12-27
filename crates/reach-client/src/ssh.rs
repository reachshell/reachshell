//! The SSH client role: connecting, authenticating, waiting for approval and
//! running commands.
//!
//! # Never a wrong result
//!
//! A command has succeeded only if the host has said how it ended. A channel or
//! a connection that closes without an exit status is [`ExecError::Lost`].
//!
//! # Audit first
//!
//! A command is written to the helper's audit log before it is sent, with the
//! same number and hashes the host records, so that the two logs can be
//! compared command by command.

use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use data_encoding::HEXLOWER;
use reach_audit::{Exit, OutputDigest, Record, Side};
use reach_proto::code::VerificationCode;
use reach_proto::exec::{AuthPassword, ExecHeader, Shell};
use reach_proto::ids::{HostKeyFingerprint, OneTimeSecret, SessionId};
use reach_proto::invite::Invite;
use reach_proto::limits::{
    APPROVAL_TIMEOUT, AUTH_TIMEOUT, CONNECT_TIMEOUT, EXIT_REACHSHELL_ERROR, EXIT_TIMED_OUT,
    INACTIVITY_TIMEOUT, KEEPALIVE_INTERVAL, KEEPALIVE_MAX, MAX_COMMAND_LEN, MAX_COMMAND_TIMEOUT,
    SHUTDOWN_TIMEOUT,
};
use reach_tunnel::TunnelError;
use russh::client::{self, AuthResult, Config, DisconnectReason, Msg};
use russh::keys::{Algorithm, HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{
    ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect, Preferred, cipher, compression, kex,
};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Mutex, mpsc, watch};
use tokio::time::timeout;

use crate::audit::AuditLog;
use crate::device_key::DeviceKey;
use crate::entropy::random;
use crate::platform;
use crate::stream::{Cord, Cut};

/// The hybrid post-quantum key exchange and nothing else (ADR 0005), as the
/// host has it.
///
/// The other four names are not key exchanges. The `strict-*` ones switch on
/// strict key exchange; without them russh leaves it off without a word.
const KEX: &[kex::Name] = &[
    kex::MLKEM768X25519_SHA256,
    kex::EXTENSION_SUPPORT_AS_CLIENT,
    kex::EXTENSION_SUPPORT_AS_SERVER,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
];

/// Bytes of output the host may send on one channel before this side has taken
/// them.
///
/// The host gives a helper up when nothing moves for 30 seconds, and while a
/// whole window is on its way the only sign of life is the adjustment sent
/// after half of it has arrived. 128 KiB in 30 seconds is within reach of any
/// usable link; russh's default of 2 MiB is not. A small window also keeps the
/// host from writing a backlog so long that it misses keepalive answers.
const CHANNEL_WINDOW: u32 = 256 * 1024;

/// The extended data type of standard error (RFC 4254).
const STDERR: u32 = 1;

/// Draws of four random bytes for one verification code. A redraw is rare, so
/// a source that wants more is broken.
const MAX_CODE_DRAWS: u32 = 64;

fn config() -> Arc<Config> {
    let mut config = Config::default();
    config.preferred = Preferred {
        kex: Cow::Borrowed(KEX),
        key: Cow::Borrowed(&[Algorithm::Ed25519]),
        // Authenticated encryption only, so no MAC is ever negotiated.
        cipher: Cow::Borrowed(&[cipher::CHACHA20_POLY1305]),
        compression: Cow::Borrowed(&[compression::NONE]),
        ..Preferred::DEFAULT
    };
    config.window_size = CHANNEL_WINDOW;
    // A vanished network is noticed by the keepalives, or, while a write is
    // blocked and they do not run, by the inactivity timeout.
    config.keepalive_interval = Some(KEEPALIVE_INTERVAL);
    config.keepalive_max = KEEPALIVE_MAX;
    config.inactivity_timeout = Some(INACTIVITY_TIMEOUT);
    Arc::new(config)
}

/// Why there is no session.
#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    /// The host key is not the one the invite names.
    #[error("the host is not the one this invite is from")]
    HostKeyMismatch,
    /// No common algorithm: the other end does not offer the required key
    /// exchange.
    #[error("the host does not offer the required encryption")]
    KeyExchangeRefused,
    /// The host did not accept the sign-in. It does not say why.
    #[error("the host did not accept the sign-in; the invite may be used up or wrong")]
    AuthenticationFailed,
    /// The host ended the connection instead of approving it.
    #[error("the host did not approve the session")]
    Refused,
    /// The connection ended or stopped answering.
    #[error("the connection to the host was lost")]
    Lost,
    /// The relay gave no connection.
    #[error(transparent)]
    Tunnel(#[from] TunnelError),
    /// The helper's audit log cannot be written.
    #[error("the audit log cannot be written")]
    AuditLog,
    /// No verification code could be drawn.
    #[error("the operating system provides no randomness")]
    Randomness,
}

impl From<russh::Error> for ConnectError {
    fn from(error: russh::Error) -> Self {
        match error {
            russh::Error::UnknownKey => Self::HostKeyMismatch,
            russh::Error::NoCommonAlgo { .. } => Self::KeyExchangeRefused,
            _ => Self::Lost,
        }
    }
}

/// Why a command has no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ExecError {
    /// No session is active. An [`ActiveSession`] never says this: it is for
    /// whoever has none yet.
    #[error("no session is active")]
    NotActive,
    /// The connection or the channel ended before the host said how the
    /// command ended. It may have run, completely or in part.
    #[error("the connection to the host was lost; how the command ended is unknown")]
    Lost,
    /// The command was not taken: too long, a timeout out of range, too many
    /// at once, or a request the host refused.
    #[error("the command was not accepted")]
    Refused,
    /// The helper's audit log cannot be written. A command that had not been
    /// recorded was not sent.
    #[error("the audit log cannot be written")]
    AuditLog,
}

/// A piece of a command's output. Untrusted data from the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Chunk {
    /// Standard output.
    Stdout(Bytes),
    /// Standard error.
    Stderr(Bytes),
}

/// How a connection ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// The host said goodbye.
    Goodbye,
    Lost,
}

/// The client's side of the SSH connection. It lives as long as the
/// connection's task, so dropping it says that the connection is over.
struct Pinned {
    host_key: HostKeyFingerprint,
    end: watch::Sender<Option<End>>,
}

impl client::Handler for Pinned {
    type Error = russh::Error;

    /// Only the key the invite names, and no certificate (invariant 3).
    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        Ok(key.algorithm() == Algorithm::Ed25519
            && key.fingerprint(HashAlg::Sha256).sha256() == Some(self.host_key.0))
    }

    async fn disconnected(
        &mut self,
        reason: DisconnectReason<Self::Error>,
    ) -> Result<(), Self::Error> {
        match reason {
            DisconnectReason::ReceivedDisconnect(_) => {
                self.end.send_replace(Some(End::Goodbye));
                Ok(())
            }
            DisconnectReason::Error(error) => Err(error),
        }
    }
}

impl Drop for Pinned {
    fn drop(&mut self) {
        self.end.send_if_modified(|end| {
            let unsaid = end.is_none();
            end.get_or_insert(End::Lost);
            unsaid
        });
    }
}

/// An authenticated connection. Dropping it cuts it off.
struct Link {
    handle: client::Handle<Pinned>,
    end: watch::Receiver<Option<End>>,
    _cord: Cord,
}

impl Link {
    fn ended(&self) -> Option<End> {
        *self.end.borrow()
    }

    async fn closed(&self) {
        // An error means the handler is gone, which is just as closed.
        let _ = self.end.clone().wait_for(Option::is_some).await;
    }
}

/// What the audit log says about a session.
struct Opened {
    session_id: SessionId,
    host_key: HostKeyFingerprint,
    device_key: String,
    label: String,
    relay: String,
}

/// An authenticated session that waits for the host person's approval.
pub struct PendingSession {
    link: Link,
    code: VerificationCode,
    opened: Opened,
}

/// An approved session. Only this can run commands.
pub struct ActiveSession {
    link: Link,
    log: AuditLog,
    /// The number of the last command. Held while a command is announced, so
    /// that the host sees the numbers rise.
    last_seq: Mutex<u64>,
}

/// The label of this helper, as `<user>@<machine>`.
pub fn default_label() -> String {
    let known = |name: Option<String>| {
        name.filter(|name| !name.is_empty())
            .unwrap_or_else(|| "unknown".to_owned())
    };
    format!(
        "{}@{}",
        known(platform::user_name()),
        known(platform::machine_name())
    )
}

/// Connects to the host of `invite` over `stream` and authenticates with the
/// device key and the one-time secret. `label` is what the host person is shown.
///
/// The invite's relay and session ID are not used to dial here: `stream` is
/// already paired.
///
/// # Errors
///
/// [`ConnectError`]. The whole of it is bounded by [`AUTH_TIMEOUT`], the time
/// the host allows for signing in.
pub async fn open<S>(
    stream: S,
    invite: &Invite,
    key: &DeviceKey,
    label: &str,
) -> Result<PendingSession, ConnectError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    timeout(AUTH_TIMEOUT, sign_in(stream, invite, key, label))
        .await
        .map_err(|_| ConnectError::Lost)?
}

/// Key exchange, public key, password, without waiting for anything else in
/// between: the host closes a connection that dawdles.
async fn sign_in<S>(
    stream: S,
    invite: &Invite,
    key: &DeviceKey,
    label: &str,
) -> Result<PendingSession, ConnectError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (end, ended) = watch::channel(None);
    let handler = Pinned {
        host_key: invite.host_key,
        end,
    };
    // Dropping the cord, as on every early return, ends russh's task.
    let (stream, cord) = Cut::new(stream);
    let mut handle = client::connect_stream(config(), stream, handler).await?;

    let public = PrivateKeyWithHashAlg::new(key.private_key(), None);
    match handle.authenticate_publickey(label, public).await? {
        AuthResult::Failure {
            partial_success: true,
            ..
        } => {}
        refused => return Err(not_admitted(&refused)),
    }
    let code = draw_code()?;
    let password = AuthPassword {
        secret: OneTimeSecret::from_bytes(*invite.secret.expose()),
        code,
    }
    .encode();
    // russh takes its own copy, which it does not wipe.
    let result = handle
        .authenticate_password(label, password.as_str())
        .await?;
    if !result.success() {
        return Err(not_admitted(&result));
    }
    Ok(PendingSession {
        link: Link {
            handle,
            end: ended,
            _cord: cord,
        },
        code,
        opened: Opened {
            session_id: invite.session_id,
            host_key: invite.host_key,
            device_key: key.fingerprint().to_string(),
            label: label.to_owned(),
            relay: invite.relay.as_str().to_owned(),
        },
    })
}

/// Why an authentication step did not go on. A connection that ended under it
/// reads to russh as a refusal that names no further method; the host's names
/// one.
fn not_admitted(result: &AuthResult) -> ConnectError {
    match result {
        AuthResult::Failure {
            remaining_methods, ..
        } if remaining_methods.is_empty() => ConnectError::Lost,
        _ => ConnectError::AuthenticationFailed,
    }
}

fn draw_code() -> Result<VerificationCode, ConnectError> {
    for _ in 0..MAX_CODE_DRAWS {
        let bytes = random::<4>().map_err(|_| ConnectError::Randomness)?;
        if let Some(code) = VerificationCode::from_entropy(*bytes) {
            return Ok(code);
        }
    }
    Err(ConnectError::Randomness)
}

impl PendingSession {
    /// The verification code the helper tells the host person.
    pub fn code(&self) -> VerificationCode {
        self.code
    }

    /// Waits for the host person's approval, then starts the helper's audit log
    /// of the session in `audit_dir`.
    ///
    /// # Errors
    ///
    /// [`ConnectError::Refused`] if the host ends the session instead,
    /// [`ConnectError::Lost`] if the connection is, and
    /// [`ConnectError::AuditLog`] if no log can be written.
    pub async fn approved(self, audit_dir: &Path) -> Result<ActiveSession, ConnectError> {
        let PendingSession { link, code, opened } = self;
        // Before the wait, so that a hopeless folder costs no approval.
        let directory = audit_dir.to_owned();
        tokio::task::spawn_blocking(move || platform::create_private_dir(&directory))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(ConnectError::AuditLog)?;

        // The host answers this only once it has decided. It has its own limit
        // for that; this one is for a host that says nothing at all.
        let answered = timeout(
            APPROVAL_TIMEOUT + CONNECT_TIMEOUT,
            link.handle.channel_open_session(),
        )
        .await
        .map_err(|_| ConnectError::Lost)?;
        let channel = match answered {
            Ok(channel) => channel,
            Err(russh::Error::ChannelOpenFailure(_)) => return Err(ConnectError::Refused),
            Err(_) => {
                return Err(match link.ended() {
                    Some(End::Goodbye) => ConnectError::Refused,
                    _ => ConnectError::Lost,
                });
            }
        };
        // It was only the question. A failure shows with the first command.
        let _ = channel.close().await;

        let log = AuditLog::create(audit_dir, &opened.session_id)
            .await
            .map_err(|_| ConnectError::AuditLog)?;
        log.append(Record::SessionOpened {
            side: Side::Helper,
            session_id: opened.session_id.to_string(),
            host_key: opened.host_key.to_string(),
            device_key: opened.device_key,
            helper_label: opened.label,
            verification_code: code.to_string(),
            relay: opened.relay,
            // The host does not tell; its log has it.
            elevated: false,
            version: env!("CARGO_PKG_VERSION").to_owned(),
        })
        .await
        .map_err(|_| ConnectError::AuditLog)?;
        Ok(ActiveSession {
            link,
            log,
            last_seq: Mutex::new(0),
        })
    }
}

/// What came back on the channel of one command.
struct Reply {
    stdout: OutputDigest,
    stderr: OutputDigest,
    status: Option<u32>,
    refused: bool,
}

/// Closes the channel of a command that nobody waits for any more, which makes
/// the host kill it.
struct Abandon(Option<Arc<ChannelWriteHalf<Msg>>>);

impl Drop for Abandon {
    fn drop(&mut self) {
        if let Some(channel) = self.0.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move {
                let _ = channel.close().await;
            });
        }
    }
}

impl ActiveSession {
    /// Runs `text` on the host in `shell`, or in the host's default shell, and
    /// returns how it ended. Output goes to `out` as it arrives.
    ///
    /// At most eight commands can run at once. The exit codes 124 and 125 are
    /// how the protocol says [`Exit::TimedOut`] and [`Exit::Killed`], so a
    /// command that itself exits with one of them reads as that. A host that
    /// refused to run a command says so on standard error, in a line that
    /// starts with `reachshell:`, and ends it as killed.
    ///
    /// Keep taking from `out`: a full channel holds the host back, and a host
    /// that can send nothing for 30 seconds ends the session. If the receiver
    /// is dropped, the output is discarded (the audit log still gets its hash)
    /// and the command runs to its end. Dropping the returned future instead
    /// kills the command and leaves it without a finished record.
    ///
    /// # Errors
    ///
    /// See [`ExecError`]. Never an exit status the host did not send.
    pub async fn exec(
        &self,
        shell: Option<Shell>,
        text: &str,
        timeout: Duration,
        out: mpsc::Sender<Chunk>,
    ) -> Result<Exit, ExecError> {
        // Whole seconds on the wire; a part of one counts as one.
        let timeout_secs = timeout
            .as_secs()
            .saturating_add(u64::from(timeout.subsec_nanos() > 0));
        if text.len() > MAX_COMMAND_LEN
            || timeout_secs == 0
            || timeout_secs > MAX_COMMAND_TIMEOUT.as_secs()
        {
            return Err(ExecError::Refused);
        }
        let timeout_secs = u32::try_from(timeout_secs).map_err(|_| ExecError::Refused)?;
        if self.link.ended().is_some() {
            return Err(ExecError::Lost);
        }
        let channel = match self.link.handle.channel_open_session().await {
            Ok(channel) => channel,
            Err(russh::Error::ChannelOpenFailure(_)) => return Err(ExecError::Refused),
            Err(_) => return Err(ExecError::Lost),
        };
        let (mut read, write) = channel.split();
        let write = Arc::new(write);
        let mut abandon = Abandon(Some(write.clone()));

        let (seq, sent) = self.announce(&write, shell, text, timeout_secs).await?;
        let reply = if sent {
            let send = async {
                // Either fails if the host has refused already; the reply says.
                let _ = write
                    .data_bytes(Bytes::copy_from_slice(text.as_bytes()))
                    .await;
                let _ = write.eof().await;
                std::future::pending::<()>().await;
            };
            // Read while sending: a host may refuse before it has all of it.
            tokio::select! {
                reply = receive(&mut read, out) => reply,
                () = send => return Err(ExecError::Lost),
            }
        } else {
            Reply::new()
        };
        // The host closed it, or it is gone.
        abandon.0 = None;

        let (exit, result) = match reply.status {
            _ if reply.refused => (
                Exit::Code(EXIT_REACHSHELL_ERROR.into()),
                Err(ExecError::Refused),
            ),
            Some(status) => {
                let exit = if status == u32::from(EXIT_TIMED_OUT) {
                    Exit::TimedOut
                } else if status == u32::from(EXIT_REACHSHELL_ERROR) {
                    Exit::Killed
                } else {
                    // As the protocol has it: the bits of the code.
                    Exit::Code(status as i32)
                };
                (exit.clone(), Ok(exit))
            }
            None => (Exit::Killed, Err(ExecError::Lost)),
        };
        let (stdout_sha256, stdout, stdout_cut) = reply.stdout.finish();
        let (stderr_sha256, stderr, stderr_cut) = reply.stderr.finish();
        self.log
            .append(Record::CommandFinished {
                seq,
                exit,
                stdout_sha256,
                stderr_sha256,
                stdout,
                stderr,
                truncated: stdout_cut || stderr_cut,
            })
            .await
            .map_err(|_| ExecError::AuditLog)?;
        result
    }

    /// Numbers the command, records it and sends its `exec` request. Returns
    /// the number and whether the request left.
    async fn announce(
        &self,
        write: &ChannelWriteHalf<Msg>,
        shell: Option<Shell>,
        text: &str,
        timeout_secs: u32,
    ) -> Result<(u64, bool), ExecError> {
        let mut last_seq = self.last_seq.lock().await;
        let seq = last_seq.saturating_add(1);
        let header = serde_json::to_vec(&ExecHeader {
            seq,
            shell,
            timeout_secs,
        })
        .map_err(|_| ExecError::Refused)?;
        // Taken before the record is written: a command that is abandoned
        // while it is written must not share its number with the next.
        *last_seq = seq;
        // Audit first: without this record nothing is sent.
        self.log
            .append(Record::CommandStarted {
                seq,
                shell: shell.map_or_else(|| "default".to_owned(), |shell| shell.to_string()),
                text: text.to_owned(),
                text_sha256: HEXLOWER.encode(&Sha256::digest(text.as_bytes())),
            })
            .await
            .map_err(|_| ExecError::AuditLog)?;
        Ok((seq, write.exec(true, header).await.is_ok()))
    }

    /// Resolves once the connection has ended, for whatever reason.
    pub async fn closed(&self) {
        self.link.closed().await;
    }

    /// Says goodbye, waits a little for the host to take it, and closes the
    /// audit log.
    pub async fn disconnect(self) {
        let reason = match self.link.ended() {
            Some(End::Goodbye) => "host disconnected",
            Some(End::Lost) => "connection lost",
            None => "helper disconnected",
        };
        let goodbye = async {
            let sent = self
                .link
                .handle
                .disconnect(Disconnect::ByApplication, "", "")
                .await;
            if sent.is_ok() {
                self.link.closed().await;
            }
        };
        // A host that does not take it loses the stream, with `self`.
        let _ = timeout(SHUTDOWN_TIMEOUT, goodbye).await;
        // Nothing to do about a failure: the log then shows as not closed.
        let _ = self
            .log
            .append(Record::SessionClosed {
                reason: reason.to_owned(),
            })
            .await;
    }
}

impl Reply {
    fn new() -> Self {
        Self {
            stdout: OutputDigest::new(),
            stderr: OutputDigest::new(),
            status: None,
            refused: false,
        }
    }
}

/// Reads a command's channel to its close, handing the output on.
async fn receive(channel: &mut ChannelReadHalf, out: mpsc::Sender<Chunk>) -> Reply {
    let mut reply = Reply::new();
    let mut out = Some(out);
    while let Some(message) = channel.wait().await {
        let chunk = match message {
            ChannelMsg::Data { data } => {
                reply.stdout.update(&data);
                Chunk::Stdout(data)
            }
            ChannelMsg::ExtendedData { data, ext: STDERR } => {
                reply.stderr.update(&data);
                Chunk::Stderr(data)
            }
            ChannelMsg::ExitStatus { exit_status } => {
                reply.status.get_or_insert(exit_status);
                continue;
            }
            ChannelMsg::Failure => {
                reply.refused = true;
                continue;
            }
            ChannelMsg::Close => break,
            _ => continue,
        };
        // With nobody left to take it, the channel is still drained, so that
        // the exit status arrives.
        if let Some(sender) = &out
            && sender.send(chunk).await.is_err()
        {
            out = None;
        }
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Invariant 2: the helper offers the hybrid key exchange and no other.
    #[test]
    fn the_client_offers_exactly_the_fixed_algorithms() {
        let config = config();
        let offered: Vec<&str> = config.preferred.kex.iter().map(AsRef::as_ref).collect();
        assert_eq!(
            offered,
            [
                "mlkem768x25519-sha256",
                "ext-info-c",
                "ext-info-s",
                "kex-strict-c-v00@openssh.com",
                "kex-strict-s-v00@openssh.com",
            ]
        );
        assert_eq!(config.preferred.key.as_ref(), [Algorithm::Ed25519]);
        assert_eq!(
            config.preferred.cipher.as_ref(),
            [cipher::CHACHA20_POLY1305]
        );
        assert_eq!(config.preferred.compression.as_ref(), [compression::NONE]);
        assert!(config.window_size <= 256 * 1024);
    }
}
