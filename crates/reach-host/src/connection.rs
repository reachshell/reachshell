//! One connection from the first byte to its end: authentication, approval,
//! session.

use std::io;
use std::path::PathBuf;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use reach_audit::{Record, Side};
use reach_proto::code::VerificationCode;
use reach_proto::ids::{DeviceKeyFingerprint, HostKeyFingerprint, SessionId};
use reach_proto::limits::{
    APPROVAL_TIMEOUT, AUTH_TIMEOUT, EVENT_SEND_TIMEOUT, MAX_CONCURRENT_COMMANDS,
    SESSION_END_TIMEOUT, SHUTDOWN_TIMEOUT,
};
use russh::Disconnect;
use russh::server::{Config, Handle};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until, timeout, timeout_at};

use crate::approval::{Decision, Gate};
use crate::audit::{AuditFailed, AuditLog, Clock};
use crate::channels::{Channels, Request};
use crate::events::{Backlog, EndReason, HostEvent};
use crate::exec::{Commands, Fault};
use crate::invite_state::{InviteState, SpendReason};
use crate::panics::Failed;
use crate::planted::Planted;
use crate::policy::AdmissionPolicy;
use crate::progress::{Progress, STREAM_PROGRESS_BYTES};
use crate::runner::{RunError, Runner};
use crate::ssh::{Admitted, HostHandler};

/// Why the host could not start, or why a connection ended before anyone had
/// authenticated.
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    /// The peer did not authenticate within [`AUTH_TIMEOUT`].
    #[error("the helper did not sign in in time")]
    AuthTimedOut,
    /// The SSH connection failed or was dropped.
    #[error("the connection to the helper failed")]
    Connection(#[from] russh::Error),
    /// The operating system gave no randomness for the invite and the host key.
    #[error("the operating system provides no randomness")]
    Randomness,
    /// The directory of the audit logs could not be created, no file can be
    /// written in it, or (Unix) it is not one that only this user can write in.
    #[error("the folder for the audit log cannot be used: {0}")]
    AuditDir(#[source] io::Error),
    /// Commands could not be prepared.
    #[error("commands cannot be run on this computer: {0}")]
    Runner(#[source] RunError),
}

/// Runs the host's side of one connection over `stream` until it ends.
///
/// This is the connection without a command runner and an audit log: every
/// request on a session channel fails. [`Host`](crate::Host) is what runs
/// commands.
///
/// Call it once the relay has paired the two sides: the peer has
/// [`AUTH_TIMEOUT`] from this call to authenticate.
///
/// # The front end's part
///
/// A helper that authenticates makes the session *pending*, and
/// [`HostEvent::ApprovalRequested`] is sent. Answer it with exactly one
/// [`Decision`] on `decisions`; no answer within [`APPROVAL_TIMEOUT`] is a
/// denial. Anything sent before the request or after the answer is ignored.
/// Only [`Decision::Code`] of the helper's code makes the session *active*:
/// [`HostEvent::SessionActive`] is sent and then, not before, session channels
/// are accepted.
///
/// Keep the sender and keep taking events for as long as the session is shown.
/// Dropping the sender disconnects (while pending it is a denial). If `events`
/// is closed, or does not take an event within [`EVENT_SEND_TIMEOUT`] while the
/// session is starting, the connection is closed as
/// [`EndReason::HostClosed`].
///
/// Once a connection is pending, the invite is spent when it ends, and
/// [`HostEvent::SessionEnded`] is the last event, sent exactly once. Dropping
/// the returned future also ends the connection and spends the invite, but
/// sends nothing.
///
/// # Errors
///
/// Only before authentication: [`HostError::AuthTimedOut`], or
/// [`HostError::Connection`] for any failure of the connection, including the
/// peer leaving without a goodbye. No event has been sent then. A peer that
/// says goodbye before authenticating gives
/// [`EndReason::HelperDisconnected`].
pub async fn serve<S>(
    stream: S,
    config: Arc<Config>,
    policy: Arc<dyn AdmissionPolicy>,
    invite: Arc<Mutex<InviteState>>,
    events: mpsc::Sender<HostEvent>,
    decisions: mpsc::Receiver<Decision>,
    elevated: bool,
) -> Result<EndReason, HostError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut decisions = decisions;
    // Nothing stops this connection from outside but its front end.
    let (_never, stop) = watch::channel(None);
    let link = Link {
        config,
        policy,
        invite,
        events: events.clone(),
        elevated,
        stop,
        admitted: None,
        session: None,
    };
    let (over, goodbye) = match run_connection(stream, link, &mut decisions).await? {
        Ended::Unadmitted(end) => return Ok(end),
        Ended::Admitted(over, goodbye) => (over, goodbye),
    };
    let front_end = FrontEnd {
        events,
        decisions: &mut decisions,
    };
    let announce = async {
        if over.announce_spent {
            let spent = HostEvent::InviteSpent { reason: over.spent };
            // The session is over already; an untaken event changes nothing.
            let _ = front_end.send(spent).await;
        }
        let _ = front_end
            .send(HostEvent::SessionEnded { reason: over.end })
            .await;
    };
    tokio::join!(goodbye, announce);
    Ok(over.end)
}

/// What an approved session needs to run commands.
pub(crate) struct Setup {
    pub(crate) runner: Arc<Runner>,
    pub(crate) audit_dir: PathBuf,
    pub(crate) session_id: SessionId,
    pub(crate) host_key: HostKeyFingerprint,
    pub(crate) relay: String,
    pub(crate) clock: Clock,
    /// The room of the front end's backlog.
    pub(crate) backlog: Backlog,
    /// The command tasks that exist.
    pub(crate) live_tasks: Arc<AtomicUsize>,
    pub(crate) planted: Planted,
    pub(crate) failed: Failed,
    /// Records the log takes before it fails, for the tests of a failing disk.
    #[cfg(test)]
    pub(crate) audit_records: Option<usize>,
}

impl Setup {
    /// Creates the log and writes that the session is opened.
    async fn open_log(
        &self,
        device: DeviceKeyFingerprint,
        label: &str,
        code: VerificationCode,
        elevated: bool,
    ) -> io::Result<Arc<AuditLog>> {
        let log = AuditLog::create(&self.audit_dir, &self.session_id, self.clock.clone()).await?;
        #[cfg(test)]
        if let Some(records) = self.audit_records {
            log.fail_after(records);
        }
        log.append(Record::SessionOpened {
            side: Side::Host,
            session_id: self.session_id.to_string(),
            host_key: self.host_key.to_string(),
            device_key: device.to_string(),
            helper_label: label.to_owned(),
            verification_code: code.to_string(),
            relay: self.relay.clone(),
            elevated: Some(elevated),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        })
        .await
        .map_err(|AuditFailed| io::Error::other("its first record was not written"))?;
        Ok(log)
    }
}

/// Why the host side disconnects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    /// The disconnect control, or the program ends.
    Disconnected,
    /// The front end could not show what happens.
    Unseen,
}

/// One connection's surroundings.
pub(crate) struct Link {
    pub(crate) config: Arc<Config>,
    pub(crate) policy: Arc<dyn AdmissionPolicy>,
    pub(crate) invite: Arc<Mutex<InviteState>>,
    pub(crate) events: mpsc::Sender<HostEvent>,
    pub(crate) elevated: bool,
    /// The host side disconnects: it says why, or the sender is gone.
    pub(crate) stop: watch::Receiver<Option<Stop>>,
    /// Told when the connection has authenticated.
    pub(crate) admitted: Option<oneshot::Sender<()>>,
    /// `None` for a connection that runs no commands.
    pub(crate) session: Option<Arc<Setup>>,
}

/// How a connection ended.
pub(crate) enum Ended {
    /// Nobody authenticated on it.
    Unadmitted(EndReason),
    /// Its session, pending or active, is over: everything it started is
    /// killed, its log is closed, the connection too. Only the events about
    /// the end are left to send.
    Admitted(Outcome, Goodbye),
}

/// What is left of an admitted connection: to say goodbye to the helper. The
/// helper can hold it back (for at most [`SHUTDOWN_TIMEOUT`]), so it is not to
/// be awaited ahead of the events about the end, only beside them.
pub(crate) type Goodbye = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Resolves once the host side wants the connection to end.
pub(crate) async fn stopped(stop: &mut watch::Receiver<Option<Stop>>) {
    // An error means that nobody is left who could keep it going.
    let _ = stop.wait_for(Option::is_some).await;
}

/// What the commands of a connection leave behind for its end.
struct Running {
    requests: mpsc::Receiver<Request>,
    channels: Channels,
    /// Dropping it kills every command.
    tasks: JoinSet<()>,
    ending: watch::Sender<bool>,
    faults: mpsc::Receiver<Fault>,
    fault: mpsc::Sender<Fault>,
    /// Set from the moment the session is active.
    commands: Option<Commands>,
    log: Option<Arc<AuditLog>>,
}

/// Runs one connection. The caller sends the events about the end.
pub(crate) async fn run_connection<S>(
    stream: S,
    mut link: Link,
    decisions: &mut mpsc::Receiver<Decision>,
) -> Result<Ended, HostError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let deadline = Instant::now() + AUTH_TIMEOUT;
    let gate = Arc::new(Gate::default());
    let channels = Channels::default();
    let (send_requests, requests) = mpsc::channel(MAX_CONCURRENT_COMMANDS);
    let (admitted_signal, mut admitted) = oneshot::channel();
    let handler = HostHandler::new(
        link.policy,
        link.invite.clone(),
        gate.clone(),
        link.events.clone(),
        admitted_signal,
        channels.clone(),
        link.session.is_some().then_some(send_requests),
    );
    let closing = Arc::new(Closing::default());
    let stream = Watched {
        inner: stream,
        closing: closing.clone(),
        progress: channels.progress.clone(),
        written: 0,
    };
    // Not `run_stream`: that spawns a task which outlives a caller that gives
    // up. Dropping this future drops the stream.
    let started = tokio::select! {
        biased;
        () = stopped(&mut link.stop) => return Ok(Ended::Unadmitted(EndReason::HostDisconnected)),
        started = timeout_at(
            deadline,
            russh::server::start_stream(link.config, stream, handler),
        ) => started,
    };
    let (handle, session) = started.map_err(|_| HostError::AuthTimedOut)??;
    let mut session = Box::pin(session);

    let mut finished = None;
    let mut admission = None;
    let mut timed_out = false;
    tokio::select! {
        () = stopped(&mut link.stop) => {}
        ended = &mut session => finished = Some(ended),
        waited = timeout_at(deadline, &mut admitted) => match waited {
            Ok(signal) => admission = signal.ok(),
            Err(_) => timed_out = true,
        },
    }
    // A helper can be admitted in the same moment in which the connection ends
    // or the deadline passes. It still counts: its invite is claimed.
    let Some(admission) = admission.or_else(|| admitted.try_recv().ok()) else {
        if link.stop.borrow().is_some() || link.stop.has_changed().is_err() {
            return Ok(Ended::Unadmitted(EndReason::HostDisconnected));
        }
        return match finished {
            Some(ended) => {
                ended?;
                Ok(Ended::Unadmitted(EndReason::HelperDisconnected))
            }
            // The session is not to be polled again: it could take the secret,
            // and spend the invite, with nobody left to ask the host person.
            None if timed_out => Err(HostError::AuthTimedOut),
            // The handler is gone, so the connection is ending.
            None => {
                timeout_at(deadline, session)
                    .await
                    .map_err(|_| HostError::AuthTimedOut)??;
                Ok(Ended::Unadmitted(EndReason::HelperDisconnected))
            }
        };
    };
    if let Some(told) = link.admitted.take() {
        // Nobody listening is fine.
        let _ = told.send(());
    }

    let mut connection = Connection {
        session,
        handle,
        ended: finished.map(|ended| end_of(&ended, &closing)),
        closing,
    };
    let (ending, _) = watch::channel(false);
    let (fault, faults) = mpsc::channel(1);
    let mut running = Running {
        requests,
        channels,
        tasks: JoinSet::new(),
        ending,
        faults,
        fault,
        commands: None,
        log: None,
    };
    let mut front_end = FrontEnd {
        events: link.events,
        decisions,
    };
    let session = Session {
        gate: &gate,
        elevated: link.elevated,
        stop: &mut link.stop,
        setup: link.session.as_deref(),
    };
    let mut outcome = front_end
        .run(&mut connection, admission, session, &mut running)
        .await;

    // A panic hook ends the session by the same way as the person, and what the panic
    // took along can look like a front end that stopped.
    if matches!(
        outcome.end,
        EndReason::HostDisconnected | EndReason::HostClosed
    ) && link
        .session
        .as_ref()
        .is_some_and(|setup| setup.failed.is_set())
    {
        outcome.end = EndReason::HostFailed;
    }

    // Shut the gate and record why before the connection is driven any further:
    // the handler spends the invite too when it goes, and the first reason stays.
    gate.close();
    link.invite
        .lock()
        // Spending only narrows what is allowed, so poison does not matter.
        .unwrap_or_else(PoisonError::into_inner)
        .spend(outcome.spent);

    // The one way a session ends: kill, finish the records, close the log.
    running.ending.send_replace(true);
    if let Some(setup) = &link.session {
        setup.runner.kill_all();
    }
    let all_recorded = async {
        let mut joined = pin!(async { while running.tasks.join_next().await.is_some() {} });
        // The connection is driven meanwhile, so that the notice of a fault can
        // leave.
        tokio::select! {
            () = &mut joined => {}
            _ = connection.gone() => joined.await,
        }
    };
    if timeout(SESSION_END_TIMEOUT, all_recorded).await.is_err() {
        tracing::warn!("commands did not finish in time and are abandoned");
        running.tasks.shutdown().await;
    }
    let stop = *link.stop.borrow();
    let mut reason = reason_text(outcome.end, stop).to_owned();
    if outcome.end == EndReason::HostFailed
        && let Some(under) = link.session.as_ref().and_then(|setup| setup.failed.under())
    {
        reason = format!("{reason} under {under}");
    }
    if let Some(log) = running.log.take()
        && log.close(&reason).await.is_err()
    {
        // The host person is not to believe in a record that is not there,
        // whatever else ended the session.
        outcome.end = EndReason::AuditFailed;
    }

    tracing::info!(end = ?outcome.end, "session ended");
    Ok(Ended::Admitted(outcome, Box::pin(connection.close())))
}

/// The reason as the audit log has it.
fn reason_text(end: EndReason, stop: Option<Stop>) -> &'static str {
    match end {
        EndReason::HostDisconnected if stop == Some(Stop::Unseen) => {
            "the front end could not show the session"
        }
        EndReason::HostDisconnected => "host disconnected",
        EndReason::HelperDisconnected => "helper disconnected",
        EndReason::ConnectionLost => "connection lost",
        EndReason::HostClosed => "the front end stopped",
        EndReason::AuditFailed => "the audit log could not be written",
        EndReason::TooManyRefusals => "the helper had too many commands refused",
        EndReason::HelperStalled => "the helper stopped taking the output",
        EndReason::HostFailed => "the host failed",
    }
}

/// How an admitted connection ends and what that does to the invite.
pub(crate) struct Outcome {
    pub(crate) end: EndReason,
    pub(crate) spent: SpendReason,
    /// Whether the approval gate spent the invite.
    announce_spent: bool,
}

impl Outcome {
    fn over(end: EndReason) -> Self {
        Self {
            end,
            spent: SpendReason::SessionEnded,
            announce_spent: false,
        }
    }

    fn refused(reason: SpendReason) -> Self {
        Self {
            end: EndReason::HostDisconnected,
            spent: reason,
            announce_spent: true,
        }
    }

    fn host_closed() -> Self {
        Self {
            end: EndReason::HostClosed,
            spent: SpendReason::HostClosed,
            announce_spent: false,
        }
    }
}

/// What the session of an admitted connection is run with.
struct Session<'a> {
    gate: &'a Gate,
    elevated: bool,
    stop: &'a mut watch::Receiver<Option<Stop>>,
    setup: Option<&'a Setup>,
}

struct FrontEnd<'a> {
    events: mpsc::Sender<HostEvent>,
    decisions: &'a mut mpsc::Receiver<Decision>,
}

impl FrontEnd<'_> {
    async fn send(&self, event: HostEvent) -> Result<(), ()> {
        self.events
            .send_timeout(event, EVENT_SEND_TIMEOUT)
            .await
            .map_err(|_| ())
    }

    /// Asks for approval and stays for the session. Returns when the connection
    /// has to end.
    async fn run<F>(
        &mut self,
        connection: &mut Connection<F>,
        admission: Admitted,
        session: Session<'_>,
        running: &mut Running,
    ) -> Outcome
    where
        F: Future<Output = Result<(), russh::Error>>,
    {
        let Session {
            gate,
            elevated,
            stop,
            setup,
        } = session;
        let Admitted {
            pending,
            device,
            label,
            code,
        } = admission;
        let deadline = Instant::now() + APPROVAL_TIMEOUT;
        // Room for the request first: waiting for it must come before the drain,
        // or what is sent meanwhile would answer a request nobody has seen.
        let Ok(Ok(slot)) = timeout(EVENT_SEND_TIMEOUT, self.events.reserve()).await else {
            return Outcome::host_closed();
        };
        // What was sent before there was a request answers nothing. Counted
        // first, so that a sender that keeps sending cannot hold this up.
        for _ in 0..self.decisions.len() {
            let _ = self.decisions.try_recv();
        }
        slot.send(HostEvent::ApprovalRequested {
            label: label.clone(),
            device,
            elevated,
        });

        // In this order, so that the deadline wins over a late answer and the
        // peer's traffic cannot keep the front end from being heard.
        let approval = tokio::select! {
            biased;
            () = sleep_until(deadline) => return Outcome::refused(SpendReason::Denied),
            () = self.events.closed() => return Outcome::host_closed(),
            // Disconnecting instead of answering is a refusal.
            () = stopped(stop) => return Outcome::refused(SpendReason::Denied),
            decision = self.decisions.recv() => {
                // No sender left: nobody can approve.
                match pending.decide(decision.unwrap_or(Decision::Deny), code) {
                    Ok(approval) => approval,
                    Err(reason) => return Outcome::refused(reason),
                }
            }
            end = connection.gone() => return Outcome::over(end),
        };
        // The log first: a session that cannot be recorded does not become
        // active.
        if let Some(setup) = setup {
            match setup.open_log(device, &label, code, elevated).await {
                Ok(log) => {
                    running.log = Some(log.clone());
                    running.commands = Some(Commands {
                        runner: setup.runner.clone(),
                        log,
                        events: self.events.clone(),
                        backlog: setup.backlog.clone(),
                        live: setup.live_tasks.clone(),
                        planted: setup.planted.clone(),
                        failed: setup.failed.clone(),
                        elevated,
                        handle: connection.handle.clone(),
                        channels: running.channels.clone(),
                        ending: running.ending.subscribe(),
                        fault: running.fault.clone(),
                    });
                }
                Err(error) => {
                    tracing::error!(%error, "the audit log cannot be written, no session");
                    let reason = error.to_string();
                    // An untaken event changes nothing: the session is over.
                    let _ = self.send(HostEvent::AuditLogUnavailable { reason }).await;
                    return Outcome::over(EndReason::AuditFailed);
                }
            }
        }
        // The front end hears of it before a channel is accepted.
        let audit_log = running.log.as_ref().map(|log| log.path().to_owned());
        let active = HostEvent::SessionActive { audit_log };
        if self.send(active).await.is_err() {
            return Outcome::host_closed();
        }
        tracing::info!(device = %device, "session approved");
        if let Some((open, approval)) = gate.activate(approval) {
            open.accept(&approval).await;
        }

        loop {
            tokio::select! {
                biased;
                () = self.events.closed() => return Outcome::host_closed(),
                () = stopped(stop) => return Outcome::over(EndReason::HostDisconnected),
                Some(fault) = running.faults.recv() => return match fault {
                    Fault::Audit => Outcome::over(EndReason::AuditFailed),
                    Fault::FrontEnd => Outcome::host_closed(),
                    Fault::HelperStalled => Outcome::over(EndReason::HelperStalled),
                    Fault::Panicked => Outcome::over(EndReason::HostFailed),
                },
                () = running.channels.refused_too_often() => {
                    return Outcome::over(EndReason::TooManyRefusals);
                }
                decision = self.decisions.recv() => {
                    // Nothing is left to decide. The sender going away is the
                    // disconnect control.
                    if decision.is_none() {
                        return Outcome::over(EndReason::HostDisconnected);
                    }
                }
                // Reaped as they finish, and never more of them than there are
                // places for commands.
                // A panic is caught in the task, which then says so as a fault. One
                // that is lost all the same leaves something without its end.
                Some(ended) = running.tasks.join_next() => if ended.is_err() {
                    return Outcome::over(EndReason::HostFailed);
                },
                Some(request) = running.requests.recv(),
                    if running.tasks.len() < MAX_CONCURRENT_COMMANDS =>
                {
                    if let Some(commands) = &running.commands {
                        running.tasks.spawn(commands.clone().task(request));
                    }
                }
                end = connection.gone() => return Outcome::over(end),
            }
        }
    }
}

/// The running SSH session.
struct Connection<F> {
    session: Pin<Box<F>>,
    handle: Handle,
    /// What the stream showed of the end.
    closing: Arc<Closing>,
    /// Set once `session` has completed; it must not be polled again.
    ended: Option<EndReason>,
}

impl<F> Connection<F>
where
    F: Future<Output = Result<(), russh::Error>>,
{
    /// Drives the connection until it is over or on its way out. Can be
    /// cancelled and called again.
    async fn gone(&mut self) -> EndReason {
        if let Some(end) = self.ended {
            return end;
        }
        tokio::select! {
            biased;
            ended = &mut self.session => {
                let end = end_of(&ended, &self.closing);
                self.ended = Some(end);
                end
            }
            // The host did not ask for this: the helper said goodbye, or the
            // stream ended without one.
            () = self.closing.begun.notified() => self.closing.unasked(),
        }
    }

    /// Says goodbye. A peer that does not take it within [`SHUTDOWN_TIMEOUT`]
    /// loses the stream, which is dropped with `self`.
    async fn close(mut self) {
        if self.ended.is_some() {
            return;
        }
        let goodbye = async {
            // Both at once: the message is taken by the session being driven.
            let _ = tokio::join!(
                self.handle
                    .disconnect(Disconnect::ByApplication, String::new(), String::new()),
                &mut self.session,
            );
        };
        if timeout(SHUTDOWN_TIMEOUT, goodbye).await.is_err() {
            tracing::debug!("the peer did not take the goodbye in time");
        }
    }
}

/// Why a connection ended that the host did not end. russh ends the same way
/// for a goodbye and for a stream that just stops, so `closing` says which it
/// was.
fn end_of(ended: &Result<(), russh::Error>, closing: &Closing) -> EndReason {
    match ended {
        Ok(()) | Err(russh::Error::HUP | russh::Error::Disconnect) => closing.unasked(),
        Err(russh::Error::IO(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
            closing.unasked()
        }
        Err(_) => EndReason::ConnectionLost,
    }
}

/// What the stream of a connection showed of its end.
#[derive(Default)]
struct Closing {
    /// Signalled when russh begins to close the stream. It can stay in that state
    /// until its inactivity timeout, so the host has to know.
    begun: Notify,
    /// Whether it has begun to.
    has_begun: AtomicBool,
    /// Whether the stream ended or failed before that. russh closes a stream it
    /// was told goodbye on before it reads further, so one that ends first ended
    /// without a goodbye: the relay or the network went, or the helper's
    /// program did without a word. A goodbye is inside what only the helper can
    /// write, so whoever carries the stream cannot make one up.
    cut: AtomicBool,
}

impl Closing {
    /// Why a connection is over that the host did not end.
    fn unasked(&self) -> EndReason {
        if self.cut.load(Ordering::Relaxed) {
            EndReason::ConnectionLost
        } else {
            EndReason::HelperDisconnected
        }
    }
}

/// The stream, telling how it comes to its end and how much it takes.
struct Watched<S> {
    inner: S,
    closing: Arc<Closing>,
    /// Told of the bytes the stream takes.
    progress: Progress,
    /// Bytes taken since it was last told, of the writes that count.
    written: usize,
}

impl<S: AsyncRead + Unpin> AsyncRead for Watched<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.progress.reading();
        let before = buf.filled().len();
        let read = Pin::new(&mut self.inner).poll_read(cx, buf);
        let ended = match &read {
            Poll::Ready(Ok(())) => buf.filled().len() == before && buf.remaining() > 0,
            Poll::Ready(Err(_)) => true,
            Poll::Pending => false,
        };
        if ended && !self.closing.has_begun.load(Ordering::Relaxed) {
            self.closing.cut.store(true, Ordering::Relaxed);
        }
        read
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Watched<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let taken = Pin::new(&mut self.inner).poll_write(cx, buf);
        // By what was to be written and not by what was taken: a slow link takes
        // little of much at a time, and that is progress.
        if let Poll::Ready(Ok(bytes)) = taken
            && self.progress.counts(buf.len())
        {
            self.written = self.written.saturating_add(bytes);
            if self.written >= STREAM_PROGRESS_BYTES {
                self.written = 0;
                self.progress.made();
            }
        }
        taken
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.closing.has_begun.store(true, Ordering::Relaxed);
        self.closing.begun.notify_one();
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use reach_proto::limits::{HELPER_SEND_TIMEOUT, KEEPALIVE_INTERVAL};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time::sleep;

    use super::*;
    use crate::progress::OWN_MESSAGE_BYTES;

    fn watched<S>(inner: S) -> (Watched<S>, Arc<Closing>) {
        let closing = Arc::new(Closing::default());
        let stream = Watched {
            inner,
            closing: closing.clone(),
            progress: Progress::default(),
            written: 0,
        };
        (stream, closing)
    }

    /// A stream that ends, or fails, while nobody was closing it was cut. One
    /// that ends once this side has begun to close it ends as it should.
    #[tokio::test]
    async fn a_stream_that_ends_before_it_is_closed_was_cut() {
        let mut byte = [0];
        // It ends.
        let (near, far) = tokio::io::duplex(8);
        let (mut stream, closing) = watched(near);
        drop(far);
        assert_eq!(stream.read(&mut byte).await.unwrap(), 0);
        assert_eq!(closing.unasked(), EndReason::ConnectionLost);

        // It fails.
        let broken = a_stream_that_fails();
        let (mut stream, closing) = watched(broken);
        assert!(stream.read(&mut byte).await.is_err());
        assert_eq!(closing.unasked(), EndReason::ConnectionLost);

        // It is closed from here, and then ends.
        let (near, far) = tokio::io::duplex(8);
        let (mut stream, closing) = watched(near);
        stream.shutdown().await.unwrap();
        drop(far);
        assert_eq!(stream.read(&mut byte).await.unwrap(), 0);
        assert_eq!(closing.unasked(), EndReason::HelperDisconnected);

        // Bytes, and a reader that asks for none, are no end.
        let (near, mut far) = tokio::io::duplex(8);
        let (mut stream, closing) = watched(near);
        far.write_all(&[1]).await.unwrap();
        assert_eq!(stream.read(&mut []).await.unwrap(), 0);
        assert_eq!(stream.read(&mut byte).await.unwrap(), 1);
        assert_eq!(closing.unasked(), EndReason::HelperDisconnected);
    }

    /// A stream whose every read fails.
    fn a_stream_that_fails() -> impl AsyncRead + AsyncWrite + Unpin {
        struct Broken;
        impl AsyncRead for Broken {
            fn poll_read(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                _buf: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()))
            }
        }
        impl AsyncWrite for Broken {
            fn poll_write(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                Poll::Ready(Ok(buf.len()))
            }
            fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }
            fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }
        Broken
    }

    /// What the stream takes counts as progress, a keepalive's worth does not.
    #[tokio::test]
    async fn bytes_taken_by_the_stream_are_progress() {
        let (mut stream, _) = watched(tokio::io::sink());
        let progress = stream.progress.clone();
        stream.write_all(&[0; 100]).await.unwrap();
        let waited = progress.awaiting(std::future::pending::<()>());
        tokio::pin!(waited);
        tokio::time::pause();
        let half = HELPER_SEND_TIMEOUT / 2;
        assert!(timeout(half, &mut waited).await.is_err());
        stream.write_all(&[0; STREAM_PROGRESS_BYTES]).await.unwrap();
        // Past the first limit: it was started again.
        assert!(timeout(half + half / 2, &mut waited).await.is_err());
        assert!(timeout(half, &mut waited).await.is_ok());
    }

    /// Bytes short of progress stay counted across a pause, for a slow link. A
    /// keepalive of the host's own must not complete them: the helper took
    /// nothing since, and its 30 seconds would begin again.
    #[tokio::test(start_paused = true)]
    async fn a_keepalive_does_not_complete_progress() {
        let (mut stream, _) = watched(tokio::io::sink());
        let progress = stream.progress.clone();
        stream
            .write_all(&[0; STREAM_PROGRESS_BYTES - 1])
            .await
            .unwrap();
        let began = Instant::now();
        let keepalives = async {
            loop {
                sleep(KEEPALIVE_INTERVAL).await;
                stream.write_all(&[0; 52]).await.unwrap();
            }
        };
        tokio::select! {
            waited = progress.awaiting(std::future::pending::<()>()) => assert!(waited.is_none()),
            () = keepalives => {}
        }
        assert_eq!(began.elapsed().as_secs(), HELPER_SEND_TIMEOUT.as_secs());
    }

    /// What makes a write the host's own is what was to be written, not how much
    /// of it a slow link took at a time.
    #[tokio::test(start_paused = true)]
    async fn little_taken_of_much_is_progress() {
        const LATER: Duration = Duration::from_secs(20);
        for (length, limit) in [
            (OWN_MESSAGE_BYTES, HELPER_SEND_TIMEOUT),
            (OWN_MESSAGE_BYTES + 1, LATER + HELPER_SEND_TIMEOUT),
        ] {
            // Has room for one byte of each write.
            let (near, mut far) = tokio::io::duplex(1);
            let (mut stream, _) = watched(near);
            let progress = stream.progress.clone();
            tokio::spawn(async move { while let Ok(1) = far.read(&mut [0]).await {} });
            let began = Instant::now();
            let writes = async {
                sleep(LATER).await;
                for _ in 0..STREAM_PROGRESS_BYTES {
                    assert_eq!(stream.write(&vec![0; length]).await.unwrap(), 1);
                }
                std::future::pending::<()>().await;
            };
            tokio::select! {
                waited = progress.awaiting(std::future::pending::<()>()) => {
                    assert!(waited.is_none());
                }
                () = writes => {}
            }
            assert_eq!(began.elapsed().as_secs(), limit.as_secs(), "{length}");
        }
    }

    /// A small write counts between a window adjustment and the next read, and
    /// not after it.
    #[tokio::test(start_paused = true)]
    async fn a_small_write_counts_if_an_adjustment_let_it_go() {
        const LATER: Duration = Duration::from_secs(20);
        for (read_first, limit) in [
            (false, LATER + HELPER_SEND_TIMEOUT),
            (true, HELPER_SEND_TIMEOUT),
        ] {
            let (near, _far) = tokio::io::duplex(2 * STREAM_PROGRESS_BYTES);
            let (mut stream, _) = watched(near);
            let progress = stream.progress.clone();
            let began = Instant::now();
            let writes = async {
                sleep(LATER).await;
                for _ in 0..STREAM_PROGRESS_BYTES / 64 {
                    stream.progress.adjusted(0);
                    if read_first {
                        let nothing = timeout(Duration::ZERO, stream.read(&mut [0])).await;
                        assert!(nothing.is_err());
                    }
                    stream.write_all(&[0; 64]).await.unwrap();
                }
                std::future::pending::<()>().await;
            };
            tokio::select! {
                waited = progress.awaiting(std::future::pending::<()>()) => {
                    assert!(waited.is_none());
                }
                () = writes => {}
            }
            assert_eq!(began.elapsed().as_secs(), limit.as_secs(), "{read_first}");
        }
    }

    /// The bound for the host's own messages holds for what russh really sends.
    #[tokio::test(start_paused = true)]
    async fn a_keepalive_of_russh_is_a_message_of_the_hosts_own() {
        struct Recorded<S>(S, Arc<Mutex<Vec<usize>>>);
        impl<S: AsyncRead + Unpin> AsyncRead for Recorded<S> {
            fn poll_read(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_read(cx, buf)
            }
        }
        impl<S: AsyncWrite + Unpin> AsyncWrite for Recorded<S> {
            fn poll_write(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                self.1.lock().unwrap().push(buf.len());
                Pin::new(&mut self.0).poll_write(cx, buf)
            }
            fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_flush(cx)
            }
            fn poll_shutdown(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_shutdown(cx)
            }
        }
        struct Server;
        impl russh::server::Handler for Server {
            type Error = russh::Error;
            async fn auth_none(&mut self, _: &str) -> Result<russh::server::Auth, Self::Error> {
                Ok(russh::server::Auth::Accept)
            }
        }
        struct Client;
        impl russh::client::Handler for Client {
            type Error = russh::Error;
            async fn check_server_key(
                &mut self,
                _: &russh::keys::PublicKeyOrCertificate,
            ) -> Result<bool, Self::Error> {
                Ok(true)
            }
        }

        let key = russh::keys::PrivateKey::random(
            &mut russh::keys::key::safe_rng(),
            russh::keys::Algorithm::Ed25519,
        )
        .unwrap();
        let mut config = Arc::into_inner(crate::ssh::server_config(key)).unwrap();
        config.methods = russh::MethodSet::server_supported();
        let (near, far) = tokio::io::duplex(64 * 1024);
        let writes = Arc::new(Mutex::new(Vec::new()));
        let stream = Recorded(near, writes.clone());
        let server = tokio::spawn(async move {
            russh::server::run_stream(Arc::new(config), stream, Server)
                .await
                .unwrap()
                .await
        });
        let mut config = russh::client::Config::default();
        config.preferred = crate::config::preferred();
        let mut client = russh::client::connect_stream(Arc::new(config), far, Client)
            .await
            .unwrap();
        assert!(client.authenticate_none("x").await.unwrap().success());
        sleep(Duration::from_secs(1)).await;
        writes.lock().unwrap().clear();
        sleep(2 * KEEPALIVE_INTERVAL).await;
        let writes = writes.lock().unwrap().clone();
        assert!(!writes.is_empty(), "no keepalive");
        assert!(
            writes.iter().all(|&length| length <= OWN_MESSAGE_BYTES),
            "{writes:?}"
        );
        assert!(!server.is_finished());
        drop(client);
    }

    /// A stream that stops in the middle of a message fails the read. Whether
    /// the helper said goodbye before is what the stream showed; any other
    /// failure of the network is a lost connection.
    #[test]
    fn an_end_without_a_goodbye_is_a_lost_connection() {
        let end = |kind: io::ErrorKind, cut: bool| {
            let closing = Closing::default();
            closing.cut.store(cut, Ordering::Relaxed);
            end_of(&Err(russh::Error::IO(kind.into())), &closing)
        };
        let eof = io::ErrorKind::UnexpectedEof;
        assert_eq!(end(eof, false), EndReason::HelperDisconnected);
        assert_eq!(end(eof, true), EndReason::ConnectionLost);
        for cut in [false, true] {
            let reset = end(io::ErrorKind::ConnectionReset, cut);
            assert_eq!(reset, EndReason::ConnectionLost);
        }
    }

    /// The tunnel sends what it holds when it is flushed, so a flush has to
    /// reach it.
    #[tokio::test]
    async fn a_flush_reaches_the_stream_below() {
        let (mut stream, _) = watched(tokio::io::BufWriter::new(Vec::new()));
        stream.write_all(b"held").await.unwrap();
        assert!(stream.inner.get_ref().is_empty());
        stream.flush().await.unwrap();
        assert_eq!(stream.inner.get_ref(), b"held");
    }
}
