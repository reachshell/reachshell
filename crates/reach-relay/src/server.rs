//! Accepting connections, pairing them and copying between them.
//!
//! One task owns both sockets of a session: the side that arrived first waits,
//! and the second hands its socket over to it.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use futures_util::{Sink, SinkExt, Stream, StreamExt};
use reach_proto::ids::SessionId;
use reach_proto::limits::{
    CONNECT_TIMEOUT, KEEPALIVE_INTERVAL, KEEPALIVE_MAX, MAX_ACCESS_TOKEN_LEN, MAX_WS_MESSAGE,
};
use reach_proto::relay::{PAIRED, Role, close, parse_relay_path};
use socket2::{Domain, Protocol, SockRef, TcpKeepalive, Type};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout, timeout_at};
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, HeaderMap};
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role as Side, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error, Message, Utf8Bytes};
use tokio_tungstenite::{WebSocketStream, accept_hdr_async_with_config};
use tracing::{debug, info, warn};

use crate::address::{address_key, forwarded_address};
use crate::admission::Admission;
use crate::limits::{ClientAddress, RelayLimits};
use crate::plain::{Kept, plain_request};
use crate::platform::is_no_such_option;
use crate::table::{Join, Table, Ticket};

const BEARER: &str = "Bearer ";
const READ_BUFFER: usize = 16 * 1024;
/// How long the end of a connection may take, from when a side is known to have
/// left until the last peer has taken its close frame and answered it.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// Pause after a failed `accept`, such as running out of file descriptors.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

/// WebSocket close codes of RFC 6455, for what the peer did itself.
const NORMAL: u16 = 1000;
const UNSUPPORTED_DATA: u16 = 1003;
const MESSAGE_TOO_BIG: u16 = 1009;

/// Any byte stream a connection can be served from.
trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

type Socket = WebSocketStream<Box<dyn Io>>;

/// An upgraded connection together with its places in the counts.
struct Conn {
    // Declared before the socket, so that the places are free by the time the
    // peer sees the connection close.
    _place: AddressPermit,
    _connection: ConnectionPermit,
    ws: Socket,
}

/// How many connections there are, in total and by client.
#[derive(Default)]
struct Counts {
    connections: u32,
    addresses: HashMap<IpAddr, Count>,
}

/// Connections of one client: those let in, and those being told they are one
/// too many.
#[derive(Clone, Copy, Default)]
struct Count {
    admitted: u32,
    refused: u32,
}

/// One place under the global cap, given back on drop.
struct ConnectionPermit {
    shared: Arc<Shared>,
}

impl ConnectionPermit {
    fn acquire(shared: &Arc<Shared>) -> Option<Self> {
        let mut counts = lock(&shared.counts);
        if counts.connections >= shared.limits.max_connections {
            return None;
        }
        counts.connections = counts.connections.saturating_add(1);
        Some(Self {
            shared: Arc::clone(shared),
        })
    }
}

impl Drop for ConnectionPermit {
    fn drop(&mut self) {
        let mut counts = lock(&self.shared.counts);
        counts.connections = counts.connections.saturating_sub(1);
    }
}

/// One place in a client's count, given back on drop.
struct AddressPermit {
    shared: Arc<Shared>,
    key: IpAddr,
    refused: bool,
}

impl AddressPermit {
    /// `None` if the client is so far over its limit that the connection is not
    /// even worth an answer.
    fn acquire(shared: &Arc<Shared>, address: IpAddr) -> Option<Self> {
        let key = address_key(address);
        let limit = shared.limits.per_address;
        let mut counts = lock(&shared.counts);
        let mut count = counts.addresses.get(&key).copied().unwrap_or_default();
        let refused = count.admitted >= limit;
        let used = if refused {
            &mut count.refused
        } else {
            &mut count.admitted
        };
        if *used >= limit {
            return None;
        }
        *used = used.saturating_add(1);
        counts.addresses.insert(key, count);
        Some(Self {
            shared: Arc::clone(shared),
            key,
            refused,
        })
    }
}

impl Drop for AddressPermit {
    fn drop(&mut self) {
        let mut counts = lock(&self.shared.counts);
        if let Entry::Occupied(mut entry) = counts.addresses.entry(self.key) {
            let count = entry.get_mut();
            let used = if self.refused {
                &mut count.refused
            } else {
                &mut count.admitted
            };
            *used = used.saturating_sub(1);
            if count.admitted == 0 && count.refused == 0 {
                entry.remove();
            }
        }
    }
}

/// A held table slot, freed on drop.
struct SlotGuard {
    shared: Arc<Shared>,
    session: SessionId,
    ticket: Ticket,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        lock(&self.shared.table).leave(self.session, self.ticket);
    }
}

struct Shared {
    admission: Arc<dyn Admission>,
    limits: RelayLimits,
    table: Mutex<Table<oneshot::Sender<Conn>>>,
    counts: Mutex<Counts>,
}

/// Nothing behind these locks can be left half-updated, so a poisoned lock is still usable.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the handshake of a connection established.
struct Hello {
    ws: Socket,
    session: SessionId,
    role: Role,
    admitted: bool,
    place: AddressPermit,
}

/// What a relay currently holds, for tests.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Occupied session IDs.
    pub slots: usize,
    /// Connections under the global cap.
    pub connections: u32,
    /// Clients with at least one counted connection.
    pub addresses: usize,
}

/// The relay's state, without a listener. Clones share it.
#[derive(Clone)]
pub struct RelayCore {
    shared: Arc<Shared>,
}

impl RelayCore {
    /// A relay with no sessions yet.
    pub fn new(admission: Arc<dyn Admission>, limits: RelayLimits) -> Self {
        Self {
            shared: Arc::new(Shared {
                admission,
                limits,
                table: Mutex::default(),
                counts: Mutex::default(),
            }),
        }
    }

    /// What is held right now, for tests.
    #[doc(hidden)]
    pub fn usage(&self) -> Usage {
        let slots = lock(&self.shared.table).len();
        let counts = lock(&self.shared.counts);
        Usage {
            slots,
            connections: counts.connections,
            addresses: counts.addresses.len(),
        }
    }

    /// Serves one connection from `peer`, from the WebSocket handshake to the
    /// end. The call for the side that waited runs the whole session; the call
    /// for the second side returns once it has handed its socket over.
    pub async fn serve<S>(&self, stream: S, peer: IpAddr)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let Some(connection) = ConnectionPermit::acquire(&self.shared) else {
            return;
        };
        // A client known by its TCP peer is counted before it says anything;
        // one behind a proxy only once the proxy's header is in.
        let place = match self.shared.limits.client_address {
            ClientAddress::Peer => match AddressPermit::acquire(&self.shared, peer) {
                Some(place) => Some(place),
                None => return,
            },
            ClientAddress::ForwardedFor => None,
        };
        let handshake = self.handshake(Box::new(stream), peer, place);
        let Ok(Some(hello)) = timeout(CONNECT_TIMEOUT, handshake).await else {
            return;
        };
        let refused = hello.place.refused;
        let conn = Conn {
            _place: hello.place,
            _connection: connection,
            ws: hello.ws,
        };
        let code = if refused {
            close::LIMIT
        } else if !hello.admitted {
            close::UNAUTHORIZED
        } else {
            return self.rendezvous(conn, hello.session, hello.role).await;
        };
        debug!(session = %prefix(hello.session), role = ?hello.role, code, "refused");
        finish(conn, code).await;
    }

    /// Answers the request. Only a WebSocket upgrade for a session goes on from
    /// there; `None` is a connection that is over.
    ///
    /// `place` is the one already taken for `peer`, if the client is counted by
    /// its TCP peer.
    async fn handshake(
        &self,
        stream: Box<dyn Io>,
        peer: IpAddr,
        mut place: Option<AddressPermit>,
    ) -> Option<Hello> {
        let mut request_said = None;
        // The error type is tungstenite's.
        #[allow(clippy::result_large_err)]
        let callback = |request: &Request, response: Response| {
            let path = request.uri().path_and_query().map(|p| p.as_str());
            let Some(Ok((session, role))) = path.map(parse_relay_path) else {
                let mut not_found = ErrorResponse::new(None);
                *not_found.status_mut() = StatusCode::NOT_FOUND;
                return Err(not_found);
            };
            if self.shared.limits.client_address == ClientAddress::ForwardedFor {
                let client = forwarded_address(request.headers()).unwrap_or(peer);
                place = AddressPermit::acquire(&self.shared, client);
            }
            let token = bearer_token(request.headers());
            let admitted = self.shared.admission.admit(token, role);
            request_said = Some((session, role, admitted));
            Ok(response)
        };
        // The request itself is capped at 64 KiB by tungstenite.
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_WS_MESSAGE))
            .max_frame_size(Some(MAX_WS_MESSAGE))
            .read_buffer_size(READ_BUFFER)
            // Nothing is held back, and no more than a message and the control
            // frames around it can ever queue.
            .write_buffer_size(0)
            .max_write_buffer_size(2 * MAX_WS_MESSAGE);
        let mut kept = Kept {
            stream,
            taken: Vec::new(),
        };
        let accepted = accept_hdr_async_with_config(&mut kept, callback, Some(config))
            .await
            .map(drop);
        let Kept { stream, taken } = kept;
        match accepted {
            Ok(()) => {}
            // What is no HTTP gets no answer, and neither does a failure of the
            // connection or of a limit, below.
            Err(Error::Protocol(ProtocolError::HttparseError(_))) => return None,
            // The request was read and is not an upgrade that can be accepted, or
            // its target is no URI.
            Err(Error::Protocol(_) | Error::HttpFormat(_)) => {
                self.answer_plain(stream, taken, peer, place).await;
                return None;
            }
            Err(_) => return None,
        }
        // The handshake fails if anything follows the request, so nothing that
        // was read is lost here.
        let ws = WebSocketStream::from_raw_socket(stream, Side::Server, Some(config)).await;
        let (session, role, admitted) = request_said?;
        Some(Hello {
            ws,
            session,
            role,
            admitted,
            place: place?,
        })
    }

    /// Answers a request that is no upgrade, and closes. It counts as any other
    /// connection does, until the answer is out; one that is refused for its
    /// client's limit gets the same answer, which so says nothing of the limit.
    async fn answer_plain(
        &self,
        mut stream: Box<dyn Io>,
        taken: Vec<u8>,
        peer: IpAddr,
        place: Option<AddressPermit>,
    ) {
        let Some(request) = plain_request(&taken) else {
            return;
        };
        // Not held while a slow peer takes the answer.
        drop(taken);
        // Behind a proxy the client is known only now.
        let place = place.or_else(|| {
            let client = forwarded_address(&request.headers).unwrap_or(peer);
            AddressPermit::acquire(&self.shared, client)
        });
        if place.is_none() {
            return;
        }
        // A peer that has left needs no answer.
        if stream.write_all(request.answer.as_bytes()).await.is_ok() {
            let _ = stream.flush().await;
        }
    }

    /// Brings `conn` together with its partner, or gives up.
    async fn rendezvous(&self, mut conn: Conn, session: SessionId, role: Role) {
        let limits = self.shared.limits;
        let (sender, mut partner) = oneshot::channel();
        // Bound after `partner`, so that the slot is freed before the channel
        // goes away, even if this task is cancelled.
        let slot;
        let joined = lock(&self.shared.table).join(session, role, sender);
        let (ticket, wait, expiry_code) = match joined {
            Join::Pair { waiter, ticket } => {
                if let Err(conn) = waiter.send(conn) {
                    lock(&self.shared.table).leave(session, ticket);
                    finish(conn, NORMAL).await;
                }
                return;
            }
            Join::Conflict => {
                debug!(session = %prefix(session), ?role, code = close::CONFLICT, "refused");
                return finish(conn, close::CONFLICT).await;
            }
            Join::Waiting(ticket) => match role {
                Role::Host => (Some(ticket), limits.invite_wait, close::WAIT_TIMEOUT),
                Role::Helper => (Some(ticket), limits.pairing_grace, close::NO_HOST),
            },
            // A surplus helper waits and leaves exactly like one whose host
            // never comes, so that it learns nothing about the session.
            Join::Busy => (None, limits.pairing_grace, close::NO_HOST),
        };
        slot = ticket.map(|ticket| SlotGuard {
            shared: Arc::clone(&self.shared),
            session,
            ticket,
        });

        let waiting_since = Instant::now();
        let mut deadline = pin!(sleep(wait));
        let mut may_be_paired = true;
        let outcome = loop {
            tokio::select! {
                biased;
                arrived = &mut partner, if may_be_paired => match arrived {
                    Ok(other) => break Ok(other),
                    Err(_) => may_be_paired = false,
                },
                () = &mut deadline => {
                    let expired = ticket
                        .is_none_or(|t| lock(&self.shared.table).expire(session, t));
                    // A slot that is no longer waiting has been paired, and the
                    // partner's socket is at most a moment away.
                    if !expired
                        && may_be_paired
                        && let Ok(other) = (&mut partner).await
                    {
                        break Ok(other);
                    }
                    break Err(expiry_code);
                }
                message = conn.ws.next() => match message {
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    // Nothing may be sent before `PAIRED`, and nothing is kept.
                    Some(Ok(Message::Binary(_) | Message::Text(_))) => break Err(UNSUPPORTED_DATA),
                    Some(Err(Error::Capacity(_))) => break Err(MESSAGE_TOO_BIG),
                    _ => break Err(NORMAL),
                },
            }
        };
        match outcome {
            Ok(other) => self.copy(conn, other, session, slot).await,
            Err(code) => {
                drop(slot);
                debug!(
                    session = %prefix(session),
                    ?role,
                    code,
                    seconds = waiting_since.elapsed().as_secs(),
                    "stopped waiting"
                );
                // A partner may have arrived while this side was failing. After
                // `close`, a later one gets its socket back and closes it itself.
                partner.close();
                if let Ok(other) = partner.try_recv() {
                    finish(other, NORMAL).await;
                }
                finish(conn, code).await;
            }
        }
    }

    /// Runs a paired session to its end and closes both sides.
    async fn copy(
        &self,
        mut first: Conn,
        mut second: Conn,
        session: SessionId,
        slot: Option<SlotGuard>,
    ) {
        let limits = self.shared.limits;
        let started = Instant::now();
        let copied = AtomicU64::new(0);
        let over_by = OnceLock::new();
        let pumping = async {
            let announced = timeout(limits.forward_send_timeout, async {
                tokio::join!(
                    first.ws.send(Message::text(PAIRED)),
                    second.ws.send(Message::text(PAIRED))
                )
            })
            .await;
            if !matches!(announced, Ok((Ok(()), Ok(())))) {
                return NORMAL;
            }
            // The directions run independently: a slow reader holds back only
            // what is addressed to it, one message at a time.
            let (first_sink, first_stream) = (&mut first.ws).split();
            let (second_sink, second_stream) = (&mut second.ws).split();
            tokio::select! {
                code = forward(first_stream, second_sink, &copied, limits, &over_by) => code,
                code = forward(second_stream, first_sink, &copied, limits, &over_by) => code,
            }
        };
        let code = timeout(limits.max_session, pumping)
            .await
            .unwrap_or(close::SESSION_LIMIT);
        info!(
            session = %prefix(session),
            bytes = copied.load(Ordering::Relaxed),
            seconds = started.elapsed().as_secs(),
            code,
            "session ended"
        );
        // The session ID is free again before either side learns of the end.
        drop(slot);
        let over_by = *over_by.get_or_init(|| Instant::now() + CLOSE_TIMEOUT);
        tokio::join!(
            finish_by(first, code, over_by),
            finish_by(second, code, over_by)
        );
    }
}

/// Copies binary messages until the session must end, and says with which code.
///
/// While a send is blocked `from` is not read, so its peer leaving goes
/// unnoticed: every send is therefore bounded.
///
/// If a send fails, the peer it was for has left, and what it said last may
/// still be on its way in the other direction, which ends by itself after that.
/// So this one waits, for as long as the end may take in all, which it notes in
/// `over_by`. It goes on taking what `from` sends, and drops it: `from` may read
/// nothing while it is held up in a write.
async fn forward<R, W>(
    mut from: R,
    mut to: W,
    copied: &AtomicU64,
    limits: RelayLimits,
    over_by: &OnceLock<Instant>,
) -> u16
where
    R: Stream<Item = Result<Message, Error>> + Unpin,
    W: Sink<Message> + Unpin,
{
    while let Some(message) = from.next().await {
        match message {
            Ok(Message::Binary(payload)) => {
                let length = payload.len() as u64;
                let within = copied.try_update(Ordering::Relaxed, Ordering::Relaxed, |sum| {
                    sum.checked_add(length)
                        .filter(|sum| *sum <= limits.max_bytes)
                });
                if within.is_err() {
                    return close::SESSION_LIMIT;
                }
                let sending = to.send(Message::Binary(payload));
                let sent = timeout(limits.forward_send_timeout, sending).await;
                match sent {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => {
                        let over_by = *over_by.get_or_init(|| Instant::now() + CLOSE_TIMEOUT);
                        let _ = timeout_at(over_by, discard(from)).await;
                        break;
                    }
                    // It is there and takes nothing: nobody waits for more of it.
                    Err(_) => break,
                }
            }
            Ok(Message::Ping(_) | Message::Pong(_)) => {}
            Ok(Message::Text(_)) => return UNSUPPORTED_DATA,
            Err(Error::Capacity(_)) => return MESSAGE_TOO_BIG,
            Ok(Message::Close(_) | Message::Frame(_)) | Err(_) => break,
        }
    }
    NORMAL
}

/// Takes what a peer still sends and drops it unseen, one message at a time,
/// until it sends no more.
async fn discard(mut from: impl Stream<Item = Result<Message, Error>> + Unpin) {
    while let Some(Ok(_)) = from.next().await {}
}

/// Ends a connection that has not been told of its end yet.
async fn finish(conn: Conn, code: u16) {
    finish_by(conn, code, Instant::now() + CLOSE_TIMEOUT).await;
}

/// Closes with `code` and no reason text: a stranger is told nothing more.
///
/// A peer that is held up in a write may read nothing before it is through, not
/// even the close. So what it still sends is taken from the start and dropped:
/// there is nobody left to get it. Of a peer that broke the protocol nothing more
/// can be read, and it may learn of the end late.
async fn finish_by(mut conn: Conn, code: u16, over_by: Instant) {
    let frame = CloseFrame {
        code: code.into(),
        reason: Utf8Bytes::from_static(""),
    };
    let (mut sink, stream) = (&mut conn.ws).split();
    let closing = async {
        tokio::join!(
            // Fails if the peer closed first; reading completes its handshake.
            sink.send(Message::Close(Some(frame))),
            discard(stream),
        )
    };
    let _ = timeout_at(over_by, closing).await;
}

/// The token of the one well-formed `Authorization: Bearer` header.
pub(crate) fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(AUTHORIZATION).iter();
    let value = values.next()?;
    if values.next().is_some() || value.len() > BEARER.len() + MAX_ACCESS_TOKEN_LEN {
        return None;
    }
    value.to_str().ok()?.strip_prefix(BEARER)
}

/// As much of a session ID as logs may hold.
fn prefix(session: SessionId) -> String {
    session.to_string().chars().take(8).collect()
}

/// A relay listening on a TCP port.
pub struct Relay {
    listener: TcpListener,
    local_addr: SocketAddr,
    core: RelayCore,
}

impl Relay {
    /// Listens on `addr`. Port 0 picks a free port.
    pub async fn bind(
        addr: SocketAddr,
        admission: Arc<dyn Admission>,
        limits: RelayLimits,
    ) -> io::Result<Relay> {
        let listener = TcpListener::bind(addr).await?;
        Ok(Relay {
            local_addr: listener.local_addr()?,
            listener,
            core: RelayCore::new(admission, limits),
        })
    }

    /// The address actually listened on.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// The state behind this listener.
    pub fn core(&self) -> RelayCore {
        self.core.clone()
    }

    /// Serves connections until `shutdown` completes, then drops them all.
    pub async fn run(self, shutdown: impl Future<Output = ()>) -> io::Result<()> {
        say_if_not_probed(probing_can_be_set(self.local_addr));
        serve_each(&self.core, || self.accept(), shutdown).await;
        Ok(())
    }

    /// The next connection, set up, with the address it comes from; `None` for
    /// one that cannot be set up and is dropped. Nothing is lost if this is
    /// dropped while it waits.
    async fn accept(&self) -> io::Result<Option<(TcpStream, IpAddr)>> {
        let (stream, peer) = self.listener.accept().await?;
        let prepared = prepare(&stream);
        Ok(usable(prepared).then(|| (stream, peer.ip())))
    }
}

/// Serves what `accept` gives until `shutdown` completes, then drops it all. One
/// `accept` that fails ends neither the relay nor the connections there are.
async fn serve_each<S, A>(
    core: &RelayCore,
    mut accept: impl FnMut() -> A,
    shutdown: impl Future<Output = ()>,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    A: Future<Output = io::Result<Option<(S, IpAddr)>>>,
{
    let mut shutdown = pin!(shutdown);
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            Some(_) = connections.join_next() => {}
            accepted = accept() => match accepted {
                Ok(None) => {}
                Ok(Some((stream, peer))) => {
                    let core = core.clone();
                    connections.spawn(async move { core.serve(stream, peer).await });
                }
                Err(error) => {
                    warn!(%error, "accept failed");
                    sleep(ACCEPT_RETRY).await;
                }
            },
        }
    }
    connections.shutdown().await;
}

/// Whether a connection can be served after it was set up with this result. One
/// that cannot is not dropped in silence.
fn usable(prepared: io::Result<()>) -> bool {
    match prepared {
        Ok(()) => true,
        Err(error) => {
            warn!(%error, "connection dropped: its options cannot be set");
            false
        }
    }
}

/// Sets up a connection that was accepted. Keystrokes must not wait for a full
/// packet; and the system probes a silent peer as the two sides do, so that one
/// whose network died without a word does not keep its place, which its host
/// needs when it comes back, until the time limit of the wait or the session.
///
/// Both make a relay better and neither is needed to be one: a system that does
/// not have an option goes on without it, or its relay would refuse everybody.
fn prepare(stream: &TcpStream) -> io::Result<()> {
    if_there_is_one(stream.set_nodelay(true))?;
    if_there_is_one(have_probed(&SockRef::from(stream)))
}

/// Has the system probe the peer of this socket while it is silent.
fn have_probed(socket: &socket2::Socket) -> io::Result<()> {
    let keepalive = TcpKeepalive::new()
        .with_time(KEEPALIVE_INTERVAL)
        .with_interval(KEEPALIVE_INTERVAL)
        .with_retries(u32::try_from(KEEPALIVE_MAX).unwrap_or(u32::MAX));
    socket.set_tcp_keepalive(&keepalive)
}

/// Tries that on a socket of its own, of the kind that `addr` is listened on. The
/// listening one would hand the option on to what it accepts.
fn probing_can_be_set(addr: SocketAddr) -> io::Result<()> {
    let socket =
        socket2::Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    have_probed(&socket)
}

/// Says, once for the relay and not for every connection, that this system does
/// not probe silent peers. Any other failure shows where a connection has it.
fn say_if_not_probed(set: io::Result<()>) {
    if let Err(error) = set
        && is_no_such_option(&error)
    {
        warn!(
            %error,
            "this system cannot probe silent peers: one whose network died keeps its place until \
             a time limit ends it"
        );
    }
}

/// The result of setting an option, but not of one that this system lacks.
fn if_there_is_one(set: io::Result<()>) -> io::Result<()> {
    match set {
        Err(error) if is_no_such_option(&error) => Ok(()),
        set => set,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admission::OpenAdmission;
    use reach_proto::relay::relay_path;
    use tokio::io::duplex;
    use tokio::time::advance;
    use tokio_tungstenite::client_async;
    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id};
    use tracing::{Metadata, Subscriber};

    #[tokio::test]
    async fn a_silent_peer_is_probed() {
        let address = "127.0.0.1:0".parse().unwrap();
        let relay = Relay::bind(address, Arc::new(OpenAdmission), RelayLimits::default())
            .await
            .unwrap();
        let near = TcpStream::connect(relay.local_addr());
        let (_near, accepted) = tokio::join!(near, relay.accept());
        let (stream, _) = accepted.unwrap().unwrap();
        assert!(stream.nodelay().unwrap());
        let socket = SockRef::from(&stream);
        assert!(socket.keepalive().unwrap());
        assert_eq!(
            usize::try_from(socket.tcp_keepalive_retries().unwrap()).unwrap(),
            KEEPALIVE_MAX
        );
    }

    /// The code of this system for an option it does not have, as the system
    /// gives it.
    fn no_such_option() -> io::Error {
        let code = if cfg!(windows) {
            10042
        } else if cfg!(any(target_os = "linux", target_os = "android")) {
            92
        } else {
            42
        };
        io::Error::from_raw_os_error(code)
    }

    #[test]
    fn an_option_that_the_system_lacks_refuses_nobody() {
        assert!(if_there_is_one(Ok(())).is_ok());
        assert!(if_there_is_one(Err(no_such_option())).is_ok());
        assert!(if_there_is_one(Err(io::ErrorKind::Unsupported.into())).is_ok());
        for kind in [
            io::ErrorKind::InvalidInput,
            io::ErrorKind::NotConnected,
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::Other,
        ] {
            assert!(if_there_is_one(Err(kind.into())).is_err(), "{kind}");
        }
    }

    #[test]
    fn a_system_that_cannot_probe_is_named_once_at_the_start() {
        let said = |set: io::Result<()>| {
            let captured = Captured::default();
            tracing::subscriber::with_default(captured.clone(), || say_if_not_probed(set));
            lock(&captured.0).clone()
        };
        let line = said(Err(no_such_option()));
        assert_eq!(line.matches("cannot probe silent peers").count(), 1);
        assert_eq!(said(Ok(())), "");
        // Not this one's to say.
        assert_eq!(said(Err(io::ErrorKind::PermissionDenied.into())), "");
        // The systems this is tested on can.
        assert!(probing_can_be_set(SocketAddr::from(([127, 0, 0, 1], 0))).is_ok());
    }

    /// A connection has nothing to say of it.
    #[test]
    fn a_connection_on_a_system_that_cannot_probe_says_nothing() {
        let captured = Captured::default();
        tracing::subscriber::with_default(captured.clone(), || {
            assert!(usable(if_there_is_one(Err(no_such_option()))));
        });
        assert_eq!(*lock(&captured.0), "");
    }

    /// Collects the lines of this crate.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<String>>);

    struct Line<'a>(&'a mut String);

    impl Visit for Line<'_> {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            use std::fmt::Write as _;
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }

    impl Subscriber for Captured {
        fn enabled(&self, metadata: &Metadata<'_>) -> bool {
            metadata.target().starts_with("reach_")
        }

        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }

        fn record(&self, _: &Id, _: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _: &Id, _: &Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            event.record(&mut Line(&mut lock(&self.0)));
        }

        fn enter(&self, _: &Id) {}

        fn exit(&self, _: &Id) {}
    }

    /// No system fails here when it is asked to, so the result is handed in.
    #[test]
    fn a_connection_that_cannot_be_set_up_is_dropped_with_a_line() {
        let captured = Captured::default();
        tracing::subscriber::with_default(captured.clone(), || {
            assert!(usable(Ok(())));
            assert_eq!(*lock(&captured.0), "");
            assert!(!usable(Err(io::Error::other("no such luck"))));
        });
        let line = lock(&captured.0).clone();
        assert!(line.contains("connection dropped"), "{line}");
        assert!(line.contains("no such luck"), "{line}");
    }

    /// No system fails to accept when it is asked to, so what comes is handed in:
    /// a failure is followed by a pause, a connection that was dropped is not, and
    /// the next one is served.
    #[tokio::test(start_paused = true)]
    async fn a_failed_accept_does_not_end_the_relay() {
        let core = RelayCore::new(Arc::new(OpenAdmission), RelayLimits::default());
        let peer = IpAddr::from([192, 0, 2, 1]);
        let (ours, theirs) = duplex(4096);
        let mut coming = vec![
            Ok(Some((theirs, peer))),
            Ok(None),
            Err(io::Error::other("no such luck")),
        ];
        let (began, mut asked) = (Instant::now(), Vec::new());
        let accept = || {
            asked.push(began.elapsed());
            let next = coming.pop();
            async move {
                match next {
                    Some(next) => next,
                    None => std::future::pending().await,
                }
            }
        };
        let (stop, stopped) = oneshot::channel::<()>();
        let captured = Captured::default();
        let _capturing = tracing::subscriber::set_default(captured.clone());
        let url = format!(
            "ws://relay.test{}",
            relay_path(&SessionId::from_bytes([1; 16]), Role::Host)
        );
        let visiting = async {
            let (host, _) = client_async(url, ours).await.unwrap();
            assert_eq!(core.usage().connections, 1);
            stop.send(()).unwrap();
            host
        };
        let serving = serve_each(&core, accept, async { stopped.await.unwrap() });
        let both = async { tokio::join!(serving, visiting) };
        let ((), _host) = timeout(CONNECT_TIMEOUT, both).await.expect("it is served");
        assert_eq!(core.usage().connections, 0, "dropped at the end");
        assert_eq!(asked[..3], [Duration::ZERO, ACCEPT_RETRY, ACCEPT_RETRY]);
        let said = lock(&captured.0).clone();
        assert_eq!(said.matches("accept failed").count(), 1, "{said}");
        assert!(said.contains("no such luck"), "{said}");
    }

    /// The waiter's deadline passes after the partner has joined the table but
    /// before its socket has arrived. No schedule reaches that moment reliably,
    /// so the partner's two steps are taken here by hand.
    #[tokio::test(start_paused = true)]
    async fn a_deadline_between_join_and_hand_over_still_pairs() {
        let core = RelayCore::new(Arc::new(OpenAdmission), RelayLimits::default());
        let peer = IpAddr::from([192, 0, 2, 1]);
        let session = SessionId::from_bytes([1; 16]);

        let (ours, theirs) = duplex(4096);
        let serving = core.clone();
        tokio::spawn(async move { serving.serve(theirs, peer).await });
        let url = format!("ws://relay.test{}", relay_path(&session, Role::Host));
        let (mut host, _) = client_async(url, ours).await.unwrap();
        tokio::task::yield_now().await;

        let (unused, _) = oneshot::channel();
        let Join::Pair { waiter, .. } =
            lock(&core.shared.table).join(session, Role::Helper, unused)
        else {
            panic!("the host is not waiting");
        };
        advance(core.shared.limits.invite_wait).await;
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }

        let (ours, theirs) = duplex(4096);
        let theirs: Box<dyn Io> = Box::new(theirs);
        let partner = Conn {
            _place: AddressPermit::acquire(&core.shared, peer).unwrap(),
            _connection: ConnectionPermit::acquire(&core.shared).unwrap(),
            ws: WebSocketStream::from_raw_socket(theirs, Side::Server, None).await,
        };
        assert!(waiter.send(partner).is_ok(), "the waiter gave up");
        let mut helper = WebSocketStream::from_raw_socket(ours, Side::Client, None).await;

        for ws in [&mut host, &mut helper] {
            let message = ws.next().await.unwrap().unwrap();
            assert_eq!(message, Message::text(PAIRED));
        }
    }

    #[test]
    fn an_authorization_header_is_read_up_to_the_longest_token_and_no_longer() {
        let read = |token: &str| {
            let mut headers = HeaderMap::new();
            let value = format!("{BEARER}{token}").parse().unwrap();
            headers.insert(AUTHORIZATION, value);
            bearer_token(&headers).map(str::len)
        };
        assert_eq!(read("short"), Some(5));
        let longest = "t".repeat(MAX_ACCESS_TOKEN_LEN);
        assert_eq!(read(&longest), Some(MAX_ACCESS_TOKEN_LEN));
        assert_eq!(read(&format!("{longest}t")), None);
    }

    #[test]
    fn logs_name_a_session_by_its_first_eight_characters_only() {
        let session = SessionId::from_bytes([0xa7; 16]);
        let whole = session.to_string();
        assert!(whole.len() > 8);
        assert_eq!(prefix(session), whole[..8]);
    }
}
