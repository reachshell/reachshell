//! The side of the session process: accepting local clients and answering
//! them.
//!
//! Nothing a local client does, or fails to do, holds up the connection to the
//! host: it has a time limit for its request, a limit on how long it may keep a
//! message waiting, and one on how long it may hold back a command's output. A
//! client that leaves or is given up does not end its command or transfer, which
//! runs to its end and is recorded, and keeps its place among the requests until
//! then.
//!
//! A connection is closed by the session process only once its client has left
//! or has been given up, since closing it can throw away what the client has
//! not read. So the connections that exist are those of the limit, and beside
//! them as many again whose clients were turned away.

use std::num::NonZeroU64;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use data_encoding::{BASE64, HEXLOWER};
use reach_proto::limits::{
    IPC_BACKLOG_MESSAGES, IPC_OUTPUT_CHUNK, IPC_STALL_BYTES, IPC_WRITE_TIMEOUT, MAX_COMMAND_LEN,
    MAX_IPC_CONNECTIONS,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout};

use super::frame::{self, ErrorKind, Reply, Request, State};
use crate::platform::Listener;
use crate::session::Phase;
use crate::transfer::is_remote_path;
use crate::{ActiveSession, Chunk, ExecError, TransferError, Transferred};

/// How long the session process, once its socket is gone, waits for the
/// replies still on their way.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(10);

/// The places a request other than `disconnect` can have. The one left over is
/// for `disconnect`, so that commands and transfers that run for long cannot
/// keep the helper from ending them. A command, a transfer or a question to the
/// host keeps its place until it has ended, with or without its client, so no
/// more of them run than there are places.
const OTHER_REQUESTS: usize = MAX_IPC_CONNECTIONS - 1;

/// How long the session process, once its log is closed, waits for the client that
/// watches that log to ask for it once more.
pub(crate) const LAST_LOG_TIMEOUT: Duration = Duration::from_secs(3);

/// A client watches the log if it asked for it this short a time before the end. The app
/// asks once a second for the session in view, and for no other.
const LOG_WATCHED_WITHIN: Duration = Duration::from_secs(5);

/// The most clients that are waited for after they were told [`BUSY`], or that
/// their request is none. They keep
/// no connection place meanwhile, or a few of them that do not leave would keep
/// `disconnect` out. One beyond these is not waited for.
const TURNED_AWAY: usize = MAX_IPC_CONNECTIONS;

const BUSY: &str =
    "the session process is busy: too many requests are running; try again when one has ended";
const LOCAL_NOT_ABSOLUTE: &str = "the path on this computer has to be absolute";
const LOG_PATH_NOT_TOLD: &str = "the path of the audit log is too long or is not Unicode";
const BAD_REMOTE: &str = "the path on the host has to be 1 to 4096 bytes long, without a NUL";

/// What a connection needs to know of its session process.
#[derive(Clone)]
pub(crate) struct Shared {
    pub(crate) phase: watch::Receiver<Phase>,
    /// The verification code.
    pub(crate) code: String,
    /// Asks the session process to end the session.
    pub(crate) stop: mpsc::Sender<()>,
    /// True once the name is free again.
    pub(crate) released: watch::Receiver<bool>,
    pub(crate) request_timeout: Duration,
    pub(crate) stall_limit: Duration,
    /// See [`OTHER_REQUESTS`].
    pub(crate) others: Arc<Semaphore>,
    /// See [`TURNED_AWAY`].
    pub(crate) turned_away: Arc<Semaphore>,
    pub(crate) last_log: Arc<LastLog>,
}

/// What a session process says of its log once the session is over, if a client asked for
/// it before. Otherwise nobody is told, and only for who watches the log the process
/// stays.
#[derive(Default)]
pub(crate) struct LastLog {
    /// When the log was last named while the session was active.
    named: Mutex<Option<Instant>>,
    /// Whether a client watched it when the session ended.
    watched: AtomicBool,
    /// The answer once the log is closed.
    answer: watch::Sender<Option<Reply>>,
    /// Woken once a client has that.
    told: Notify,
}

impl LastLog {
    fn named(&self) -> MutexGuard<'_, Option<Instant>> {
        self.named.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The session has just ended, and its log is not closed yet.
    pub(crate) fn has_ended(&self) {
        let named = *self.named();
        let watched = named.is_some_and(|at| at.elapsed() < LOG_WATCHED_WITHIN);
        self.watched.store(watched, Ordering::SeqCst);
    }

    /// Nothing more is written to the log.
    pub(crate) fn is_closed(&self, log: (&Path, (u64, [u8; 32]))) {
        let (path, so_far) = log;
        self.answer.send_replace(Some(its_log(path, so_far, true)));
    }

    /// Waits until the client that watched the log has the last answer, and no longer
    /// than [`LAST_LOG_TIMEOUT`]. At once if none watched it.
    pub(crate) async fn is_told(&self) {
        if self.watched.load(Ordering::SeqCst) {
            let _ = timeout(LAST_LOG_TIMEOUT, self.told.notified()).await;
        }
    }
}

/// The places of [`Shared::others`].
pub(crate) fn others() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(OTHER_REQUESTS))
}

/// The places of [`Shared::turned_away`].
pub(crate) fn turned_away() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(TURNED_AWAY))
}

/// One of the places of [`Shared::others`], shared by a connection and the work
/// it started.
type Place = Arc<OwnedSemaphorePermit>;

/// Why a request is not begun, as an error reply says it.
type Denied = (ErrorKind, String);

impl Shared {
    /// The active session, or what to answer without one.
    fn session(&self) -> Result<Arc<ActiveSession>, Denied> {
        match &*self.phase.borrow() {
            Phase::Active(session) => Ok(session.clone()),
            Phase::Pending => {
                let error = ExecError::NotActive;
                Err((ErrorKind::NotActive, error.to_string()))
            }
            // Nothing has been sent to the host, so no outcome is unknown,
            // whatever ended the session.
            Phase::Ended(ErrorKind::Lost, why) => Err((ErrorKind::NotActive, why.clone())),
            Phase::Ended(kind, why) => Err((*kind, why.clone())),
        }
    }
}

/// Accepts clients until `shutdown` resolves, then gives the name up, says so
/// on `released` and lets the replies still on their way go out.
pub(crate) async fn serve(
    mut listener: Listener,
    shared: Shared,
    released: watch::Sender<bool>,
    shutdown: impl Future<Output = ()>,
) {
    let slots = Arc::new(Semaphore::new(MAX_IPC_CONNECTIONS));
    let mut connections = JoinSet::new();
    let accepting = async {
        loop {
            // The place first: a client beyond the limit waits its turn in the
            // system's queue.
            let Ok(slot) = slots.clone().acquire_owned().await else {
                break;
            };
            let connection = listener.accept().await;
            while connections.try_join_next().is_some() {}
            let shared = shared.clone();
            connections.spawn(handle(connection, shared, Some(slot)));
        }
    };
    tokio::select! {
        () = accepting => {}
        () = shutdown => {}
    }
    drop(listener);
    released.send_replace(true);
    let _ = timeout(DRAIN_TIMEOUT, async {
        while connections.join_next().await.is_some() {}
    })
    .await;
}

/// One client: its request, then the replies. `slot` is its place among the
/// connections, kept to the end unless the client is turned away.
async fn handle<C>(connection: C, mut shared: Shared, slot: Option<OwnedSemaphorePermit>)
where
    C: AsyncRead + AsyncWrite + Send,
{
    let (mut from, mut to) = tokio::io::split(connection);
    let request = match timeout(shared.request_timeout, frame::read(&mut from)).await {
        Ok(Ok(request)) => request,
        Ok(Err(error @ (super::IpcError::Protocol | super::IpcError::TooLong))) => {
            let reply = failed(ErrorKind::BadRequest, &error.to_string());
            return turn_away(&mut from, &mut to, &reply, &shared.turned_away, slot).await;
        }
        _ => return,
    };
    // Kept until the connection is closed, and by a command, a transfer or a
    // question that goes on without its client until that has ended.
    let place = match &request {
        Request::Disconnect => None,
        _ => match shared.others.clone().try_acquire_owned() {
            Ok(place) => Some(Arc::new(place)),
            Err(_) => {
                let reply = failed(ErrorKind::Busy, BUSY);
                return turn_away(&mut from, &mut to, &reply, &shared.turned_away, slot).await;
            }
        },
    };
    let answer = async {
        match request {
            Request::Status => {
                let state = match *shared.phase.borrow() {
                    Phase::Pending => State::Pending,
                    Phase::Active(_) => State::Active,
                    Phase::Ended(..) => State::Ended,
                };
                let reply = Reply::Status {
                    state,
                    code: shared.code.clone(),
                    host_label: String::new(),
                };
                send(&mut to, &reply).await
            }
            Request::Wait => {
                let reply = match shared
                    .phase
                    .wait_for(|phase| !matches!(phase, Phase::Pending))
                    .await
                    .as_deref()
                {
                    Ok(Phase::Active(_)) => Reply::Approved,
                    Ok(Phase::Ended(kind, why)) => failed(*kind, why),
                    _ => return Err(()),
                };
                send(&mut to, &reply).await
            }
            Request::Disconnect => {
                let _ = shared.stop.try_send(());
                // Bound first: the guard of the wait must not live across the send.
                let released = shared.released.wait_for(|&released| released).await.is_ok();
                if released {
                    send(&mut to, &Reply::Done).await
                } else {
                    Err(())
                }
            }
            Request::Exec {
                shell,
                text,
                timeout_secs,
            } => {
                if text.len() > MAX_COMMAND_LEN {
                    let message = super::IpcError::CommandTooLong.to_string();
                    return send(&mut to, &failed(ErrorKind::Refused, &message)).await;
                }
                let session = match shared.session() {
                    Ok(session) => session,
                    Err((kind, why)) => return send(&mut to, &failed(kind, &why)).await,
                };
                let limit = Duration::from_secs(timeout_secs.into());
                let (out, chunks) = mpsc::channel(1);
                // In a task of its own: the command goes on, and is recorded,
                // whatever becomes of this client.
                let held = place.clone();
                let command = tokio::spawn(async move {
                    let _held = held;
                    session.exec(shell, &text, limit, out).await
                });
                let ending = async {
                    match command.await {
                        Ok(Ok(exit)) => Reply::Exit { exit },
                        Ok(Err(error)) => failed(kind(error), &error.to_string()),
                        Err(_) => failed(ErrorKind::Lost, &ExecError::Lost.to_string()),
                    }
                };
                forward(chunks, ending, &mut to, shared.stall_limit).await
            }
            Request::Push {
                local,
                remote,
                force,
            } => {
                let reply = match transferable(&shared, &local, &remote) {
                    Ok(session) => {
                        let work = async move { session.push(&local, &remote, force).await };
                        outlive(place.clone(), async { transferred(work.await) }).await
                    }
                    Err((kind, why)) => failed(kind, &why),
                };
                send(&mut to, &reply).await
            }
            Request::Pull {
                remote,
                local,
                force,
            } => {
                let reply = match transferable(&shared, &local, &remote) {
                    Ok(session) => {
                        let work = async move { session.pull(&remote, &local, force).await };
                        outlive(place.clone(), async { transferred(work.await) }).await
                    }
                    Err((kind, why)) => failed(kind, &why),
                };
                send(&mut to, &reply).await
            }
            Request::Log => {
                let last = &shared.last_log;
                let pending = matches!(*shared.phase.borrow(), Phase::Pending);
                let reply = match shared.session() {
                    Ok(session) => {
                        let (path, so_far) = session.own_log();
                        *last.named() = Some(Instant::now());
                        its_log(path, so_far, false)
                    }
                    Err(_) if pending => Reply::NoLogYet,
                    Err(_) if last.named().is_some() => {
                        // The goodbye can take a while, and the last record comes after
                        // it. The process ends in any case, and this with it.
                        let mut answer = last.answer.subscribe();
                        let closed = answer.wait_for(Option::is_some).await;
                        let closed = closed.ok().and_then(|reply| reply.clone()).ok_or(())?;
                        send(&mut to, &closed).await?;
                        last.told.notify_one();
                        return Ok(());
                    }
                    Err((kind, why)) => failed(kind, &why),
                };
                send(&mut to, &reply).await
            }
            Request::Info => {
                let reply = match shared.session() {
                    Ok(session) => {
                        let work = async move {
                            match session.info().await {
                                Ok(info) => Reply::Info { info },
                                Err(error) => no_info(error),
                            }
                        };
                        outlive(place.clone(), work).await
                    }
                    Err((kind, why)) => failed(kind, &why),
                };
                send(&mut to, &reply).await
            }
        }
    };
    let delivered = tokio::select! {
        biased;
        delivered = answer => delivered.is_ok(),
        () = gone(&mut from) => false,
    };
    if delivered {
        until_gone(&mut from).await;
    }
}

/// Tells a client why nothing is done for it. Its connection place is free at
/// once; the client is waited for on one of the places of `turned_away`.
async fn turn_away(
    from: &mut (impl AsyncRead + Unpin),
    to: &mut (impl AsyncWrite + Unpin),
    reply: &Reply,
    turned_away: &Semaphore,
    slot: Option<OwnedSemaphorePermit>,
) {
    if let Ok(_waited_for) = turned_away.try_acquire() {
        drop(slot);
        if send(to, reply).await.is_ok() {
            // It may still be saying what nobody wants to hear. That is read,
            // since closing over it can throw the reply away.
            let rest = async { while matches!(from.read(&mut [0; 4096]).await, Ok(1..)) {} };
            let _ = timeout(IPC_WRITE_TIMEOUT, rest).await;
        }
    } else {
        // Without waiting even for the client to take it: the reply goes out if
        // there is room for it.
        let _ = timeout(Duration::ZERO, send(to, reply)).await;
    }
}

/// Waits for a client that has its last reply to leave.
async fn until_gone(from: &mut (impl AsyncRead + Unpin)) {
    let _ = timeout(IPC_WRITE_TIMEOUT, gone(from)).await;
}

/// Resolves once the client has left. It has nothing more to say after its
/// request, so anything else counts as leaving.
async fn gone(from: &mut (impl AsyncRead + Unpin)) {
    let _ = from.read(&mut [0]).await;
}

/// Runs something in a task of its own: it goes on, and is recorded, whatever
/// becomes of the client that waits here. Its place is taken until it has ended.
async fn outlive(
    place: Option<Place>,
    work: impl Future<Output = Reply> + Send + 'static,
) -> Reply {
    tokio::spawn(async move {
        let _place = place;
        work.await
    })
    .await
    .unwrap_or_else(|_| failed(ErrorKind::Lost, &ExecError::Lost.to_string()))
}

/// The session for a transfer between these paths, or what to answer instead.
fn transferable(shared: &Shared, local: &Path, remote: &str) -> Result<Arc<ActiveSession>, Denied> {
    // Against the directory of this process a relative path would name another
    // file than its sender means.
    if !local.is_absolute() {
        return Err((ErrorKind::BadRequest, LOCAL_NOT_ABSOLUTE.to_owned()));
    }
    if !is_remote_path(remote) {
        return Err((ErrorKind::BadRequest, BAD_REMOTE.to_owned()));
    }
    shared.session()
}

/// Which log is that of the session. A path that is no text or too long to be told is not
/// told in another form, which could be the path of another file.
fn its_log(path: &Path, (records, last_line): (u64, [u8; 32]), closed: bool) -> Reply {
    let Some(records) = NonZeroU64::new(records) else {
        return Reply::NoLogYet;
    };
    match path.to_str().filter(|path| frame::is_log_path(path)) {
        Some(path) => Reply::Log {
            path: path.to_owned(),
            records,
            last_line: HEXLOWER.encode(&last_line),
            closed,
        },
        None => failed(ErrorKind::Refused, LOG_PATH_NOT_TOLD),
    }
}

fn transferred(result: Result<Transferred, TransferError>) -> Reply {
    let kind = match result {
        Ok(done) => {
            return Reply::Transferred {
                size: done.size,
                sha256: done.sha256,
                replaced: done.replaced,
            };
        }
        Err(TransferError::Local(reason)) => {
            return Reply::Failed {
                local: true,
                reason,
            };
        }
        Err(TransferError::Remote(reason)) => {
            return Reply::Failed {
                local: false,
                reason,
            };
        }
        Err(TransferError::NotActive) => ErrorKind::NotActive,
        Err(TransferError::Refused) => ErrorKind::Refused,
        Err(TransferError::Lost | TransferError::AuditLog | TransferError::Unrecorded) => {
            ErrorKind::Lost
        }
    };
    let message = result.err().map(|error| error.to_string());
    failed(kind, &message.unwrap_or_default())
}

fn failed(kind: ErrorKind, message: &str) -> Reply {
    Reply::Error {
        kind,
        message: message.to_owned(),
    }
}

fn kind(error: ExecError) -> ErrorKind {
    match error {
        ExecError::NotActive => ErrorKind::NotActive,
        // Not `Lost`: the session goes on.
        ExecError::Refused | ExecError::BadAnswer => ErrorKind::Refused,
        // Without its record the outcome is of no use to the caller.
        ExecError::Lost | ExecError::AuditLog => ErrorKind::Lost,
    }
}

/// What to answer when the host said nothing about itself.
fn no_info(error: ExecError) -> Reply {
    // These two are worded for a command.
    let message = match error {
        ExecError::Refused => "the host did not take the question".to_owned(),
        ExecError::Lost => {
            "the session ended or the connection to the host was lost before the answer was here"
                .to_owned()
        }
        ExecError::NotActive | ExecError::AuditLog | ExecError::BadAnswer => error.to_string(),
    };
    failed(kind(error), &message)
}

/// Sends one reply. A client that does not take it in time is given up.
///
/// Nothing is flushed: on Windows a flush waits for the client to have read,
/// for as long as that takes.
async fn send(to: &mut (impl AsyncWrite + Unpin), reply: &Reply) -> Result<(), ()> {
    let message = frame::encode(reply).map_err(|_| ())?;
    match timeout(IPC_WRITE_TIMEOUT, to.write_all(&message)).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

/// Hands a command's output and its ending on to the client. Returns, dropping
/// `chunks`, as soon as the client is given up.
async fn forward(
    chunks: mpsc::Receiver<Chunk>,
    ending: impl Future<Output = Reply>,
    to: &mut (impl AsyncWrite + Unpin),
    stall_limit: Duration,
) -> Result<(), ()> {
    let (backlog, mut waiting) = mpsc::channel(IPC_BACKLOG_MESSAGES);
    let take = async move {
        queue(chunks, &backlog, stall_limit).await?;
        backlog.send(ending.await).await.map_err(|_| ())
    };
    let give = async {
        while let Some(reply) = waiting.recv().await {
            send(to, &reply).await?;
        }
        Ok(())
    };
    // The first failure ends both, and with them the connection.
    tokio::try_join!(take, give).map(drop)
}

/// Takes the output of a command as fast as it comes and keeps what the client
/// has not read, up to a bound. With that full, the client may hold the command
/// back only as long as it takes [`IPC_STALL_BYTES`] in every `stall_limit` of
/// waiting.
async fn queue(
    mut chunks: mpsc::Receiver<Chunk>,
    backlog: &mpsc::Sender<Reply>,
    stall_limit: Duration,
) -> Result<(), ()> {
    let mut waited = Duration::ZERO;
    let mut taken = 0_usize;
    while let Some(chunk) = chunks.recv().await {
        let (stderr, bytes) = match chunk {
            Chunk::Stdout(bytes) => (false, bytes),
            Chunk::Stderr(bytes) => (true, bytes),
        };
        for piece in bytes.chunks(IPC_OUTPUT_CHUNK) {
            let reply = Reply::Out {
                stderr,
                data: BASE64.encode(piece),
            };
            match backlog.try_send(reply) {
                Ok(()) => {}
                Err(TrySendError::Closed(_)) => return Err(()),
                Err(TrySendError::Full(reply)) => {
                    let since = Instant::now();
                    let left = stall_limit.saturating_sub(waited);
                    match timeout(left, backlog.send(reply)).await {
                        Ok(Ok(())) => {}
                        _ => return Err(()),
                    }
                    waited = waited.saturating_add(since.elapsed());
                }
            }
            taken = taken.saturating_add(piece.len());
            if taken >= IPC_STALL_BYTES {
                taken = 0;
                waited = Duration::ZERO;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use reach_proto::limits::{
        IPC_REQUEST_TIMEOUT, IPC_STALL_LIMIT, MAX_COMMAND_LEN, MAX_LOG_PATH_LEN,
    };
    use tokio::time::sleep;

    use super::*;

    #[test]
    fn a_log_whose_path_cannot_be_told_is_not_named() {
        let so_far = (3, [0xab; 32]);
        let told = Reply::Log {
            path: "/logs/a".to_owned(),
            records: NonZeroU64::new(3).unwrap(),
            last_line: "ab".repeat(32),
            closed: false,
        };
        assert_eq!(its_log(Path::new("/logs/a"), so_far, false), told);
        let longest = "a".repeat(MAX_LOG_PATH_LEN);
        assert!(matches!(
            its_log(Path::new(&longest), so_far, false),
            Reply::Log { .. }
        ));
        #[cfg(unix)]
        let no_text = {
            use std::os::unix::ffi::OsStringExt as _;
            std::ffi::OsString::from_vec(b"/logs/\xff".to_vec())
        };
        #[cfg(windows)]
        let no_text = {
            use std::os::windows::ffi::OsStringExt as _;
            std::ffi::OsString::from_wide(&[0x43, 0x3a, 0x5c, 0xd800])
        };
        for path in [no_text, format!("{longest}a").into()] {
            let refused = failed(ErrorKind::Refused, LOG_PATH_NOT_TOLD);
            assert_eq!(its_log(Path::new(&path), so_far, false), refused);
        }
        // Without a record there is nothing that it could be known by.
        let nothing = its_log(Path::new("/logs/a"), (0, [0; 32]), false);
        assert_eq!(nothing, Reply::NoLogYet);
    }

    /// A local client hears that the file is in place, in the words of the
    /// error, with the kind that tells it to look before it tries again.
    #[test]
    fn a_transfer_that_was_not_recorded_is_told_as_it_is() {
        let Reply::Error { kind, message } = transferred(Err(TransferError::Unrecorded)) else {
            panic!("no error");
        };
        assert_eq!(kind, ErrorKind::Lost);
        assert!(
            message.contains("is in place") && message.contains("no record"),
            "{message}"
        );
    }

    fn shared() -> Shared {
        Shared {
            phase: watch::channel(Phase::Pending).1,
            code: "123456".to_owned(),
            stop: mpsc::channel(1).0,
            released: watch::channel(false).1,
            request_timeout: IPC_REQUEST_TIMEOUT,
            stall_limit: IPC_STALL_LIMIT,
            others: others(),
            turned_away: turned_away(),
            last_log: Arc::default(),
        }
    }

    /// As long as a client that watched may need to ask again, and not for the others.
    #[tokio::test(start_paused = true)]
    async fn the_last_answer_about_the_log_is_waited_for_three_seconds_at_most() {
        let last = LastLog::default();
        let since = Instant::now();
        last.is_told().await;
        assert_eq!(since.elapsed(), Duration::ZERO, "nobody watches");
        *last.named() = Some(Instant::now());
        last.has_ended();
        last.is_told().await;
        assert_eq!(since.elapsed().as_secs(), 3);
        // Also if it was told before anybody waits for that.
        last.told.notify_one();
        last.is_told().await;
        assert_eq!(since.elapsed().as_secs(), 3);
    }

    /// One that the app left a while ago ends as fast as one it never had in view.
    #[tokio::test(start_paused = true)]
    async fn only_who_asked_for_the_log_in_the_last_five_seconds_is_waited_for() {
        for (before_ms, stays) in [(4_900, 3), (5_000, 0)] {
            let last = LastLog::default();
            *last.named() = Some(Instant::now());
            tokio::time::sleep(Duration::from_millis(before_ms)).await;
            last.has_ended();
            // The goodbye can take longer than that, and makes nobody leave.
            tokio::time::sleep(Duration::from_secs(8)).await;
            let since = Instant::now();
            last.is_told().await;
            assert_eq!(since.elapsed().as_secs(), stays, "{before_ms}");
        }
    }

    /// The goodbye can take long, and whoever watched before it asks once more. That the
    /// process does not stay for them is no reason to keep the last records from them.
    #[tokio::test(start_paused = true)]
    async fn who_asked_for_the_log_long_ago_has_its_last_answer_and_who_never_did_has_none() {
        for has_asked in [true, false] {
            let mut shared = shared();
            let last = shared.last_log.clone();
            if has_asked {
                *last.named() = Some(Instant::now());
                sleep(2 * LOG_WATCHED_WITHIN).await;
            }
            shared.phase = watch::channel(Phase::disconnected()).1;
            last.has_ended();
            let (mut client, server) = tokio::io::duplex(1024);
            let task = tokio::spawn(handle(server, shared, None));
            let request = frame::encode(&Request::Log).unwrap();
            client.write_all(&request).await.unwrap();
            sleep(Duration::from_secs(1)).await;
            last.is_closed((Path::new("/logs/a"), (3, [0xab; 32])));
            let reply: Reply = frame::read(&mut client).await.unwrap();
            let is_last = matches!(reply, Reply::Log { closed: true, .. });
            assert_eq!(is_last, has_asked, "{reply:?}");
            drop(client);
            task.await.unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_sends_nothing_is_dropped() {
        let (mut client, server) = tokio::io::duplex(64);
        let since = Instant::now();
        let task = tokio::spawn(handle(server, shared(), None));
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
        assert_eq!(since.elapsed().as_secs(), IPC_REQUEST_TIMEOUT.as_secs());
        task.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_over_the_limit_is_refused_before_it_is_read() {
        let (mut client, server) = tokio::io::duplex(1024);
        let task = tokio::spawn(handle(server, shared(), None));
        client.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
        let reply: Reply = frame::read(&mut client).await.unwrap();
        assert!(matches!(
            reply,
            Reply::Error {
                kind: ErrorKind::BadRequest,
                ..
            }
        ));
        task.await.unwrap();
    }

    /// Also from a client that does not check for itself.
    #[tokio::test(start_paused = true)]
    async fn a_command_over_the_limit_is_answered_with_the_limit() {
        for length in [MAX_COMMAND_LEN, MAX_COMMAND_LEN + 1] {
            let (mut client, server) = tokio::io::duplex(1024);
            let task = tokio::spawn(handle(server, shared(), None));
            let request = Request::Exec {
                shell: None,
                text: "a".repeat(length),
                timeout_secs: 1,
            };
            client
                .write_all(&frame::encode(&request).unwrap())
                .await
                .unwrap();
            let reply: Reply = frame::read(&mut client).await.unwrap();
            let Reply::Error { kind, message } = reply else {
                panic!("expected an error, got {reply:?}");
            };
            // The longest one gets as far as the session, which is none yet.
            let over = length > MAX_COMMAND_LEN;
            assert_eq!(kind == ErrorKind::Refused, over, "{message}");
            let named = message.contains(&MAX_COMMAND_LEN.to_string());
            assert_eq!(named, over, "{message}");
            drop(client);
            task.await.unwrap();
        }
    }

    /// [`ExecError`] words its errors for a command, and `info` runs none.
    #[test]
    fn what_is_said_of_a_question_about_the_host_speaks_of_no_command() {
        for (error, kind, says) in [
            (
                ExecError::Refused,
                ErrorKind::Refused,
                "the host did not take the question",
            ),
            (
                ExecError::Lost,
                ErrorKind::Lost,
                "the session ended or the connection to the host was lost before the answer was \
                 here",
            ),
            (
                ExecError::AuditLog,
                ErrorKind::Lost,
                "the audit log cannot be written",
            ),
            (
                ExecError::BadAnswer,
                ErrorKind::Refused,
                "the host's answer could not be understood",
            ),
            (
                ExecError::NotActive,
                ErrorKind::NotActive,
                "no session is active",
            ),
        ] {
            assert_eq!(no_info(error), failed(kind, says));
        }
    }

    /// What was asked for after the end never went to the host, so nobody is
    /// to be sent there to look what became of it.
    #[tokio::test]
    async fn what_is_asked_of_a_lost_session_is_not_of_unknown_outcome() {
        let there = std::env::temp_dir().join("there");
        for (ended, why) in [
            (Phase::lost(), "the connection to the host was lost"),
            (Phase::not_recorded(), "the audit log could not be written"),
        ] {
            for request in [
                Request::Exec {
                    shell: None,
                    text: "true".to_owned(),
                    timeout_secs: 1,
                },
                Request::Push {
                    local: there.clone(),
                    remote: "there".to_owned(),
                    force: false,
                },
                Request::Pull {
                    remote: "there".to_owned(),
                    local: there.clone(),
                    force: false,
                },
                Request::Info,
            ] {
                let (mut client, server) = tokio::io::duplex(1024);
                let shared = Shared {
                    phase: watch::channel(ended.clone()).1,
                    ..shared()
                };
                let task = tokio::spawn(handle(server, shared, None));
                client
                    .write_all(&frame::encode(&request).unwrap())
                    .await
                    .unwrap();
                let reply: Reply = frame::read(&mut client).await.unwrap();
                assert_eq!(reply, failed(ErrorKind::NotActive, why), "{request:?}");
                drop(client);
                task.await.unwrap();
            }
        }
    }

    /// The reply is not thrown away under a client that has yet to read it.
    #[tokio::test(start_paused = true)]
    async fn a_connection_stays_until_its_client_leaves_or_takes_too_long() {
        let (mut client, server) = tokio::io::duplex(1024);
        let since = Instant::now();
        let task = tokio::spawn(handle(server, shared(), None));
        client
            .write_all(&frame::encode(&Request::Status).unwrap())
            .await
            .unwrap();
        task.await.unwrap();
        assert_eq!(since.elapsed().as_secs(), IPC_WRITE_TIMEOUT.as_secs());
        let reply: Reply = frame::read(&mut client).await.unwrap();
        assert!(matches!(reply, Reply::Status { .. }));
    }

    /// Feeds `count` chunks of the largest size into the queue.
    fn feed(count: usize) -> mpsc::Receiver<Chunk> {
        let (out, chunks) = mpsc::channel(1);
        tokio::spawn(async move {
            let chunk = Bytes::from(vec![0; IPC_OUTPUT_CHUNK]);
            for _ in 0..count {
                if out.send(Chunk::Stdout(chunk.clone())).await.is_err() {
                    break;
                }
            }
        });
        chunks
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_takes_nothing_holds_a_command_back_only_so_long() {
        let (backlog, _waiting) = mpsc::channel(4);
        let since = Instant::now();
        assert_eq!(queue(feed(10), &backlog, IPC_STALL_LIMIT).await, Err(()));
        assert_eq!(since.elapsed().as_secs(), IPC_STALL_LIMIT.as_secs());
    }

    /// One message every `pause` from a queue that is always full.
    async fn read_slowly(pause: Duration) -> Result<(), ()> {
        let (backlog, mut waiting) = mpsc::channel(4);
        tokio::spawn(async move {
            loop {
                sleep(pause).await;
                if waiting.recv().await.is_none() {
                    break;
                }
            }
        });
        queue(feed(64), &backlog, IPC_STALL_LIMIT).await
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_client_that_keeps_up_is_not_given_up() {
        // Eight messages are IPC_STALL_BYTES: 8 s of the 10.
        assert_eq!(read_slowly(Duration::from_secs(1)).await, Ok(()));
    }

    /// A little at a time would hold the connection to the host up for ever.
    #[tokio::test(start_paused = true)]
    async fn a_client_that_only_trickles_is_given_up() {
        assert_eq!(read_slowly(Duration::from_secs(9)).await, Err(()));
    }
}
