//! The SSH client role: connecting, authenticating, waiting for approval and
//! running commands. Transfers are in `transfer`.
//!
//! # Never a wrong result
//!
//! A command has a result only if the host has said how it ended: an exit
//! status followed by end of file or close on the channel. A channel or a
//! connection that ends without both is [`ExecError::Lost`], and so is a
//! command whose output could not all be handed on because the connection ended.
//!
//! # No waiting without end
//!
//! The channel open and the `exec` request of a command have
//! [`CONNECT_TIMEOUT`]. Its result has no fixed limit, since a slow link may
//! need long: once the command's own timeout and [`COMMAND_END_GRACE`] have
//! passed, it is given up after [`COMMAND_SILENCE_LIMIT`] of silence.
//! [`ActiveSession::disconnect`] ends every command whatever state the
//! connection is in.
//!
//! # The host's places
//!
//! The host runs eight commands at once, and a channel holds one of those places
//! from its open to its close. So a channel open is never abandoned: it is
//! waited for in a task of its own, and a channel nobody waits for any more is
//! closed when it arrives. No more opens wait than the host has places. Once
//! every one of them has waited for [`OPEN_ANSWER_LIMIT`], which is far longer
//! than its caller does, the host answers nothing and nothing more could be
//! asked of it: the connection is given up as lost at that moment.
//!
//! # Audit first
//!
//! A command is written to the helper's audit log before it is sent, with the
//! same number and hashes the host records, so that the two logs can be
//! compared command by command.

use std::borrow::Cow;
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use data_encoding::HEXLOWER;
use reach_audit::{DEFAULT_SHELL, Exit, OutputDigest, Record, Side};
use reach_proto::code::VerificationCode;
use reach_proto::exec::{AuthPassword, ExecHeader, Shell};
use reach_proto::ids::{HostKeyFingerprint, OneTimeSecret, SessionId};
use reach_proto::invite::Invite;
use reach_proto::limits::{
    APPROVAL_TIMEOUT, AUTH_TIMEOUT, CHANNEL_WINDOW, COMMAND_END_GRACE, COMMAND_SILENCE_LIMIT,
    CONNECT_TIMEOUT, EXIT_REACHSHELL_ERROR, EXIT_TIMED_OUT, INACTIVITY_TIMEOUT, KEEPALIVE_INTERVAL,
    KEEPALIVE_MAX, MAX_COMMAND_LEN, MAX_COMMAND_TIMEOUT, MAX_CONCURRENT_COMMANDS,
    OPEN_ANSWER_LIMIT, SHUTDOWN_TIMEOUT,
};
use reach_proto::transfer::{Request, encode_request};
use reach_transfer::blocking;
use reach_tunnel::{ReadAhead, TunnelError};
use russh::client::{self, AuthResult, Config, DisconnectReason, Msg};
use russh::keys::{Algorithm, HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{
    Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect, Preferred, cipher,
    compression, kex,
};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Mutex, RwLock, mpsc, oneshot, watch};
use tokio::time::{Instant, timeout, timeout_at};

use crate::audit::AuditLog;
use crate::device_key::DeviceKey;
use crate::ended;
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

/// The extended data type of standard error (RFC 4254).
pub(crate) const STDERR: u32 = 1;

/// Draws of four random bytes for one verification code. A redraw is rare, so
/// a source that wants more is broken.
const MAX_CODE_DRAWS: u32 = 64;

fn config() -> Arc<Config> {
    let mut config = Config::default();
    config.preferred = Preferred {
        kex: Cow::Borrowed(KEX),
        key: Cow::Borrowed(&[Algorithm::Ed25519]),
        // Each field is named, so that none falls back to a default unseen.
        cipher: Cow::Borrowed(&[cipher::CHACHA20_POLY1305]),
        compression: Cow::Borrowed(&[compression::NONE]),
        // The one list that is russh's own, and so can change with it. The
        // cipher authenticates by itself: no MAC is ever negotiated.
        mac: Preferred::DEFAULT.mac,
        host_key_certificates: Cow::Borrowed(&[]),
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
    #[error("{}", ended::SIGN_IN_FAILED)]
    AuthenticationFailed,
    /// The host ended the connection instead of approving it.
    #[error("{}", ended::REFUSED)]
    Refused,
    /// The connection ended or stopped answering.
    #[error("{}", ended::CONNECTION_LOST)]
    Lost,
    /// The relay gave no connection.
    #[error(transparent)]
    Tunnel(#[from] TunnelError),
    /// The helper's audit log cannot be written, and why.
    #[error("{line}{0}", line = ended::NO_AUDIT_LOG)]
    AuditLog(std::io::Error),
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
    /// The connection or the channel ended, or the host fell silent, before
    /// the result and all of the output were here. The command may have run,
    /// completely or in part. (A command whose channel the host does not open
    /// in time was not sent and is [`Refused`](Self::Refused), not this.)
    #[error(
        "the session ended or the connection to the host was lost before the result was here; \
         how the command ended is unknown"
    )]
    Lost,
    /// The command was not taken and did not run: too long, a timeout out of
    /// range, too many at once, a channel the host did not open in time, or a
    /// request the host refused.
    #[error("the command was not accepted")]
    Refused,
    /// The helper's audit log cannot be written. A command that had not been
    /// recorded was not sent.
    #[error("the audit log cannot be written")]
    AuditLog,
    /// What the host said about itself is no answer. Only
    /// [`ActiveSession::info`] says this; the session goes on.
    #[error("the host's answer could not be understood")]
    BadAnswer,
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
pub(crate) enum End {
    /// The host said goodbye.
    Goodbye,
    Lost,
}

/// What the helper's audit log says of a session whose connection had ended this
/// way, or not yet, when this side closed it.
pub(crate) fn reason(end: Option<End>) -> &'static str {
    match end {
        Some(End::Goodbye) => ended::LOG_HOST,
        Some(End::Lost) => ended::LOG_LOST,
        None => ended::LOG_HELPER,
    }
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
pub(crate) struct Link {
    /// Shared with the tasks that wait for a channel to open.
    handle: Arc<client::Handle<Pinned>>,
    end: watch::Receiver<Option<End>>,
    /// The sender of `end`, for a connection that is given up as lost.
    give_up: watch::Sender<Option<End>>,
    /// Taken to cut the connection off.
    cord: StdMutex<Option<Cord>>,
    /// True once this side has cut the connection off. Its end may never be
    /// reported: russh does not look at the stream while it waits for the
    /// reader of a channel.
    severed: watch::Sender<bool>,
}

impl Link {
    fn ended(&self) -> Option<End> {
        *self.end.borrow()
    }

    /// Whether there is nothing more to send on.
    fn is_over(&self) -> bool {
        self.ended().is_some() || *self.severed.borrow()
    }

    /// Has the stream wait for the host's end after the goodbye of this side.
    fn leave(&self) {
        let cord = self.cord.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(cord) = &*cord {
            cord.leave();
        }
    }

    /// Cuts the stream off, and lets go of everything that waits for the host.
    fn cut(&self) {
        self.severed.send_replace(true);
        drop(
            self.cord
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
    }

    /// Gives the connection up as lost, unless it has ended already, and cuts it
    /// off: the host answers nothing any more.
    fn lose(&self) {
        // A goodbye that came first stays the reason. No test comes here with
        // one: a connection that has ended answers its opens with an error.
        self.give_up.send_if_modified(|end| {
            let unsaid = end.is_none();
            end.get_or_insert(End::Lost);
            unsaid
        });
        self.cut();
    }

    /// Resolves once this side has cut the connection off.
    pub(crate) async fn severed(&self) {
        // The sender lives as long as `self`.
        let _ = self.severed.subscribe().wait_for(|&severed| severed).await;
    }

    async fn closed(&self) {
        let mut end = self.end.clone();
        tokio::select! {
            // An error means the handler is gone, which is just as closed.
            _ = end.wait_for(Option::is_some) => {}
            () = self.severed() => {}
        }
    }
}

/// The channel opens that wait for the host's answer, each with the time it was
/// asked at: as many as the host has places for commands, and no more.
#[derive(Default)]
struct Opens(StdMutex<Vec<Arc<Instant>>>);

/// One of [`Opens`], until it is dropped.
struct Waiting {
    opens: Arc<Opens>,
    since: Arc<Instant>,
}

impl Opens {
    fn all(&self) -> std::sync::MutexGuard<'_, Vec<Arc<Instant>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A place among them, if one is left.
    fn wait(opens: &Arc<Self>) -> Option<Waiting> {
        let mut all = opens.all();
        if all.len() >= MAX_CONCURRENT_COMMANDS {
            return None;
        }
        let since = Arc::new(Instant::now());
        all.push(since.clone());
        Some(Waiting {
            opens: opens.clone(),
            since,
        })
    }

    /// Whether every place is taken by an open that has waited for as long as a
    /// host may take, or longer.
    fn unanswered(&self) -> bool {
        let all = self.all();
        all.len() >= MAX_CONCURRENT_COMMANDS
            && all.iter().all(|since| since.elapsed() >= OPEN_ANSWER_LIMIT)
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut all = self.opens.all();
        all.retain(|since| !Arc::ptr_eq(since, &self.since));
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
    link: Arc<Link>,
    code: VerificationCode,
    opened: Opened,
}

/// An approved session. Only this can run commands and transfer files.
pub struct ActiveSession {
    /// Held weakly by the tasks that wait for a channel to open.
    pub(crate) link: Arc<Link>,
    log: AuditLog,
    /// The hash of the first line of the log, from when it was written.
    first_line: [u8; 32],
    /// True once a record could not be written, which ends the session.
    log_failed: watch::Sender<bool>,
    /// The channel opens that wait for the host. A host that never answers must
    /// not collect more and more of them.
    opening: Arc<Opens>,
    /// The number of the last command or transfer. Held while one is announced, so
    /// that the host sees the numbers rise.
    last_seq: Mutex<u64>,
    /// Read-held by every running command, so that the log is closed after the
    /// last of their records.
    pub(crate) commands: RwLock<()>,
}

/// What the system says, or a word for its saying nothing.
fn known(name: Option<String>) -> String {
    name.filter(|name| !name.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

/// The label of this helper, as `<user>@<machine>`.
pub fn default_label() -> String {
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
        end: end.clone(),
    };
    // Dropping the cord, as on every early return, ends russh's task.
    // russh does not read while it writes: when the host does the same, one of
    // the two has to.
    let (stream, cord) = Cut::new(ReadAhead::new(stream));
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
        link: Arc::new(Link {
            handle: Arc::new(handle),
            end: ended,
            give_up: end,
            cord: StdMutex::new(Some(cord)),
            severed: watch::Sender::new(false),
        }),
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
        blocking(move || reach_audit::prepare_directory(&directory))
            .await
            .and_then(|prepared| prepared)
            .map_err(ConnectError::AuditLog)?;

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
                // The goodbye is reported only once the stream is closed,
                // which can take a moment after the channel already fails.
                let _ = timeout(SHUTDOWN_TIMEOUT * 2, link.closed()).await;
                return Err(match link.ended() {
                    Some(End::Goodbye) => ConnectError::Refused,
                    _ => ConnectError::Lost,
                });
            }
        };
        // It was only the question. A failure shows with the first command.
        close(channel).await;

        let log = AuditLog::create(audit_dir, &opened.session_id)
            .await
            .map_err(ConnectError::AuditLog)?;
        let first_line = log
            .append(Record::SessionOpened {
                side: Side::Helper,
                session_id: opened.session_id.to_string(),
                host_key: opened.host_key.to_string(),
                device_key: opened.device_key,
                helper_label: opened.label,
                verification_code: code.to_string(),
                relay: opened.relay,
                // The host does not tell; its log has it.
                elevated: None,
                version: env!("CARGO_PKG_VERSION").to_owned(),
            })
            .await
            .map_err(|_| {
                ConnectError::AuditLog(std::io::Error::other("its first record was not written"))
            })?;
        Ok(ActiveSession {
            link,
            log,
            first_line,
            log_failed: watch::Sender::new(false),
            opening: Arc::default(),
            last_seq: Mutex::new(0),
            commands: RwLock::new(()),
        })
    }
}

/// What came back on the channel of one command.
struct Reply {
    stdout: OutputDigest,
    stderr: OutputDigest,
    status: Option<u32>,
    /// End of file or close has followed the status.
    confirmed: bool,
    refused: bool,
    /// The channel is over: closed by the host, or gone with the connection.
    over: bool,
    /// Output was left behind because the connection ended.
    undelivered: bool,
}

/// A channel that has opened and that no command has taken yet. Dropped, it is
/// closed, so that the host's place returns.
struct Unclaimed(Option<Channel<Msg>>);

impl Drop for Unclaimed {
    fn drop(&mut self) {
        if let Some(channel) = self.0.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(close(channel));
        }
    }
}

/// Closes a channel whose output nobody will read.
///
/// The read half goes first. The close waits for a place in the queue to the
/// connection task, and that task can be waiting for this channel's reader.
async fn close(channel: Channel<Msg>) {
    let (read, write) = channel.split();
    drop(read);
    let _ = write.close().await;
}

/// Closes the channel of a command or transfer that nobody waits for any more,
/// which makes the host end it.
pub(crate) struct Abandon(pub(crate) Option<Arc<ChannelWriteHalf<Msg>>>);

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
    /// A command whose outcome is unknown ([`ExecError::Lost`]) is recorded in
    /// the helper's log as [`Exit::Killed`]: the log has no outcome of its own
    /// for it.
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
    /// and the command runs to its end. Once the connection has ended, output
    /// that `out` has no room for is no longer handed on. Dropping the returned
    /// future instead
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
        let limit = timeout;
        // Whole seconds on the wire; a part of one counts as one.
        let timeout_secs = limit
            .as_secs()
            .saturating_add(u64::from(limit.subsec_nanos() > 0));
        if text.len() > MAX_COMMAND_LEN
            || timeout_secs == 0
            || timeout_secs > MAX_COMMAND_TIMEOUT.as_secs()
        {
            return Err(ExecError::Refused);
        }
        let timeout_secs = u32::try_from(timeout_secs).map_err(|_| ExecError::Refused)?;
        let _running = self.commands.read().await;
        self.usable()?;
        let (mut read, write) = self.open_channel().await?.split();
        let write = Arc::new(write);
        let mut abandon = Abandon(Some(write.clone()));

        let announced = self.announce(&write, |seq| {
            let record = Record::CommandStarted {
                seq,
                shell: shell.map_or_else(|| DEFAULT_SHELL.to_owned(), |shell| shell.to_string()),
                text: text.to_owned(),
                text_sha256: HEXLOWER.encode(&Sha256::digest(text.as_bytes())),
            };
            let header = ExecHeader {
                seq,
                shell,
                timeout_secs,
            };
            (record, encode_request(&Request::Command(header)))
        });
        let (seq, sent) = announced.await?;
        let reply = if sent {
            let send = async {
                // Either fails if the host has refused already; the reply says.
                let _ = write
                    .data_bytes(Bytes::copy_from_slice(text.as_bytes()))
                    .await;
                let _ = write.eof().await;
                std::future::pending::<()>().await;
            };
            let patient_until = Instant::now() + limit + COMMAND_END_GRACE;
            // Read while sending: a host may refuse before it has all of it.
            tokio::select! {
                reply = receive(&mut read, out, &self.link, patient_until) => reply,
                () = send => return Err(ExecError::Lost),
            }
        } else {
            Reply::new()
        };
        // Otherwise the command was given up: closing its channel kills it.
        if reply.over {
            abandon.0 = None;
        }

        let status = reply.status.filter(|_| reply.confirmed);
        let (exit, result) = match status {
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
        self.record(Record::CommandFinished {
            seq,
            exit,
            stdout_sha256,
            stderr_sha256,
            stdout,
            stderr,
            truncated: stdout_cut || stderr_cut,
        })
        .await?;
        // A result without all of its output would be a wrong one.
        if reply.undelivered {
            return result.and(Err(ExecError::Lost));
        }
        result
    }

    /// Whether anything can still be asked of the host.
    pub(crate) fn usable(&self) -> Result<(), ExecError> {
        if self.log_failed() {
            return Err(ExecError::AuditLog);
        }
        if self.link.is_over() {
            return Err(ExecError::Lost);
        }
        Ok(())
    }

    /// Whether the host has said goodbye, rather than the connection being
    /// gone.
    pub(crate) fn host_ended(&self) -> bool {
        self.link.ended() == Some(End::Goodbye)
    }

    /// Whether the session is over because the audit log could not be written.
    pub fn log_failed(&self) -> bool {
        *self.log_failed.borrow()
    }

    /// Writes a record. A failure ends the session: see [`closed`](Self::closed).
    pub(crate) async fn record(&self, record: Record) -> Result<(), ExecError> {
        self.log.append(record).await.map(drop).map_err(|_| {
            self.log_failed.send_replace(true);
            ExecError::AuditLog
        })
    }

    /// Where the audit log of the session was created, as an absolute path, and the
    /// hash of its first line. Both are as the session wrote them: nothing is read from
    /// the disk, where something else can have taken the log's place.
    pub(crate) fn own_log(&self) -> (&Path, [u8; 32]) {
        (self.log.path(), self.first_line)
    }

    /// Opens the channel of one command or transfer.
    pub(crate) async fn open_channel(&self) -> Result<Channel<Msg>, ExecError> {
        // The host would run no more than these.
        let Some(waiting) = Opens::wait(&self.opening) else {
            // Nothing of the command has been sent.
            return Err(match self.link.is_over() {
                true => ExecError::Lost,
                false => ExecError::Refused,
            });
        };
        let handle = self.link.handle.clone();
        // Not kept alive by a host that does not answer.
        let link = Arc::downgrade(&self.link);
        let (answer, answered) = oneshot::channel();
        // Not given up with its caller: the host takes a place when it gets the
        // request. The task ends with the connection at the latest.
        tokio::spawn(async move {
            let opening = handle.channel_open_session();
            tokio::pin!(opening);
            let opened = tokio::select! {
                opened = &mut opening => opened,
                () = tokio::time::sleep(OPEN_ANSWER_LIMIT) => {
                    // The last of them to have waited that long finds it so,
                    // whether or not anybody asks for anything more.
                    if waiting.opens.unanswered() && let Some(link) = link.upgrade() {
                        link.lose();
                    }
                    opening.await
                }
            };
            drop(waiting);
            // With nobody waiting, the channel is dropped here and so closed.
            let _ = answer.send(opened.map(|channel| Unclaimed(Some(channel))));
        });
        let answered = tokio::select! {
            () = self.link.severed() => return Err(ExecError::Lost),
            answered = tokio::time::timeout(CONNECT_TIMEOUT, answered) => answered,
        };
        match answered {
            // Nothing of the command has been sent.
            Err(_) => Err(ExecError::Refused),
            Ok(Ok(Ok(mut unclaimed))) => unclaimed.0.take().ok_or(ExecError::Lost),
            Ok(Ok(Err(russh::Error::ChannelOpenFailure(_)))) => Err(ExecError::Refused),
            Ok(_) => Err(ExecError::Lost),
        }
    }

    /// Numbers a command or transfer, writes the record that `begin` makes of the
    /// number and sends its header. Returns the number and whether the header
    /// left.
    pub(crate) async fn announce(
        &self,
        write: &ChannelWriteHalf<Msg>,
        begin: impl FnOnce(u64) -> (Record, Vec<u8>),
    ) -> Result<(u64, bool), ExecError> {
        let mut last_seq = self.last_seq.lock().await;
        let seq = last_seq.saturating_add(1);
        let (record, header) = begin(seq);
        // Taken before the record is written: a command that is abandoned
        // while it is written must not share its number with the next.
        *last_seq = seq;
        // Audit first: without this record nothing is sent.
        self.record(record).await?;
        let sent = tokio::select! {
            () = self.link.severed() => false,
            sent = tokio::time::timeout(CONNECT_TIMEOUT, write.exec(true, header)) => {
                matches!(sent, Ok(Ok(())))
            }
        };
        Ok((seq, sent))
    }

    /// Resolves once the connection has ended, for whatever reason,
    /// [`disconnect`](Self::disconnect) has cut it off, or the audit log could
    /// not be written ([`log_failed`](Self::log_failed)). In the last case the
    /// caller has to disconnect: without a log there is no session.
    ///
    /// One case keeps the end from being noticed: a host that sends a command
    /// more separate messages than are queued for it (an honest one does not),
    /// while the caller of that command takes no output. It lasts until that
    /// caller takes output, drops the command, or calls `disconnect`.
    pub async fn closed(&self) {
        let mut log_failed = self.log_failed.subscribe();
        tokio::select! {
            () = self.link.closed() => {}
            // The sender lives as long as `self`.
            _ = log_failed.wait_for(|&failed| failed) => {}
        }
    }

    /// Ends the session: says goodbye, reads and drops what still arrives until
    /// the other end closes, cuts the connection off if all that takes longer
    /// than [`SHUTDOWN_TIMEOUT`], lets the running commands finish their records
    /// (they end as [`ExecError::Lost`]) and closes the audit log. Calling it
    /// again does nothing.
    ///
    /// The running [`exec`](Self::exec) futures have to be polled meanwhile; one
    /// that is not is waited for only a few seconds and then has no finished
    /// record.
    pub async fn disconnect(&self) {
        let reason = reason(self.link.ended());
        self.link.leave();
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
        let _ = timeout(SHUTDOWN_TIMEOUT, goodbye).await;
        // Ends the commands even if the connection cannot report its end.
        self.link.cut();
        let _last = timeout(SHUTDOWN_TIMEOUT, self.commands.write()).await;
        self.log
            .close(Record::SessionClosed {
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
            confirmed: false,
            refused: false,
            over: false,
            undelivered: false,
        }
    }
}

/// Reads a command's channel to its close, handing the output on. Gives up on a
/// channel once it has been silent for [`COMMAND_SILENCE_LIMIT`], counted from
/// its last message or from `patient_until`, whichever is later, and on a
/// connection that was cut off and cannot say so.
async fn receive(
    channel: &mut ChannelReadHalf,
    out: mpsc::Sender<Chunk>,
    link: &Link,
    patient_until: Instant,
) -> Reply {
    let mut reply = Reply::new();
    let mut out = Some(out);
    loop {
        let deadline = patient_until.max(Instant::now()) + COMMAND_SILENCE_LIMIT;
        let message = tokio::select! {
            biased;
            // With the end reported, what is queued is still read, for the log.
            () = link.severed(), if link.ended().is_none() => {
                // The guard is as old as this wait. The host's goodbye may have
                // arrived since, and with it all that is queued.
                if link.ended().is_some() {
                    continue;
                }
                reply.undelivered = true;
                break;
            }
            waited = timeout_at(deadline, channel.wait()) => match waited {
                Ok(message) => message,
                Err(_) => break,
            },
        };
        let chunk = match message {
            Some(ChannelMsg::Data { data }) => {
                reply.stdout.update(&data);
                Chunk::Stdout(data)
            }
            Some(ChannelMsg::ExtendedData { data, ext: STDERR }) => {
                reply.stderr.update(&data);
                Chunk::Stderr(data)
            }
            Some(ChannelMsg::ExitStatus { exit_status }) => {
                reply.status.get_or_insert(exit_status);
                continue;
            }
            Some(ChannelMsg::Eof) => {
                reply.confirmed |= reply.status.is_some();
                continue;
            }
            Some(ChannelMsg::Failure) => {
                reply.refused = true;
                continue;
            }
            Some(ChannelMsg::Close) => {
                reply.confirmed |= reply.status.is_some();
                reply.over = true;
                break;
            }
            Some(_) => continue,
            None => {
                reply.over = true;
                break;
            }
        };
        // With nobody left to take it, the channel is still drained, so that
        // the exit status arrives and the log gets all of the output.
        if let Some(sender) = &out {
            tokio::select! {
                biased;
                sent = sender.send(chunk) => if sent.is_err() {
                    out = None;
                },
                // Waiting on would hide that the session is over.
                () = link.closed() => {
                    reply.undelivered = true;
                    out = None;
                }
            }
        }
    }
    reply
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use reach_proto::ids::RelayUrl;
    use russh::server::{Auth, ChannelOpenHandle, Handler, Session};
    use russh::{Channel, ChannelId, MethodKind, MethodSet};

    use super::*;

    /// Lets the helper in, counts the `exec` requests that reach it, and floods
    /// every channel after the first before it says goodbye.
    struct Counting {
        sent: Arc<AtomicUsize>,
        opens: usize,
    }

    impl Handler for Counting {
        type Error = russh::Error;

        async fn auth_publickey(
            &mut self,
            _user: &str,
            _key: russh::server::VerifiedPublicKey<'_>,
        ) -> Result<Auth, Self::Error> {
            Ok(Auth::Reject {
                proceed_with_methods: Some(MethodSet::from([MethodKind::Password].as_slice())),
                partial_success: true,
            })
        }

        async fn auth_password(&mut self, _: &str, _: &str) -> Result<Auth, Self::Error> {
            Ok(Auth::Accept)
        }

        async fn channel_open_session(
            &mut self,
            _channel: Channel<russh::server::Msg>,
            reply: ChannelOpenHandle,
            session: &mut Session,
        ) -> Result<(), Self::Error> {
            self.opens += 1;
            let flood = (self.opens > 1).then(|| (_channel.id(), session.handle()));
            reply.accept().await;
            if let Some((id, handle)) = flood {
                tokio::spawn(async move {
                    // More separate messages than the client queues.
                    for _ in 0..200 {
                        let _ = handle.data(id, "x").await;
                        let _ = handle.exit_status_request(id, 0).await;
                    }
                    let _ = handle
                        .disconnect(Disconnect::ByApplication, String::new(), String::new())
                        .await;
                });
            }
            Ok(())
        }

        async fn exec_request(
            &mut self,
            _channel: ChannelId,
            _data: &[u8],
            _session: &mut Session,
        ) -> Result<(), Self::Error> {
            self.sent.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    /// An approved session with a [`Counting`] server, its task, and the count.
    pub(crate) async fn counted(
        dir: &Path,
    ) -> (ActiveSession, tokio::task::JoinHandle<()>, Arc<AtomicUsize>) {
        let key = DeviceKey::load_or_create(&dir.join("device_key")).unwrap();
        let host =
            russh::keys::PrivateKey::random(&mut russh::keys::key::safe_rng(), Algorithm::Ed25519)
                .unwrap();
        let digest = host.public_key().fingerprint(HashAlg::Sha256).sha256();
        let invite = Invite {
            relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
            access_token: None,
            session_id: "000102030405060708090a0b0c0d0eff".parse().unwrap(),
            host_key: HostKeyFingerprint(digest.unwrap()),
            secret: OneTimeSecret::from_bytes([7; 32]),
        };
        let (near, far) = tokio::io::duplex(64 * 1024);
        let sent = Arc::new(AtomicUsize::new(0));
        let handler = Counting {
            sent: sent.clone(),
            opens: 0,
        };
        let config = reach_host::server_config(host);
        let server = tokio::spawn(async move {
            if let Ok(session) = russh::server::run_stream(config, far, handler).await {
                let _ = session.await;
            }
        });
        let pending = open(near, &invite, &key, "anna@laptop").await.unwrap();
        let session = pending.approved(&dir.join("logs")).await.unwrap();
        (session, server, sent)
    }

    #[tokio::test(start_paused = true)]
    async fn closing_an_unclaimed_channel_does_not_wait_with_its_queue_full() {
        let dir = tempfile::tempdir().unwrap();
        let (session, _server, _) = counted(dir.path()).await;
        let channel = session.link.handle.channel_open_session().await.unwrap();
        // Idle again only once the flood has filled the channel's queue and the
        // connection task waits for a reader.
        tokio::time::sleep(Duration::from_secs(1)).await;
        // And its own queue is full, so that the close has to wait.
        for _ in 0..20 {
            let handle = session.link.handle.clone();
            tokio::spawn(async move { handle.send_keepalive(false).await });
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(
            session.link.ended().is_none(),
            "the connection is not stuck"
        );

        drop(Unclaimed(Some(channel)));
        timeout(Duration::from_secs(3600), session.link.closed())
            .await
            .expect("the connection gets on to the goodbye");
    }

    #[tokio::test]
    async fn a_command_that_cannot_be_recorded_is_not_sent() {
        let dir = tempfile::tempdir().unwrap();
        let (session, server, sent) = counted(dir.path()).await;
        // From here on no record can be written.
        session
            .log
            .close(Record::SessionClosed {
                reason: "test".to_owned(),
            })
            .await;

        let (out, _chunks) = mpsc::channel(1);
        let ended = session.exec(None, "id", Duration::from_secs(1), out);
        // One that is sent after all is never answered.
        let ended = timeout(Duration::from_secs(10), ended).await;
        assert_eq!(ended, Ok(Err(ExecError::AuditLog)));
        // Everything this side queued has arrived once the server is gone.
        session.disconnect().await;
        timeout(Duration::from_secs(60), server)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(sent.load(Ordering::SeqCst), 0);
    }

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

    /// Whoever asks for a session that is over learns it before anything is
    /// sent, also while the connection has not reported its end.
    #[tokio::test(start_paused = true)]
    async fn a_connection_is_over_once_it_is_cut_off() {
        let dir = tempfile::tempdir().unwrap();
        let (session, _server, _) = counted(dir.path()).await;
        assert!(!session.log_failed());
        assert_eq!(session.usable(), Ok(()));
        session.link.cut();
        assert_eq!(session.link.ended(), None);
        assert_eq!(session.usable(), Err(ExecError::Lost));
    }

    /// Every one that is answered makes room for one more, and no other does.
    #[test]
    fn an_answered_open_gives_back_its_own_place() {
        let opens = Arc::new(Opens::default());
        let mut waiting: Vec<Waiting> = (0..MAX_CONCURRENT_COMMANDS)
            .map(|_| Opens::wait(&opens).expect("a place"))
            .collect();
        assert!(Opens::wait(&opens).is_none(), "one too many");
        drop(waiting.pop());
        assert_eq!(opens.all().len(), MAX_CONCURRENT_COMMANDS - 1);
        waiting.push(Opens::wait(&opens).expect("the place that was given back"));
        assert!(Opens::wait(&opens).is_none(), "one too many");
    }

    #[test]
    fn a_connection_that_went_is_not_a_refusal_of_the_host() {
        let refused = |methods: &[MethodKind]| AuthResult::Failure {
            remaining_methods: MethodSet::from(methods),
            partial_success: false,
        };
        assert!(matches!(not_admitted(&refused(&[])), ConnectError::Lost));
        assert!(matches!(
            not_admitted(&refused(&[MethodKind::Password])),
            ConnectError::AuthenticationFailed
        ));
    }

    #[test]
    fn a_name_the_system_does_not_say_is_unknown() {
        assert_eq!(known(Some("anna".to_owned())), "anna");
        assert_eq!(known(Some(String::new())), "unknown");
        assert_eq!(known(None), "unknown");
    }
}
