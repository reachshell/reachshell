//! A host that is hostile: it lets the helper in, and what it answers is up to
//! the test.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Poll};

use reach_client::{ActiveSession, DeviceKey, open};
use reach_proto::ids::{HostKeyFingerprint, OneTimeSecret, RelayUrl};
use reach_proto::invite::Invite;
use reach_proto::relay::Role;
use russh::keys::key::safe_rng;
use russh::keys::{Algorithm, HashAlg, PrivateKey, PublicKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId, Disconnect, MethodKind, MethodSet, Sig};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;

use crate::rig::{LABEL, start_relay, within};

/// A request as a host of the attacker's own gets it. What is answered is up to
/// the test.
pub struct Asked {
    handle: server::Handle,
    channel: ChannelId,
    /// The header of the request.
    pub header: serde_json::Value,
    data: mpsc::UnboundedReceiver<Vec<u8>>,
    line: Arc<Line>,
}

/// What the host does with the connection as a whole.
#[derive(Default)]
struct Line {
    deaf: AtomicBool,
    /// Bytes the connection has taken from the host.
    sent: Arc<AtomicUsize>,
}

impl Asked {
    /// From now on the host reads nothing more of the connection.
    pub fn stop_reading(&self) {
        self.line.deaf.store(true, Ordering::SeqCst);
    }

    /// Counts the bytes that the connection has taken from this host.
    pub fn sent(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.line.sent)
    }

    /// Sends `bytes` on the channel whatever window the helper gave it. russh
    /// keeps to the window with data, so these are signals with a long message,
    /// on which there is no window.
    pub async fn flood(&self, bytes: usize) {
        const PIECE: usize = 128 * 1024;
        for _ in 0..bytes.div_ceil(PIECE) {
            let message = "x".repeat(PIECE);
            let (channel, none) = (self.channel, String::new());
            let sent = self
                .handle
                .exit_signal_request(channel, Sig::TERM, false, message, none);
            if sent.await.is_err() {
                return;
            }
        }
    }

    pub async fn say(&self, bytes: impl Into<Vec<u8>>) {
        let _ = self.handle.data(self.channel, bytes.into()).await;
    }

    /// Says something on standard error.
    pub async fn complain(&self, line: &str) {
        let line = line.to_owned();
        let _ = self.handle.extended_data(self.channel, 1, line).await;
    }

    /// Reads this many bytes of the helper's.
    pub async fn read(&mut self, count: usize) -> Vec<u8> {
        let mut read = Vec::new();
        while read.len() < count {
            read.extend(self.data.recv().await.expect("the helper is there"));
        }
        read
    }

    /// Ends the channel with this exit status.
    pub async fn end(&self, status: u32) {
        let _ = self.handle.exit_status_request(self.channel, status).await;
        let _ = self.handle.eof(self.channel).await;
        let _ = self.handle.close(self.channel).await;
    }

    /// Ends the session, as a host does whose person disconnects.
    pub async fn disconnect(&self) {
        let (bye, none) = (Disconnect::ByApplication, String::new());
        let _ = self.handle.disconnect(bye, none.clone(), none).await;
    }
}

type Play = Box<dyn Fn(Asked) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

/// The stream of the host, which can stop reading it and go on writing.
struct Ears<S> {
    inner: S,
    line: Arc<Line>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Ears<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.line.deaf.load(Ordering::SeqCst) {
            // For good, so nobody has to be woken.
            return Poll::Pending;
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Ears<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let taken = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(bytes)) = taken {
            self.line.sent.fetch_add(bytes, Ordering::SeqCst);
        }
        taken
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// An SSH server that lets the helper in and has each request played.
struct Hostile {
    play: Play,
    line: Arc<Line>,
    channels: HashMap<ChannelId, mpsc::UnboundedSender<Vec<u8>>>,
}

impl server::Handler for Hostile {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        _: &str,
        _: server::VerifiedPublicKey<'_>,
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
        _: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        header: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        let (tell, data) = mpsc::unbounded_channel();
        self.channels.insert(channel, tell);
        tokio::spawn((self.play)(Asked {
            handle: session.handle(),
            channel,
            header: serde_json::from_slice(header).unwrap(),
            data,
            line: Arc::clone(&self.line),
        }));
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(asked) = self.channels.get(&channel) {
            let _ = asked.send(data.to_vec());
        }
        Ok(())
    }
}

/// An honest helper's session, through the relay, with a host that is hostile: it
/// has the key its invite names, approves at once and answers every request as
/// `play` does. With it the directory of the helper's key and logs.
pub async fn with_hostile_host<F>(
    play: impl Fn(Asked) -> F + Send + 'static,
) -> (ActiveSession, TempDir)
where
    F: Future<Output = ()> + Send + 'static,
{
    let dir = tempfile::tempdir().unwrap();
    let key = PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap();
    let fingerprint = PublicKey::from(&key).fingerprint(HashAlg::Sha256);
    let invite = Invite {
        relay: RelayUrl::parse(&start_relay(None).await).unwrap(),
        access_token: None,
        session_id: "000102030405060708090a0b0c0d0eff".parse().unwrap(),
        host_key: HostKeyFingerprint(fingerprint.sha256().unwrap()),
        secret: OneTimeSecret::from_bytes([7; 32]),
    };
    let at_relay = |role| reach_tunnel::connect(&invite.relay, None, &invite.session_id, role);
    let (host, helper) = within("pairing", async {
        tokio::join!(at_relay(Role::Host), at_relay(Role::Helper))
    })
    .await;
    let host = host.unwrap();
    tokio::spawn(async move {
        let line = Arc::new(Line::default());
        let handler = Hostile {
            play: Box::new(move |asked| Box::pin(play(asked))),
            line: Arc::clone(&line),
            channels: HashMap::new(),
        };
        let mut config = reach_host::server_config(key);
        // It is the helper that has to notice.
        let limits = Arc::get_mut(&mut config).unwrap();
        limits.inactivity_timeout = None;
        limits.keepalive_interval = None;
        let host = Ears { inner: host, line };
        if let Ok(session) = server::run_stream(config, host, handler).await {
            let _ = session.await;
        }
    });
    let device = DeviceKey::load_or_create(&dir.path().join("device_key")).unwrap();
    let signing_in = open(helper.unwrap(), &invite, &device, LABEL);
    let pending = within("the sign-in", signing_in).await.unwrap();
    let logs = dir.path().join("helper");
    let session = within("approval", pending.approved(&logs)).await.unwrap();
    (session, dir)
}
