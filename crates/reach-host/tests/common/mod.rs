//! A raw SSH client that behaves as a helper has to, shared by the host core's
//! component tests and its crate-internal tests.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    dead_code
)]

use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use reach_proto::code::VerificationCode;
use reach_proto::exec::AuthPassword;
use reach_proto::ids::{HostKeyFingerprint, OneTimeSecret};
use russh::client::{self, AuthResult};
use russh::keys::key::safe_rng;
use russh::keys::{Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg};
use russh::{Channel, ChannelMsg, Preferred, kex};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::timeout;

/// Longest a test waits for anything before it counts as hung.
pub const PATIENCE: Duration = Duration::from_secs(60);

pub const CODE: &str = "483921";

/// Says which process it is and then writes without end.
pub const FLOOD: &str = if cfg!(windows) {
    "[Console]::Out.WriteLine(\"pid:$PID\")\n[Console]::Out.Flush()\n$o = [Console]::OpenStandardOutput()\n$b = New-Object byte[] 65536\nwhile ($true) { $o.Write($b,0,$b.Length) }\n"
} else {
    "echo pid:$$\nexec cat /dev/zero\n"
};

/// Long enough, with a channel left unread, for its window to run out.
pub const STALL: Duration = Duration::from_secs(2);
pub const USER: &str = "anna@laptop";

pub fn code() -> VerificationCode {
    CODE.parse().unwrap()
}

/// Accepts the host key only if it is the one of the invite.
pub struct Pinned(pub HostKeyFingerprint);

impl client::Handler for Pinned {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        Ok(key.fingerprint(HashAlg::Sha256).sha256() == Some(self.0.0))
    }
}

pub type Client = client::Handle<Pinned>;

fn client_config(window: Option<u32>) -> Arc<client::Config> {
    const KEX: &[kex::Name] = &[
        kex::MLKEM768X25519_SHA256,
        kex::EXTENSION_SUPPORT_AS_CLIENT,
        kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
    ];
    let mut config = client::Config::default();
    config.preferred = Preferred {
        kex: Cow::Borrowed(KEX),
        ..Preferred::DEFAULT
    };
    // A test may leave a channel unread; its window, not this queue, is then
    // what holds the host back, and the client goes on reading the rest.
    config.channel_buffer_size = 100_000;
    if let Some(window) = window {
        config.window_size = window;
    }
    Arc::new(config)
}

/// The SSH handshake, without authentication.
pub async fn handshake<S>(stream: S, host_key: HostKeyFingerprint) -> Result<Client, russh::Error>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    client::connect_stream(client_config(None), stream, Pinned(host_key)).await
}

/// As [`handshake`], with channels that advertise a window of `window` bytes.
pub async fn handshake_with_window<S>(
    stream: S,
    host_key: HostKeyFingerprint,
    window: u32,
) -> Result<Client, russh::Error>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    client::connect_stream(client_config(Some(window)), stream, Pinned(host_key)).await
}

/// Both authentication steps. Whether the host let the helper in.
pub async fn sign_in(client: &mut Client, secret: [u8; 32]) -> bool {
    let key = PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap();
    let key = PrivateKeyWithHashAlg::new(Arc::new(key), None);
    let Ok(AuthResult::Failure {
        partial_success: true,
        ..
    }) = client.authenticate_publickey(USER, key).await
    else {
        return false;
    };
    let password = AuthPassword {
        secret: OneTimeSecret::from_bytes(secret),
        code: code(),
    }
    .encode()
    .to_string();
    client
        .authenticate_password(USER, password)
        .await
        .is_ok_and(|result| result.success())
}

/// The text for the native shell of this system.
pub fn native<'a>(unix: &'a str, powershell: &'a str) -> &'a str {
    if cfg!(windows) { powershell } else { unix }
}

pub fn header(seq: u64, timeout_secs: u32) -> String {
    format!(r#"{{"seq":{seq},"shell":null,"timeout_secs":{timeout_secs}}}"#)
}

pub fn header_for(seq: u64, shell: &str, timeout_secs: u32) -> String {
    format!(r#"{{"seq":{seq},"shell":"{shell}","timeout_secs":{timeout_secs}}}"#)
}

/// Everything the host said on one channel.
#[derive(Default, Debug)]
pub struct Reply {
    /// The answer to the exec request.
    pub accepted: Option<bool>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit: Option<u32>,
    pub eof: bool,
    pub closed: bool,
}

impl Reply {
    pub fn take(&mut self, message: ChannelMsg) {
        match message {
            ChannelMsg::Success => self.accepted = Some(true),
            ChannelMsg::Failure => self.accepted = Some(false),
            ChannelMsg::Data { data } => {
                assert!(self.exit.is_none(), "output after the exit status");
                self.stdout.extend_from_slice(&data);
            }
            ChannelMsg::ExtendedData { data, ext } => {
                assert_eq!(ext, 1, "only standard error is extended data");
                assert!(self.exit.is_none(), "output after the exit status");
                self.stderr.extend_from_slice(&data);
            }
            ChannelMsg::ExitStatus { exit_status } => self.exit = Some(exit_status),
            ChannelMsg::Eof => self.eof = true,
            ChannelMsg::Close => self.closed = true,
            _ => {}
        }
    }
}

/// Reads a channel until the host closes it.
pub async fn collect(channel: &mut Channel<client::Msg>) -> Reply {
    let mut reply = Reply::default();
    timeout(PATIENCE, async {
        while let Some(message) = channel.wait().await {
            reply.take(message);
        }
    })
    .await
    .expect("the host closes the channel");
    reply
}

/// Opens a channel and sends a whole command on it.
pub async fn start(client: &Client, header: &str, text: &[u8]) -> Channel<client::Msg> {
    let channel = timeout(PATIENCE, client.channel_open_session())
        .await
        .expect("the channel open is answered")
        .expect("a channel");
    channel.exec(true, header).await.unwrap();
    // The host may have closed the channel already; the reply tells.
    let _ = channel.data(text).await;
    let _ = channel.eof().await;
    channel
}

/// One command from the first byte to the close of its channel.
pub async fn run(client: &Client, header: &str, text: &[u8]) -> Reply {
    let mut channel = start(client, header, text).await;
    collect(&mut channel).await
}
