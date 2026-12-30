//! An SSH client that sends exactly what it is told to, in any order: the one
//! algorithm set the host accepts, and no bookkeeping that would keep it from
//! naming a channel that does not exist or leaving in the middle of anything.
//! It trusts any host key.

use std::collections::HashMap;
use std::io;

use aws_lc_rs::aead::chacha20_poly1305_openssh::{OpeningKey, SealingKey, TAG_LEN};
use aws_lc_rs::agreement::{self, UnparsedPublicKey, X25519};
use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::kem::{Ciphertext, DecapsulationKey, ML_KEM_768};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::rig::within;

const CLIENT_ID: &str = "SSH-2.0-reach_e2e";
const MLKEM_CIPHERTEXT: usize = 1088;

const DISCONNECT: u8 = 1;
const SERVICE_REQUEST: u8 = 5;
const SERVICE_ACCEPT: u8 = 6;
const KEXINIT: u8 = 20;
const NEWKEYS: u8 = 21;
const KEX_HYBRID_INIT: u8 = 30;
const KEX_HYBRID_REPLY: u8 = 31;
const USERAUTH_REQUEST: u8 = 50;
const USERAUTH_FAILURE: u8 = 51;
const USERAUTH_SUCCESS: u8 = 52;
const GLOBAL_REQUEST: u8 = 80;
const REQUEST_SUCCESS: u8 = 81;
const REQUEST_FAILURE: u8 = 82;

/// What the host answered to an authentication step.
#[derive(Debug, PartialEq, Eq)]
pub enum AuthReply {
    Success,
    Failure {
        partial_success: bool,
    },
    /// The host ended the connection instead.
    Closed,
}

/// A connection-layer message of the host. Channel numbers are the client's
/// own.
#[derive(Debug, PartialEq, Eq)]
pub enum SshMessage {
    /// `theirs` is the number the host gave the channel.
    Opened {
        channel: u32,
        theirs: u32,
    },
    OpenRefused(u32),
    Success(u32),
    Failure(u32),
    Data(u32, Vec<u8>),
    Stderr(u32, Vec<u8>),
    ExitStatus(u32, u32),
    Eof(u32),
    Close(u32),
    /// The answer to [`RawSsh::ping`].
    Pong,
    /// The host said goodbye or the stream ended.
    Gone,
    Other(u8),
}

struct Keys {
    seal: SealingKey,
    open: OpeningKey,
}

/// One connection of the raw client.
pub struct RawSsh<S> {
    stream: S,
    sent: u32,
    received: u32,
    keys: Option<Keys>,
    session_id: Vec<u8>,
}

fn string(into: &mut Vec<u8>, bytes: &[u8]) {
    into.extend_from_slice(&u32::try_from(bytes.len()).unwrap().to_be_bytes());
    into.extend_from_slice(bytes);
}

fn number(into: &mut Vec<u8>, value: u32) {
    into.extend_from_slice(&value.to_be_bytes());
}

/// Reads the fields of a payload.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, count: usize) -> &'a [u8] {
        let (taken, rest) = self.0.split_at(count.min(self.0.len()));
        self.0 = rest;
        taken
    }

    fn byte(&mut self) -> u8 {
        self.take(1).first().copied().unwrap_or(0)
    }

    fn number(&mut self) -> u32 {
        self.take(4).try_into().map_or(0, u32::from_be_bytes)
    }

    fn string(&mut self) -> &'a [u8] {
        let length = self.number() as usize;
        self.take(length)
    }
}

fn broken() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl<S: AsyncRead + AsyncWrite + Unpin> RawSsh<S> {
    /// Key exchange up to the first encrypted packet.
    pub async fn handshake(mut stream: S) -> io::Result<Self> {
        stream
            .write_all(format!("{CLIENT_ID}\r\n").as_bytes())
            .await?;
        stream.flush().await?;
        let mut server_id = Vec::new();
        while !server_id.ends_with(b"\n") {
            server_id.push(stream.read_u8().await?);
        }
        let server_id = server_id.trim_ascii_end().to_vec();
        let mut client = Self {
            stream,
            sent: 0,
            received: 0,
            keys: None,
            session_id: Vec::new(),
        };

        let mut init = vec![KEXINIT];
        init.extend_from_slice(&[7; 16]);
        for list in [
            "mlkem768x25519-sha256,kex-strict-c-v00@openssh.com",
            "ssh-ed25519",
            "chacha20-poly1305@openssh.com",
            "chacha20-poly1305@openssh.com",
            "hmac-sha2-256",
            "hmac-sha2-256",
            "none",
            "none",
            "",
            "",
        ] {
            string(&mut init, list.as_bytes());
        }
        init.push(0);
        number(&mut init, 0);
        client.send(&init).await?;
        let server_init = client.expect(KEXINIT).await?;

        let mlkem = DecapsulationKey::generate(&ML_KEM_768).map_err(|_| broken())?;
        let x25519 = agreement::PrivateKey::generate(&X25519).map_err(|_| broken())?;
        let mut ours = mlkem
            .encapsulation_key()
            .and_then(|key| key.key_bytes())
            .map_err(|_| broken())?
            .as_ref()
            .to_vec();
        ours.extend_from_slice(x25519.compute_public_key().map_err(|_| broken())?.as_ref());
        let mut exchange = vec![KEX_HYBRID_INIT];
        string(&mut exchange, &ours);
        client.send(&exchange).await?;

        let reply = client.expect(KEX_HYBRID_REPLY).await?;
        let mut fields = Fields(&reply[1..]);
        let host_key = fields.string();
        let theirs = fields.string();
        if theirs.len() <= MLKEM_CIPHERTEXT {
            return Err(broken());
        }
        let (ciphertext, point) = theirs.split_at(MLKEM_CIPHERTEXT);
        let post_quantum = mlkem
            .decapsulate(Ciphertext::from(ciphertext))
            .map_err(|_| broken())?;
        let classical = agreement::agree(
            &x25519,
            UnparsedPublicKey::new(&X25519, point),
            broken(),
            |secret| Ok(secret.to_vec()),
        )?;
        let mut both = post_quantum.as_ref().to_vec();
        both.extend(classical);
        let mut shared = Vec::new();
        string(&mut shared, digest(&SHA256, &both).as_ref());

        let mut transcript = Vec::new();
        string(&mut transcript, CLIENT_ID.as_bytes());
        string(&mut transcript, &server_id);
        string(&mut transcript, &init);
        string(&mut transcript, &server_init);
        string(&mut transcript, host_key);
        string(&mut transcript, &ours);
        string(&mut transcript, theirs);
        transcript.extend_from_slice(&shared);
        let hash = digest(&SHA256, &transcript).as_ref().to_vec();

        client.send(&[NEWKEYS]).await?;
        client.expect(NEWKEYS).await?;
        let key = |letter: u8| {
            let mut input = shared.clone();
            input.extend_from_slice(&hash);
            input.push(letter);
            input.extend_from_slice(&hash);
            let mut key = digest(&SHA256, &input).as_ref().to_vec();
            let mut input = shared.clone();
            input.extend_from_slice(&hash);
            input.extend_from_slice(&key);
            key.extend_from_slice(digest(&SHA256, &input).as_ref());
            <[u8; 64]>::try_from(key).unwrap()
        };
        client.keys = Some(Keys {
            seal: SealingKey::new(&key(b'C')),
            open: OpeningKey::new(&key(b'D')),
        });
        // Strict key exchange: both counters start again.
        client.sent = 0;
        client.received = 0;
        client.session_id = hash;

        let mut service = vec![SERVICE_REQUEST];
        string(&mut service, b"ssh-userauth");
        client.send(&service).await?;
        client.expect(SERVICE_ACCEPT).await?;
        Ok(client)
    }

    async fn send(&mut self, payload: &[u8]) -> io::Result<()> {
        // The length field is outside the block count once encrypted.
        let counted = if self.keys.is_some() { 1 } else { 5 };
        let mut padding = 8 - (payload.len() + counted) % 8;
        if padding < 4 {
            padding += 8;
        }
        let mut packet = Vec::new();
        number(
            &mut packet,
            u32::try_from(payload.len() + padding + 1).map_err(|_| broken())?,
        );
        packet.push(u8::try_from(padding).map_err(|_| broken())?);
        packet.extend_from_slice(payload);
        packet.resize(packet.len() + padding, 0);
        if let Some(keys) = &self.keys {
            let mut tag = [0; TAG_LEN];
            keys.seal.seal_in_place(self.sent, &mut packet, &mut tag);
            packet.extend_from_slice(&tag);
        }
        self.sent += 1;
        self.stream.write_all(&packet).await?;
        self.stream.flush().await
    }

    /// The payload of the next packet. Not cancel safe.
    async fn packet(&mut self) -> io::Result<Vec<u8>> {
        let mut head = [0; 4];
        self.stream.read_exact(&mut head).await?;
        let length = match &self.keys {
            Some(keys) => u32::from_be_bytes(keys.open.decrypt_packet_length(self.received, head)),
            None => u32::from_be_bytes(head),
        } as usize;
        if !(2..=256 * 1024).contains(&length) {
            return Err(broken());
        }
        let mut body = vec![0; length];
        self.stream.read_exact(&mut body).await?;
        let body = match &self.keys {
            Some(keys) => {
                let mut tag = [0; TAG_LEN];
                self.stream.read_exact(&mut tag).await?;
                let mut sealed = head.to_vec();
                sealed.append(&mut body);
                keys.open
                    .open_in_place(self.received, &mut sealed, &tag)
                    .map_err(|_| broken())?
                    .to_vec()
            }
            None => body,
        };
        self.received += 1;
        let (&padding, rest) = body.split_first().ok_or_else(broken)?;
        let kept = rest
            .len()
            .checked_sub(usize::from(padding))
            .ok_or_else(broken)?;
        Ok(rest[..kept].to_vec())
    }

    async fn expect(&mut self, message: u8) -> io::Result<Vec<u8>> {
        let payload = self.packet().await?;
        if payload.first() == Some(&message) {
            Ok(payload)
        } else {
            Err(broken())
        }
    }

    fn auth(user: &str, method: &str) -> Vec<u8> {
        let mut request = vec![USERAUTH_REQUEST];
        string(&mut request, user.as_bytes());
        string(&mut request, b"ssh-connection");
        string(&mut request, method.as_bytes());
        request
    }

    async fn auth_reply(&mut self) -> AuthReply {
        loop {
            let Ok(payload) = self.packet().await else {
                return AuthReply::Closed;
            };
            match payload.first() {
                Some(&USERAUTH_SUCCESS) => return AuthReply::Success,
                Some(&USERAUTH_FAILURE) => {
                    let mut fields = Fields(&payload[1..]);
                    fields.string();
                    return AuthReply::Failure {
                        partial_success: fields.byte() != 0,
                    };
                }
                Some(&DISCONNECT) => return AuthReply::Closed,
                _ => {}
            }
        }
    }

    /// Proves possession of a new device key.
    pub async fn prove_key(&mut self, user: &str) -> io::Result<AuthReply> {
        let key = Ed25519KeyPair::generate().map_err(|_| broken())?;
        let mut blob = Vec::new();
        string(&mut blob, b"ssh-ed25519");
        string(&mut blob, key.public_key().as_ref());
        let mut request = Self::auth(user, "publickey");
        request.push(1);
        string(&mut request, b"ssh-ed25519");
        string(&mut request, &blob);
        let mut signed = Vec::new();
        string(&mut signed, &self.session_id);
        signed.extend_from_slice(&request);
        let mut signature = Vec::new();
        string(&mut signature, b"ssh-ed25519");
        string(&mut signature, key.sign(&signed).as_ref());
        string(&mut request, &signature);
        self.send(&request).await?;
        Ok(self.auth_reply().await)
    }

    /// Sends a password and does not wait for the answer.
    pub async fn send_password(&mut self, user: &str, password: &str) -> io::Result<()> {
        let mut request = Self::auth(user, "password");
        request.push(0);
        string(&mut request, password.as_bytes());
        self.send(&request).await
    }

    pub async fn password(&mut self, user: &str, password: &str) -> io::Result<AuthReply> {
        self.send_password(user, password).await?;
        Ok(self.auth_reply().await)
    }

    /// Asks for a session channel under the number `channel`.
    pub async fn open_session(&mut self, channel: u32) -> io::Result<()> {
        let mut open = vec![90];
        string(&mut open, b"session");
        for value in [channel, 1 << 20, 32 * 1024] {
            number(&mut open, value);
        }
        self.send(&open).await
    }

    /// Widens the window of the channel the host numbers `theirs` by `bytes`,
    /// which may be nothing.
    pub async fn adjust_window(&mut self, theirs: u32, bytes: u32) -> io::Result<()> {
        let mut adjust = vec![93];
        number(&mut adjust, theirs);
        number(&mut adjust, bytes);
        self.send(&adjust).await
    }

    /// An `exec` request for the channel the host numbers `theirs`.
    pub async fn request_exec(&mut self, theirs: u32, header: &[u8]) -> io::Result<()> {
        let mut request = vec![98];
        number(&mut request, theirs);
        string(&mut request, b"exec");
        request.push(1);
        string(&mut request, header);
        self.send(&request).await
    }

    /// The command text, in pieces, and its end of file.
    pub async fn command_text(&mut self, theirs: u32, text: &[u8]) -> io::Result<()> {
        self.data(theirs, text).await?;
        self.eof(theirs).await
    }

    /// Data for the channel the host numbers `theirs`, in pieces.
    pub async fn data(&mut self, theirs: u32, bytes: &[u8]) -> io::Result<()> {
        for piece in bytes.chunks(16 * 1024) {
            let mut data = vec![94];
            number(&mut data, theirs);
            string(&mut data, piece);
            self.send(&data).await?;
        }
        Ok(())
    }

    /// The end of file of the channel the host numbers `theirs`.
    pub async fn eof(&mut self, theirs: u32) -> io::Result<()> {
        let mut eof = vec![96];
        number(&mut eof, theirs);
        self.send(&eof).await
    }

    /// Ends the connection as a client does that leaves in order.
    pub async fn goodbye(&mut self) -> io::Result<()> {
        let mut goodbye = vec![DISCONNECT];
        // By application, without a word and a language.
        number(&mut goodbye, 11);
        string(&mut goodbye, b"");
        string(&mut goodbye, b"");
        self.send(&goodbye).await
    }

    /// Asks the host for an answer. Once [`SshMessage::Pong`] is back, the host
    /// has handled everything sent before.
    pub async fn ping(&mut self) -> io::Result<()> {
        let mut request = vec![GLOBAL_REQUEST];
        string(&mut request, b"ping@reach-e2e");
        request.push(1);
        self.send(&request).await
    }

    /// Every message up to and including the host's goodbye, as it was sent,
    /// without keepalives.
    ///
    /// # Errors
    ///
    /// The stream ended without a goodbye.
    pub async fn until_goodbye(&mut self) -> io::Result<Vec<Vec<u8>>> {
        let mut said = Vec::new();
        loop {
            let payload = self.packet().await?;
            match payload.first() {
                Some(&GLOBAL_REQUEST) => {}
                Some(&DISCONNECT) => {
                    said.push(payload);
                    return Ok(said);
                }
                _ => said.push(payload),
            }
        }
    }

    /// The next message. Not cancel safe: bound it only where a timeout ends
    /// the test.
    pub async fn message(&mut self) -> SshMessage {
        loop {
            let Ok(payload) = self.packet().await else {
                return SshMessage::Gone;
            };
            let Some((&kind, rest)) = payload.split_first() else {
                return SshMessage::Gone;
            };
            let mut fields = Fields(rest);
            return match kind {
                DISCONNECT => SshMessage::Gone,
                GLOBAL_REQUEST => {
                    // The host's keepalive.
                    if self.send(&[REQUEST_FAILURE]).await.is_err() {
                        return SshMessage::Gone;
                    }
                    continue;
                }
                REQUEST_SUCCESS | REQUEST_FAILURE => SshMessage::Pong,
                91 => SshMessage::Opened {
                    channel: fields.number(),
                    theirs: fields.number(),
                },
                92 => SshMessage::OpenRefused(fields.number()),
                93 => continue,
                94 => SshMessage::Data(fields.number(), fields.string().to_vec()),
                95 => {
                    let channel = fields.number();
                    fields.number();
                    SshMessage::Stderr(channel, fields.string().to_vec())
                }
                96 => SshMessage::Eof(fields.number()),
                97 => SshMessage::Close(fields.number()),
                98 => {
                    let channel = fields.number();
                    if fields.string() == b"exit-status" {
                        fields.byte();
                        SshMessage::ExitStatus(channel, fields.number())
                    } else {
                        continue;
                    }
                }
                99 => SshMessage::Success(fields.number()),
                100 => SshMessage::Failure(fields.number()),
                other => SshMessage::Other(other),
            };
        }
    }
}

/// What the host has said on one channel so far.
#[derive(Clone, Debug, Default)]
pub struct Said {
    /// The number the host gave the channel.
    theirs: Option<u32>,
    /// The host refused to open it.
    pub refused: bool,
    /// The host took the request.
    pub accepted: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit: Option<u32>,
    pub closed: bool,
}

fn on(all: &mut HashMap<u32, Said>, channel: u32) -> &mut Said {
    all.entry(channel).or_default()
}

/// An approved session of a raw client, with what the host says on each of its
/// channels kept apart.
pub struct RawSession<S> {
    raw: RawSsh<S>,
    said: HashMap<u32, Said>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> RawSession<S> {
    pub fn new(raw: RawSsh<S>) -> Self {
        Self {
            raw,
            said: HashMap::new(),
        }
    }

    /// Reads until `done` says that enough was said on `channel`.
    pub async fn until(&mut self, channel: u32, done: impl Fn(&Said) -> bool) -> &Said {
        while !done(on(&mut self.said, channel)) {
            self.next().await;
        }
        &self.said[&channel]
    }

    /// Files the next message under its channel.
    async fn next(&mut self) {
        let message = within("the host to say more", self.raw.message()).await;
        let all = &mut self.said;
        match message {
            SshMessage::Opened { channel, theirs } => on(all, channel).theirs = Some(theirs),
            SshMessage::OpenRefused(channel) => on(all, channel).refused = true,
            SshMessage::Success(channel) => on(all, channel).accepted = true,
            SshMessage::Data(channel, bytes) => {
                let said = on(all, channel);
                if let (Some(theirs), Ok(room)) = (said.theirs, bytes.len().try_into()) {
                    // Taken, so there is room again. The host may be gone.
                    let _ = self.raw.adjust_window(theirs, room).await;
                }
                said.stdout.extend(bytes);
            }
            SshMessage::Stderr(channel, bytes) => on(all, channel).stderr.extend(bytes),
            SshMessage::ExitStatus(channel, status) => on(all, channel).exit = Some(status),
            SshMessage::Close(channel) => on(all, channel).closed = true,
            SshMessage::Gone => panic!("the host ended the connection: {all:?}"),
            _ => {}
        }
    }

    /// Everything the host says on `channel` before it closes it.
    pub async fn end(&mut self, channel: u32) -> Said {
        self.until(channel, |said| said.closed).await.clone()
    }

    /// Opens `channel`, which must be a new number. False if the host refuses.
    pub async fn open(&mut self, channel: u32) -> bool {
        self.raw.open_session(channel).await.unwrap();
        let answered = |said: &Said| said.refused || said.theirs.is_some();
        !self.until(channel, answered).await.refused
    }

    /// Opens `channel` and sends the request `header` on it.
    pub async fn request(&mut self, channel: u32, header: &[u8]) {
        assert!(self.open(channel).await, "no channel");
        let theirs = self.theirs(channel);
        self.raw.request_exec(theirs, header).await.unwrap();
    }

    /// Sends data on `channel`. The host may have closed it, which is no error.
    pub async fn data(&mut self, channel: u32, bytes: &[u8]) {
        let theirs = self.theirs(channel);
        self.raw.data(theirs, bytes).await.unwrap();
    }

    /// Ends what is sent on `channel`.
    pub async fn eof(&mut self, channel: u32) {
        let theirs = self.theirs(channel);
        self.raw.eof(theirs).await.unwrap();
    }

    /// See [`RawSsh::goodbye`].
    pub async fn goodbye(&mut self) {
        self.raw.goodbye().await.unwrap();
    }

    fn theirs(&self, channel: u32) -> u32 {
        self.said[&channel].theirs.expect("an open channel")
    }
}
