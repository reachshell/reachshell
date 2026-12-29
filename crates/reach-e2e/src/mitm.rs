//! A relay that is hostile. It speaks the relay protocol to host and helper and
//! leaves it to the test what each side is given: the other side's bytes,
//! altered ones, recorded ones, none, or a server of its own.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use reach_proto::relay::{PAIRED, Role, parse_relay_path};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, Semaphore, mpsc, watch};
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

use crate::rig::within;

/// Which way bytes go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    ToHost,
    ToHelper,
}

/// One connection to the hostile relay, message by message.
pub struct Leg {
    incoming: mpsc::Receiver<Vec<u8>>,
    outgoing: mpsc::Sender<Message>,
}

impl Leg {
    /// Tells this side that it is paired, as a relay does.
    pub async fn pair(&self) {
        let _ = self.outgoing.send(Message::text(PAIRED)).await;
    }

    /// Hands bytes to this side.
    pub async fn send(&self, bytes: Vec<u8>) {
        let _ = self.outgoing.send(Message::binary(bytes)).await;
    }

    /// The next message of this side; `None` once it has left.
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        self.incoming.recv().await
    }

    /// This side as a byte stream, for a server of the attacker's own.
    pub fn into_stream(mut self) -> DuplexStream {
        let (near, far) = tokio::io::duplex(64 * 1024);
        let (mut read, mut write) = tokio::io::split(far);
        tokio::spawn(async move {
            while let Some(bytes) = self.incoming.recv().await {
                if write.write_all(&bytes).await.is_err() {
                    break;
                }
            }
            // The side has left: the server sees the end.
            let _ = write.shutdown().await;
        });
        let outgoing = self.outgoing;
        tokio::spawn(async move {
            let mut buffer = vec![0; 16 * 1024];
            while let Ok(read @ 1..) = read.read(&mut buffer).await {
                let message = Message::binary(buffer[..read].to_vec());
                if outgoing.send(message).await.is_err() {
                    break;
                }
            }
        });
        near
    }
}

/// The hostile relay.
pub struct Mitm {
    pub url: String,
    hosts: mpsc::Receiver<Leg>,
    helpers: mpsc::Receiver<Leg>,
}

impl Mitm {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let (host, hosts) = mpsc::channel(16);
        let (helper, helpers) = mpsc::channel(16);
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                tokio::spawn(accept(tcp, host.clone(), helper.clone()));
            }
        });
        Self {
            url,
            hosts,
            helpers,
        }
    }

    /// The next connection of the host.
    pub async fn host(&mut self) -> Leg {
        within("the host at the relay", self.hosts.recv())
            .await
            .expect("the relay runs")
    }

    /// The next connection of a helper.
    pub async fn helper(&mut self) -> Leg {
        within("a helper at the relay", self.helpers.recv())
            .await
            .expect("the relay runs")
    }

    /// Pairs the next host and the next helper and copies between them.
    pub async fn wire(&mut self) -> Wire {
        let host = self.host().await;
        let helper = self.helper().await;
        Wire::new(host, helper).await
    }
}

async fn accept(tcp: TcpStream, host: mpsc::Sender<Leg>, helper: mpsc::Sender<Leg>) {
    let mut role = None;
    #[allow(clippy::result_large_err)]
    let callback = |request: &Request, response: Response| {
        role = request
            .uri()
            .path_and_query()
            .and_then(|path| parse_relay_path(path.as_str()).ok())
            .map(|(_, role)| role);
        Ok(response)
    };
    let Ok(ws) = accept_hdr_async(tcp, callback).await else {
        return;
    };
    let (mut sink, mut stream) = ws.split();
    let (received, incoming) = mpsc::channel(64);
    let (outgoing, mut to_send) = mpsc::channel::<Message>(64);
    tokio::spawn(async move {
        while let Some(Ok(message)) = stream.next().await {
            if let Message::Binary(bytes) = message
                && received.send(bytes.to_vec()).await.is_err()
            {
                // Nobody wants them any more; go on reading to see the end.
                continue;
            }
        }
    });
    tokio::spawn(async move {
        while let Some(message) = to_send.recv().await {
            if sink.send(message).await.is_err() {
                return;
            }
        }
        let _ = sink.close().await;
    });
    let leg = Leg { incoming, outgoing };
    let _ = match role {
        Some(Role::Host) => host.send(leg).await,
        Some(Role::Helper) => helper.send(leg).await,
        None => Ok(()),
    };
}

#[derive(Clone, Copy, Default)]
struct Tamper {
    black_hole: bool,
    /// Flip one bit once this many bytes of this direction have passed.
    flip: Option<(Direction, usize)>,
    /// Drop both connections once this many bytes of this direction have
    /// passed.
    cut: Option<(Direction, usize)>,
    /// Bytes of this direction pass only as they are allowed.
    slow: Option<Direction>,
}

/// What went through, in order.
type Recording = Arc<Mutex<Vec<(Direction, Vec<u8>)>>>;

/// A pair that the hostile relay copies, and may stop copying honestly.
pub struct Wire {
    tamper: watch::Sender<Tamper>,
    tasks: [tokio::task::JoinHandle<()>; 2],
    shared: Shared,
}

/// What both directions of a pair have in common.
#[derive(Clone)]
struct Shared {
    recorded: Recording,
    /// The bytes that may pass in a slow direction.
    allowed: Arc<Semaphore>,
    /// A message waits in the slow direction, as what may pass is used up.
    held: Arc<AtomicBool>,
    /// More may pass.
    more: Arc<Notify>,
    /// Both connections are to be dropped.
    cut: Arc<watch::Sender<bool>>,
}

impl Wire {
    pub async fn new(host: Leg, helper: Leg) -> Self {
        host.pair().await;
        helper.pair().await;
        let (tamper, told) = watch::channel(Tamper::default());
        let shared = Shared {
            recorded: Recording::default(),
            allowed: Arc::new(Semaphore::new(0)),
            held: Arc::default(),
            more: Arc::default(),
            cut: Arc::new(watch::channel(false).0),
        };
        let tasks = [
            tokio::spawn(copy(
                helper.incoming,
                host.outgoing,
                Direction::ToHost,
                told.clone(),
                shared.clone(),
            )),
            tokio::spawn(copy(
                host.incoming,
                helper.outgoing,
                Direction::ToHelper,
                told,
                shared.clone(),
            )),
        ];
        Self {
            tamper,
            tasks,
            shared,
        }
    }

    /// From now on everything is taken and nothing handed on, and neither
    /// connection is closed: a network that has vanished.
    pub fn black_hole(&self) {
        self.tamper.send_modify(|tamper| tamper.black_hole = true);
    }

    /// Flips one bit of the byte that comes `after` further bytes in
    /// `direction`.
    pub fn flip(&self, direction: Direction, after: usize) {
        self.tamper
            .send_modify(|tamper| tamper.flip = Some((direction, after)));
    }

    /// Lets `after` further bytes pass in `direction`, to the byte, and then
    /// drops both connections.
    pub fn cut_after(&self, direction: Direction, after: usize) {
        self.tamper
            .send_modify(|tamper| tamper.cut = Some((direction, after)));
    }

    /// From now on only what [`allow`](Self::allow) lets through passes in
    /// `direction`: a link as slow as the test makes it.
    pub fn slow(&self, direction: Direction) {
        self.tamper
            .send_modify(|tamper| tamper.slow = Some(direction));
    }

    /// Lets this many bytes pass in the slow direction; what is left of an
    /// earlier allowance lapses. A message goes as one, once there is room for
    /// all of it.
    pub fn allow(&self, bytes: usize) {
        let allowed = &self.shared.allowed;
        self.shared.held.store(false, Ordering::Relaxed);
        allowed.add_permits(bytes.saturating_sub(allowed.available_permits()));
        self.shared.more.notify_one();
    }

    /// Whether the slow direction has used up what it was allowed, with more to
    /// send: nothing more passes before the next [`allow`](Self::allow).
    pub fn is_held(&self) -> bool {
        self.shared.held.load(Ordering::Relaxed)
    }

    /// Drops both connections.
    pub fn cut(self) {
        for task in &self.tasks {
            task.abort();
        }
    }

    /// Both directions, each message in the order in which it came through.
    pub fn transcript(&self) -> Vec<(Direction, Vec<u8>)> {
        self.shared.recorded.lock().unwrap().clone()
    }

    /// Everything that was sent through, as it was sent.
    pub fn recorded(&self, direction: Direction) -> Vec<Vec<u8>> {
        self.shared
            .recorded
            .lock()
            .unwrap()
            .iter()
            .filter(|(way, _)| *way == direction)
            .map(|(_, bytes)| bytes.clone())
            .collect()
    }
}

async fn copy(
    from: mpsc::Receiver<Vec<u8>>,
    to: mpsc::Sender<Message>,
    direction: Direction,
    tamper: watch::Receiver<Tamper>,
    shared: Shared,
) {
    let mut is_cut = shared.cut.subscribe();
    // Either way what this direction holds of the two connections is dropped.
    tokio::select! {
        () = pass(from, to, direction, tamper, &shared) => {}
        _ = is_cut.wait_for(|&cut| cut) => {}
    }
}

/// Bytes of one direction until something happens to them.
#[derive(Default)]
struct Countdown {
    armed: Option<usize>,
}

impl Countdown {
    /// Where in `bytes` it happens, `after` bytes from when it was first asked.
    /// Later it never happens again.
    fn at(&mut self, after: usize, bytes: &[u8]) -> Option<usize> {
        let left = *self.armed.get_or_insert(after);
        if left < bytes.len() {
            self.armed = Some(usize::MAX);
            return Some(left);
        }
        if left != usize::MAX {
            self.armed = Some(left - bytes.len());
        }
        None
    }
}

async fn pass(
    mut from: mpsc::Receiver<Vec<u8>>,
    to: mpsc::Sender<Message>,
    direction: Direction,
    tamper: watch::Receiver<Tamper>,
    shared: &Shared,
) {
    let (mut to_flip, mut to_cut) = (Countdown::default(), Countdown::default());
    while let Some(mut bytes) = from.recv().await {
        shared
            .recorded
            .lock()
            .unwrap()
            .push((direction, bytes.clone()));
        let now = *tamper.borrow();
        if now.black_hole {
            continue;
        }
        if let Some((way, after)) = now.flip
            && way == direction
            && let Some(at) = to_flip.at(after, &bytes)
        {
            bytes[at] ^= 1;
        }
        if now.slow == Some(direction) {
            let room = u32::try_from(bytes.len()).unwrap();
            reach_proto::diag!("link has {room}, room {}", shared.allowed.available_permits());
            while shared.allowed.try_acquire_many(room).map(|p| p.forget()).is_err() {
                shared.held.store(true, Ordering::Relaxed);
                shared.more.notified().await;
            }
            shared.held.store(false, Ordering::Relaxed);
            reach_proto::diag!("link passes {room}, room {}", shared.allowed.available_permits());
        }
        if let Some((way, after)) = now.cut
            && way == direction
            && let Some(at) = to_cut.at(after, &bytes)
        {
            bytes.truncate(at);
            let _ = to.send(Message::binary(bytes)).await;
            shared.cut.send_replace(true);
            return;
        }
        if to.send(Message::binary(bytes)).await.is_err() {
            break;
        }
    }
    // Black holed, the other end learns nothing, not even that one side has
    // given up: dropping `to` would close its connection.
    if tamper.borrow().black_hole {
        std::future::pending::<()>().await;
    }
}
