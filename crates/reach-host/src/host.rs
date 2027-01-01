//! The host: from the invite to the end of its one session.
//!
//! [`Host::start`] creates the invite and hands back a [`HostHandle`], which
//! decides and disconnects, and the events, which are the live view. Behind
//! them a task takes connections from the relay until the invite is spent.
//!
//! # Ownership
//!
//! The task runs until the invite is spent, and ends early when every clone of
//! the [`HostHandle`] is dropped or the event receiver is. However it ends,
//! every command it started is killed. Nothing of it stays behind.
//!
//! # Signals
//!
//! This library handles no signals. The program that embeds it must call
//! [`HostHandle::disconnect`] on `SIGINT`, `SIGTERM`, `SIGHUP` and when the
//! console closes, and then await [`HostHandle::closed`]. On Unix a host that
//! is killed by a signal otherwise leaves its commands running.

use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, SystemTime};

use reach_proto::ids::{AccessToken, HostKeyFingerprint, OneTimeSecret, SessionId};
use reach_proto::invite::Invite;
use reach_proto::limits::{
    EVENT_CHANNEL_CAPACITY, EVENT_SEND_TIMEOUT, INVITE_TTL, MAX_CONFLICTS_BEFORE_PLACE,
    MAX_EXTRA_CONNECTIONS, RECONNECT_BACKOFF_INITIAL, RECONNECT_BACKOFF_MAX, SECRET_LEN,
    SESSION_ID_LEN,
};
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{HashAlg, PrivateKey};
use russh::server::Config;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until};
use zeroize::Zeroizing;

use crate::approval::Decision;
use crate::audit::Clock;
use crate::config::HostConfig;
use crate::connection::{Ended, Goodbye, HostError, Link, Setup, Stop, run_connection};
use crate::connector::{Connector, ConnectorError, RelayConnector};
use crate::entropy::{EntropyError, random};
use crate::events::{Backlog, HostEvent, HostEvents};
use crate::invite_state::{InviteState, SpendReason};
use crate::panics::{Failed, blocking, caught};
#[cfg(debug_assertions)]
use crate::planted::PanicAt;
use crate::planted::Planted;
use crate::policy::{AdmissionPolicy, InvitePolicy};
use crate::runner::{RunError, Runner, is_elevated};
use crate::ssh::server_config;

/// Decisions that wait for the host core; one is ever wanted.
const DECISION_QUEUE: usize = 4;

/// The host core.
pub struct Host;

/// The front end's hold on a running host. Cheap to clone.
///
/// Dropping the last clone disconnects. See the
/// [signals](crate#signals) the embedding program has to handle.
#[derive(Clone)]
pub struct HostHandle {
    decisions: mpsc::Sender<Decision>,
    stop: Arc<watch::Sender<Option<Stop>>>,
    runner: Arc<Runner>,
    done: watch::Receiver<bool>,
    live_tasks: Arc<AtomicUsize>,
    failed: Failed,
    #[cfg(debug_assertions)]
    planted: Planted,
}

/// A panic hook's hold on a running host. It does not keep the host, nor the
/// directory of its command files, which goes with the last [`HostHandle`].
pub struct HookHandle {
    runner: Weak<Runner>,
    stop: Weak<watch::Sender<Option<Stop>>>,
    failed: Failed,
}

impl HookHandle {
    /// The host failed: [`HostHandle::disconnect_now`], and the reason in the audit
    /// log and in the last event is that, not that somebody ended it. Does nothing
    /// for a host that is gone.
    pub fn fail_now(&self) {
        let Some(runner) = self.runner.upgrade() else {
            return;
        };
        runner.kill_all();
        // Before the session hears that it is to end.
        self.failed.set(None);
        if let Some(stop) = self.stop.upgrade() {
            tell(&stop, Stop::Disconnected);
        }
        runner.wait_for_starts();
    }
}

/// The first cause counts.
fn tell(stop: &watch::Sender<Option<Stop>>, why: Stop) {
    stop.send_if_modified(|stop| {
        let is_first = stop.is_none();
        stop.get_or_insert(why);
        is_first
    });
}

impl HostHandle {
    /// For the panic hook of a program that lives on until the host has ended.
    #[must_use]
    pub fn for_a_panic_hook(&self) -> HookHandle {
        HookHandle {
            runner: Arc::downgrade(&self.runner),
            stop: Arc::downgrade(&self.stop),
            failed: self.failed.clone(),
        }
    }

    /// The command tasks that exist, for the tests of their bound.
    #[doc(hidden)]
    #[must_use]
    pub fn live_command_tasks(&self) -> usize {
        self.live_tasks.load(Ordering::SeqCst)
    }

    /// Has the next request of the helper panic here, for the tests of what comes of
    /// it. No release build has this.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn plant_a_panic(&self, at: PanicAt) {
        self.planted.plant(at);
    }

    /// Answers the approval request. Ignored if none is open.
    pub async fn decide(&self, d: Decision) {
        // Full only of answers nobody asked for, which are dropped anyway.
        let _ = self.decisions.try_send(d);
    }

    /// The disconnect control: kills every command and ends the host. Returns
    /// without waiting for the end; see [`HostHandle::closed`]. It is
    /// [`HostHandle::disconnect_now`], and like it can hold its thread, here a
    /// worker of the runtime, for up to a second.
    ///
    /// The embedding program must call one of them on `SIGINT`, `SIGTERM`,
    /// `SIGHUP` and console close.
    pub async fn disconnect(&self) {
        self.disconnect_now();
    }

    /// The disconnect control from any thread, with a runtime or without, any
    /// number of times: from a window's own thread, a watchdog, a panic hook,
    /// or while the process exits.
    ///
    /// Everything the session started is killed in the call itself, and nothing
    /// is started after it. The rest follows on the runtime, if that still runs:
    /// the end is recorded, the helper gets its goodbye, the last events are
    /// sent.
    ///
    /// It waits for nothing the host core, the front end or the helper does. A
    /// command that is being started at this moment cannot be killed before the
    /// system has started it; only for that the call waits, once everything else
    /// is done, and for at most a second. If that passes, whoever starts the
    /// command still kills it as soon as it has been started, as long as this
    /// program runs. On Unix a command that is still being started can outlive a
    /// program that exits right after the call (threat 12 in the threat model);
    /// on Windows its job closes with the program.
    pub fn disconnect_now(&self) {
        self.stop(Stop::Disconnected);
    }

    /// [`HostHandle::disconnect_now`] for a front end that finds that it cannot show
    /// what happens. It does the same, and the audit log says that this was the cause,
    /// unless the host was told to end before.
    pub fn disconnect_unseen(&self) {
        self.stop(Stop::Unseen);
    }

    fn stop(&self, why: Stop) {
        // The kill first: it must not wait for anything the host core is doing.
        self.runner.kill_all();
        tell(&self.stop, why);
        self.runner.wait_for_starts();
    }

    /// Whether the task of a request panicked, or [`HookHandle::fail_now`] said that
    /// something else did, whatever the end of the session has as its reason.
    #[must_use]
    pub fn had_a_panic(&self) -> bool {
        self.failed.is_set()
    }

    /// Whether the host core ended by a panic. Everything it started is killed
    /// then, its audit log is not closed, and no event says that it is over.
    #[must_use]
    pub fn has_failed(&self) -> bool {
        self.done.has_changed().is_err() && !*self.done.borrow()
    }

    /// Resolves once the host core has fully stopped: everything is killed, the
    /// audit log is closed and the last event is sent, or it has
    /// [failed](Self::has_failed). Keep taking events while
    /// waiting, or the host waits for the front end first.
    pub async fn closed(&self) {
        let mut done = self.done.clone();
        // An error means that it failed, which is just as closed.
        let _ = done.wait_for(|&done| done).await;
    }
}

/// What one host draws from the operating system when it starts.
pub(crate) struct Identity {
    pub(crate) session_id: SessionId,
    pub(crate) secret: Zeroizing<[u8; SECRET_LEN]>,
    /// The Ed25519 host key. Never written anywhere.
    pub(crate) host_key_seed: Zeroizing<[u8; 32]>,
}

impl Identity {
    fn draw() -> Result<Self, EntropyError> {
        Ok(Self {
            session_id: SessionId::from_bytes(*random::<SESSION_ID_LEN>()?),
            secret: random()?,
            host_key_seed: random()?,
        })
    }
}

/// What tests replace.
pub(crate) struct Options {
    pub(crate) clock: Clock,
    #[cfg(test)]
    pub(crate) audit_records: Option<usize>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            clock: Arc::new(SystemTime::now),
            #[cfg(test)]
            audit_records: None,
        }
    }
}

impl Host {
    /// Starts a host that meets its helper at the relay of `config`.
    ///
    /// The invite comes, as [`HostEvent::InviteReady`], only once the host has
    /// its place at the relay; [`HostEvent::RelayConnecting`] comes first.
    /// Needs a tokio runtime with I/O and time enabled.
    ///
    /// # Errors
    ///
    /// [`HostError::Randomness`], [`HostError::AuditDir`] or
    /// [`HostError::Runner`]. Nothing is running then.
    pub async fn start(config: HostConfig) -> Result<(HostHandle, HostEvents), HostError> {
        let identity = Identity::draw().map_err(|_| HostError::Randomness)?;
        let token = match &config.access_token {
            // A second zeroizing copy: the invite needs one too.
            Some(token) => AccessToken::parse(token.expose()).ok(),
            None => None,
        };
        let connector = RelayConnector::new(config.relay.clone(), token, identity.session_id);
        launch(config, connector, identity, Options::default()).await
    }

    /// [`Host::start`] with the streams of `connector` instead of the relay's.
    /// The invite still names the relay of `config`.
    ///
    /// # Errors
    ///
    /// As [`Host::start`].
    pub async fn start_with<C: Connector>(
        config: HostConfig,
        connector: C,
    ) -> Result<(HostHandle, HostEvents), HostError> {
        let identity = Identity::draw().map_err(|_| HostError::Randomness)?;
        launch(config, connector, identity, Options::default()).await
    }
}

pub(crate) async fn launch<C: Connector>(
    config: HostConfig,
    connector: C,
    identity: Identity,
    options: Options,
) -> Result<(HostHandle, HostEvents), HostError> {
    let HostConfig {
        relay,
        access_token,
        audit_dir,
        command_files,
    } = config;
    let directory = audit_dir.clone();
    blocking(move || prepare_audit_dir(&directory))
        .await
        .and_then(|created| created)
        .map_err(|error| {
            let named = format!("{}: {error}", audit_dir.display());
            HostError::AuditDir(std::io::Error::other(named))
        })?;
    // Clears away what earlier hosts left, before anything can run.
    let runner = blocking(move || match command_files {
        Some(parent) => Runner::in_directory(&parent),
        None => Runner::new(),
    })
    .await
    .map_err(|error| HostError::Runner(RunError::Io(error)))?
    .map_err(HostError::Runner)?;
    let runner = Arc::new(runner);

    let host_key = PrivateKey::from(Ed25519Keypair::from_seed(&identity.host_key_seed));
    let digest = host_key
        .public_key()
        .fingerprint(HashAlg::Sha256)
        .sha256()
        // A SHA-256 fingerprint has a SHA-256 digest.
        .ok_or(HostError::Randomness)?;
    let fingerprint = HostKeyFingerprint(digest);

    let backlog = Backlog::default();
    let live_tasks = Arc::new(AtomicUsize::new(0));
    let planted = Planted::default();
    let failed = Failed::default();
    let setup = Arc::new(Setup {
        backlog: backlog.clone(),
        live_tasks: live_tasks.clone(),
        planted: planted.clone(),
        failed: failed.clone(),
        runner: runner.clone(),
        audit_dir,
        session_id: identity.session_id,
        host_key: fingerprint,
        relay: relay.as_str().to_owned(),
        clock: options.clock,
        #[cfg(test)]
        audit_records: options.audit_records,
    });
    let invite = Invite {
        relay,
        access_token,
        session_id: identity.session_id,
        host_key: fingerprint,
        secret: OneTimeSecret::from_bytes(*identity.secret),
    };
    let text = invite.encode();
    let policy = Arc::new(InvitePolicy::new(invite.secret));

    let (events, received) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
    let (decisions, taken) = mpsc::channel(DECISION_QUEUE);
    let (stop, stopping) = watch::channel(None);
    let (finished, done) = watch::channel(false);
    // The channel is new and empty.
    if let Some(directory) = runner.not_cleared() {
        let directory = directory.to_owned();
        let _ = events.try_send(match runner.leftover() {
            Some(left) => HostEvent::LeftoversRemain {
                directory,
                entry: left.path.clone(),
                reason: left.reason.clone(),
            },
            None => HostEvent::CleanUpUnavailable { directory },
        });
    }
    if let Some(relay) = connector.place() {
        let _ = events.try_send(HostEvent::RelayConnecting { relay });
    }
    let core = Core {
        config: server_config(host_key),
        policy,
        invite: Arc::new(Mutex::new(InviteState::new(now()))),
        events,
        stop: stopping,
        elevated: is_elevated(),
        setup,
    };
    let owned = runner.clone();
    tokio::spawn(async move {
        let served = caught(core.serve(connector, text, taken)).await;
        owned.kill_all();
        // Before the word: the directory of the command files goes with the last of
        // these, and the program can end at once then.
        drop(owned);
        // Dropped without a word it says that the host core failed.
        if served.is_ok() {
            finished.send_replace(true);
        }
    });

    let handle = HostHandle {
        decisions,
        stop: Arc::new(stop),
        runner,
        done,
        live_tasks,
        failed,
        #[cfg(debug_assertions)]
        planted,
    };
    Ok((handle, HostEvents::new(received, backlog)))
}

/// Creates the folder of the audit logs and shows that a file can be written
/// there, so that a host whose sessions could not be recorded shows no invite.
fn prepare_audit_dir(directory: &std::path::Path) -> std::io::Result<()> {
    reach_audit::prepare_directory(directory)?;
    // A new file under a random name, removed again: no log is touched. It is made
    // by path, so not surely in the directory that was looked at. Whoever could
    // swap that in between gains an empty file, closed to others, in another of
    // this user's directories for a moment. The log itself is made inside a
    // directory that is held open and looked at then (`reach_audit::AuditWriter`).
    tempfile::Builder::new()
        .prefix(".probe-")
        .tempfile_in(directory)?
        .close()
}

/// The clock the invite is read by. Tokio's, so that tests can move it.
fn now() -> std::time::Instant {
    Instant::now().into_std()
}

struct Core {
    config: Arc<Config>,
    policy: Arc<dyn AdmissionPolicy>,
    invite: Arc<Mutex<InviteState>>,
    events: mpsc::Sender<HostEvent>,
    stop: watch::Receiver<Option<Stop>>,
    elevated: bool,
    setup: Arc<Setup>,
}

/// What the connector answered.
enum Answer<S> {
    /// To [`Connector::register`].
    Registered(Result<(), ConnectorError>),
    /// To [`Connector::next`].
    Stream(Result<S, ConnectorError>),
}

/// Waiting for the connector: it comes back with its answer and how long that
/// took.
type Attempt<C> =
    Pin<Box<dyn Future<Output = (C, Answer<<C as Connector>::Stream>, Duration)> + Send>>;

/// The next step with the connector: it registers, or, once it has, yields a
/// stream.
fn attempt<C: Connector>(mut connector: C, registered: bool, pause: Duration) -> Attempt<C> {
    Box::pin(async move {
        if !pause.is_zero() {
            sleep(pause).await;
        }
        let began = Instant::now();
        let answer = if registered {
            Answer::Stream(connector.next().await)
        } else {
            Answer::Registered(connector.register().await)
        };
        (connector, answer, began.elapsed())
    })
}

/// The connection that may become the session, with the decisions it borrows.
type Primary =
    Pin<Box<dyn Future<Output = (mpsc::Receiver<Decision>, Result<Ended, HostError>)> + Send>>;

impl Core {
    fn link(&self, admitted: Option<oneshot::Sender<()>>, session: bool) -> Link {
        Link {
            config: self.config.clone(),
            policy: self.policy.clone(),
            invite: self.invite.clone(),
            events: self.events.clone(),
            elevated: self.elevated,
            stop: self.stop.clone(),
            admitted,
            session: session.then(|| self.setup.clone()),
        }
    }

    fn spent(&self) -> Option<SpendReason> {
        self.invite
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .spent(now())
    }

    fn spend(&self, reason: SpendReason) {
        self.invite
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .spend(reason);
    }

    /// Sends one of the last events. A front end that does not take it has
    /// nothing left to lose.
    async fn announce(&self, event: HostEvent) {
        let _ = self.events.send_timeout(event, EVENT_SEND_TIMEOUT).await;
    }

    /// Takes connections until the invite is spent, and says that it is.
    async fn serve<C: Connector>(
        self,
        connector: C,
        invite: Zeroizing<String>,
        decisions: mpsc::Receiver<Decision>,
    ) {
        let mut connector = Some(connector);
        let mut waiting: Option<Attempt<C>> = None;
        let mut decisions = Some(decisions);
        let mut primary: Option<Primary> = None;
        let mut admission: Option<oneshot::Receiver<()>> = None;
        // Whether the primary connection has authenticated.
        let mut admitted = false;
        // Other connections while there is a session; they are only refused.
        let mut others = JoinSet::new();
        let mut pause = Duration::ZERO;
        // Whether the connector has answered at all.
        let mut answered = false;
        // Conflicts before the first place.
        let mut conflicts = 0;
        // Taken when it is shown, from which its time counts.
        let mut unshown = Some(invite);
        let mut expiry: Option<Instant> = None;
        // Whether the connector has its place and `next` comes now.
        let mut registered = false;
        // What the host person was last told is wrong with the relay.
        let mut trouble: Option<ConnectorError> = None;
        let mut stop = self.stop.clone();
        let mut goodbye: Option<Goodbye> = None;

        let (reason, session_end) = loop {
            // One connection at a time until one has authenticated.
            if (primary.is_none() || admitted)
                && waiting.is_none()
                && let Some(connector) = connector.take()
            {
                // Only what comes after a place was lost waits.
                let wait = if registered { Duration::ZERO } else { pause };
                waiting = Some(attempt(connector, registered, wait));
            }

            tokio::select! {
                biased;
                ended = async {
                    match primary.as_mut() {
                        Some(primary) => primary.await,
                        None => std::future::pending().await,
                    }
                } => {
                    primary = None;
                    let (returned, ended) = ended;
                    decisions = Some(returned);
                    match ended {
                        Ok(Ended::Admitted(over, farewell)) => {
                            goodbye = Some(farewell);
                            break (over.spent, Some(over.end));
                        }
                        Ok(Ended::Unadmitted(_)) => {}
                        Err(error) => tracing::info!(%error, "a connection ended before sign-in"),
                    }
                    if let Some(reason) = self.spent() {
                        break (reason, None);
                    }
                    if self.stop.borrow().is_some() || self.stop.has_changed().is_err() {
                        break (SpendReason::HostClosed, None);
                    }
                    admission = None;
                    admitted = false;
                }
                signal = async {
                    match admission.as_mut() {
                        Some(admission) => admission.await,
                        None => std::future::pending().await,
                    }
                } => {
                    admission = None;
                    admitted = signal.is_ok();
                }
                // With a connection, it is the one to act on this: its session
                // has to be ended and recorded.
                () = crate::connection::stopped(&mut stop), if primary.is_none() => {
                    break (SpendReason::HostClosed, None);
                }
                // Without a session there is nothing to record, and nobody is
                // left to tell.
                () = self.events.closed(), if !admitted => break (SpendReason::HostClosed, None),
                () = sleep_until(expiry.unwrap_or_else(Instant::now)),
                    // Once a helper has signed in, its connection acts on the expiry,
                    // and records it. No test sees this guard: the connection
                    // is polled first and ends at the same instant.
                    if expiry.is_some() && !admitted =>
                {
                    expiry = None;
                    // Not expired means a session began just in time.
                    if let Some(reason) = self.spent() {
                        break (reason, None);
                    }
                }
                (returned, answer, took) = async {
                    match waiting.as_mut() {
                        Some(waiting) => waiting.await,
                        None => std::future::pending().await,
                    }
                } => {
                    waiting = None;
                    let first_answer = !answered;
                    // The invite is shown at the first place the host gets.
                    let had_no_place = unshown.is_some();
                    let failed = match answer {
                        Answer::Registered(Ok(())) => {
                            connector = Some(returned);
                            registered = true;
                            if let Some(invite) = unshown.take() {
                                *self.invite.lock().unwrap_or_else(PoisonError::into_inner) =
                                    InviteState::new(now());
                                expiry = Some(Instant::now() + INVITE_TTL);
                                trouble = None;
                                let shown = HostEvent::InviteReady {
                                    invite,
                                    expires_in: INVITE_TTL,
                                };
                                // Nobody is served whom nobody was invited
                                // for.
                                if self
                                    .events
                                    .send_timeout(shown, EVENT_SEND_TIMEOUT)
                                    .await
                                    .is_err()
                                {
                                    break (SpendReason::HostClosed, None);
                                }
                            } else if trouble.take().is_some() {
                                let _ = self.events.try_send(HostEvent::RelayRestored);
                            }
                            None
                        }
                        Answer::Registered(Err(error)) => Some((returned, error, true)),
                        Answer::Stream(Err(error)) => {
                            registered = false;
                            Some((returned, error, false))
                        }
                        Answer::Stream(Ok(stream)) => {
                            answered = true;
                            registered = false;
                            connector = Some(returned);
                            pause = Duration::ZERO;
                            if primary.is_none() {
                                if let Some(mut decisions) = decisions.take() {
                                    let (told, hears) = oneshot::channel();
                                    let link = self.link(Some(told), true);
                                    admission = Some(hears);
                                    primary = Some(Box::pin(async move {
                                        let ended =
                                            run_connection(stream, link, &mut decisions).await;
                                        (decisions, ended)
                                    }));
                                }
                            } else if others.len() < MAX_EXTRA_CONNECTIONS {
                                let link = self.link(None, false);
                                // Nothing of it can be approved.
                                let (_, mut none) = mpsc::channel(1);
                                others.spawn(async move {
                                    let _ = run_connection(stream, link, &mut none).await;
                                });
                            }
                            None
                        }
                    };
                    if let Some((returned, error, registering)) = failed {
                        answered = true;
                        // A later conflict is, as a rule, the relay still
                        // holding this host's own pair or registration.
                        let fatal = match error {
                            ConnectorError::Unauthorized | ConnectorError::Closed => true,
                            // Before it ever had a place, only an earlier attempt
                            // of its own can be in the way, and not for long.
                            ConnectorError::Conflict if registering && had_no_place => {
                                conflicts += 1;
                                first_answer || conflicts > MAX_CONFLICTS_BEFORE_PLACE
                            }
                            ConnectorError::Conflict if registering => false,
                            ConnectorError::Conflict => first_answer,
                            ConnectorError::Unavailable(..) => false,
                        };
                        // During a session the relay holds the pair, so that a
                        // further registration cannot succeed.
                        if admitted && error == ConnectorError::Conflict {
                            tracing::debug!("the relay has the session's connection");
                        } else {
                            tracing::warn!(%error, "no connection from the relay");
                        }
                        if fatal && primary.is_none() {
                            self.announce(HostEvent::RelayFailed { error }).await;
                            break (SpendReason::HostClosed, None);
                        }
                        // A place that was lost and can be had again is
                        // nothing to tell; one that cannot be had is.
                        if registering && !admitted && trouble.as_ref() != Some(&error) {
                            let told = HostEvent::RelayUnreachable {
                                error: error.clone(),
                            };
                            if self.events.try_send(told).is_ok() {
                                trouble = Some(error.clone());
                            }
                        }
                        // During a session nothing the relay says to a further
                        // registration may end it.
                        if !matches!(
                            error,
                            ConnectorError::Unauthorized | ConnectorError::Closed
                        ) {
                            pause = if took > RECONNECT_BACKOFF_MAX {
                                // It was waiting all along.
                                RECONNECT_BACKOFF_INITIAL
                            } else {
                                (pause * 2)
                                    .clamp(RECONNECT_BACKOFF_INITIAL, RECONNECT_BACKOFF_MAX)
                            };
                            connector = Some(returned);
                        }
                    }
                }
                Some(_) = others.join_next() => {}
            }
        };

        // The connector goes first: nothing more is taken from the relay.
        drop(waiting);
        drop(connector);
        others.shutdown().await;
        // No test: nobody can use the invite any more, as the connector is gone
        // and no connection is served from here on. It is so that the invite
        // does not look usable whatever is added below.
        self.spend(reason);
        let announce = async {
            if let Some(end) = session_end {
                self.announce(HostEvent::SessionEnded { reason: end }).await;
            }
            self.announce(HostEvent::InviteSpent { reason }).await;
        };
        // Beside each other: the helper can hold the goodbye back.
        let farewell = async {
            if let Some(goodbye) = goodbye {
                goodbye.await;
            }
        };
        tokio::join!(farewell, announce);
    }
}

#[cfg(test)]
pub(crate) mod tests;
