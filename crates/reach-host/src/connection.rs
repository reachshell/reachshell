//! One connection from the first byte to its end: authentication, approval,
//! session.

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use reach_proto::limits::{APPROVAL_TIMEOUT, AUTH_TIMEOUT, EVENT_SEND_TIMEOUT, SHUTDOWN_TIMEOUT};
use russh::Disconnect;
use russh::server::{Config, Handle};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::time::{Instant, sleep_until, timeout, timeout_at};

use crate::approval::{Decision, Gate, candidates};
use crate::events::{EndReason, HostEvent};
use crate::invite_state::{InviteState, SpendReason};
use crate::policy::AdmissionPolicy;
use crate::ssh::{Admitted, HostHandler};

/// Why a connection ended before anyone had authenticated.
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    /// The peer did not authenticate within [`AUTH_TIMEOUT`].
    #[error("the helper did not sign in in time")]
    AuthTimedOut,
    /// The SSH connection failed or was dropped.
    #[error("the connection to the helper failed")]
    Connection(#[from] russh::Error),
}

/// Runs the host's side of one connection over `stream` until it ends.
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
/// Only [`Decision::Pick`] of the helper's code makes the session *active*:
/// [`HostEvent::SessionActive`] is sent and then, not before, a session channel
/// is accepted.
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
    let deadline = Instant::now() + AUTH_TIMEOUT;
    let gate = Arc::new(Gate::default());
    let (admitted_signal, mut admitted) = oneshot::channel();
    let handler = HostHandler::new(
        policy,
        invite.clone(),
        gate.clone(),
        events.clone(),
        admitted_signal,
    );
    let shutting_down = Arc::new(Notify::new());
    let stream = Watched {
        inner: stream,
        shutting_down: shutting_down.clone(),
    };
    // Not `run_stream`: that spawns a task which outlives a caller that gives
    // up. Dropping this future drops the stream.
    let (handle, session) = timeout_at(
        deadline,
        russh::server::start_stream(config, stream, handler),
    )
    .await
    .map_err(|_| HostError::AuthTimedOut)??;
    let mut session = Box::pin(session);

    let mut finished = None;
    let mut admission = None;
    let mut timed_out = false;
    tokio::select! {
        ended = &mut session => finished = Some(ended),
        waited = timeout_at(deadline, &mut admitted) => match waited {
            Ok(signal) => admission = signal.ok(),
            Err(_) => timed_out = true,
        },
    }
    // A helper can be admitted in the same moment in which the connection ends
    // or the deadline passes. It still counts: its invite is claimed.
    let Some(admission) = admission.or_else(|| admitted.try_recv().ok()) else {
        return match finished {
            Some(ended) => Ok(ended.map(|()| EndReason::HelperDisconnected)?),
            None if timed_out => Err(HostError::AuthTimedOut),
            // The handler is gone, so the connection is ending.
            None => Ok(timeout_at(deadline, session)
                .await
                .map_err(|_| HostError::AuthTimedOut)?
                .map(|()| EndReason::HelperDisconnected)?),
        };
    };

    let mut connection = Connection {
        session,
        handle,
        shutting_down,
        ended: finished.map(|ended| end_of(&ended)),
    };
    let mut front_end = FrontEnd { events, decisions };
    let outcome = front_end
        .run(&mut connection, &gate, admission, elevated)
        .await;

    // Shut the gate and record why before the connection is driven any further:
    // the handler spends the invite too when it goes, and the first reason stays.
    gate.close();
    invite
        .lock()
        // Spending only narrows what is allowed, so poison does not matter.
        .unwrap_or_else(PoisonError::into_inner)
        .spend(outcome.spent);
    connection.close().await;

    tracing::info!(end = ?outcome.end, "session ended");
    if outcome.announce_spent {
        let spent = HostEvent::InviteSpent {
            reason: outcome.spent,
        };
        // The connection is closed already; an untaken event changes nothing.
        let _ = front_end.send(spent).await;
    }
    let _ = front_end
        .send(HostEvent::SessionEnded {
            reason: outcome.end,
        })
        .await;
    Ok(outcome.end)
}

/// How an admitted connection ends and what that does to the invite.
struct Outcome {
    end: EndReason,
    spent: SpendReason,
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

struct FrontEnd {
    events: mpsc::Sender<HostEvent>,
    decisions: mpsc::Receiver<Decision>,
}

impl FrontEnd {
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
        gate: &Gate,
        admission: Admitted,
        elevated: bool,
    ) -> Outcome
    where
        F: Future<Output = Result<(), russh::Error>>,
    {
        let Admitted {
            pending,
            device,
            label,
            code,
        } = admission;
        let deadline = Instant::now() + APPROVAL_TIMEOUT;
        let Ok(candidates) = candidates(code) else {
            tracing::error!("no randomness for the decoys, approval denied");
            return Outcome::refused(SpendReason::Denied);
        };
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
            label,
            device,
            candidates,
            elevated,
        });

        // In this order, so that the deadline wins over a late answer and the
        // peer's traffic cannot keep the front end from being heard.
        let approval = tokio::select! {
            biased;
            () = sleep_until(deadline) => return Outcome::refused(SpendReason::Denied),
            () = self.events.closed() => return Outcome::host_closed(),
            decision = self.decisions.recv() => {
                // No sender left: nobody can approve.
                match pending.decide(decision.unwrap_or(Decision::Deny), code) {
                    Ok(approval) => approval,
                    Err(reason) => return Outcome::refused(reason),
                }
            }
            end = connection.gone() => return Outcome::over(end),
        };
        // The front end hears of it before a channel is accepted.
        if self.send(HostEvent::SessionActive).await.is_err() {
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
                decision = self.decisions.recv() => {
                    // Nothing is left to decide. The sender going away is the
                    // disconnect control.
                    if decision.is_none() {
                        return Outcome::over(EndReason::HostDisconnected);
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
    /// Signalled when russh starts to close the stream.
    shutting_down: Arc<Notify>,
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
                let end = end_of(&ended);
                self.ended = Some(end);
                end
            }
            // The host did not ask for this, so the helper said goodbye.
            () = self.shutting_down.notified() => EndReason::HelperDisconnected,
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

fn end_of(ended: &Result<(), russh::Error>) -> EndReason {
    match ended {
        Ok(()) | Err(russh::Error::HUP | russh::Error::Disconnect) => EndReason::HelperDisconnected,
        Err(russh::Error::IO(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
            EndReason::HelperDisconnected
        }
        Err(_) => EndReason::ConnectionLost,
    }
}

/// The stream, telling when russh begins to close it. russh can stay in that
/// state until its inactivity timeout, so the host has to know.
struct Watched<S> {
    inner: S,
    shutting_down: Arc<Notify>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Watched<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Watched<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.shutting_down.notify_one();
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
