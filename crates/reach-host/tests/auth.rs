//! The authentication phase, driven by a raw SSH client over an in-memory
//! stream.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::borrow::Cow;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use reach_host::{
    Admission, AdmissionPolicy, Decision, EndReason, HostError, HostEvent, InvitePolicy,
    InviteState, SpendReason, serve, server_config,
};
use reach_proto::code::VerificationCode;
use reach_proto::exec::AuthPassword;
use reach_proto::ids::{DeviceKeyFingerprint, OneTimeSecret};
use reach_proto::limits::{AUTH_TIMEOUT, INVITE_TTL, MAX_AUTH_FAILURES};
use russh::client::{self, AuthResult};
use russh::keys::key::safe_rng;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey};
use russh::{Preferred, kex};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const SECRET: [u8; 32] = [0x42; 32];
const USER: &str = "anna@laptop";

/// The real policy, counting how often it is asked.
struct Counting {
    inner: InvitePolicy,
    calls: AtomicUsize,
}

impl AdmissionPolicy for Counting {
    fn admit(&self, device: &DeviceKeyFingerprint, secret: &OneTimeSecret) -> Admission {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.admit(device, secret)
    }
}

struct Host {
    config: Arc<russh::server::Config>,
    policy: Arc<Counting>,
    invite: Arc<Mutex<InviteState>>,
    events: mpsc::Sender<HostEvent>,
    received: mpsc::Receiver<HostEvent>,
    /// Kept so that no connection sees its front end go away.
    decisions: Mutex<Vec<mpsc::Sender<Decision>>>,
}

/// What the client saw of the key exchange: the name and whether it is strict.
type Negotiated = Arc<Mutex<Option<(String, bool)>>>;

struct Recorder(Negotiated);

impl client::Handler for Recorder {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }

    async fn kex_done(
        &mut self,
        _shared_secret: Option<&[u8]>,
        names: &russh::Names,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        *self.0.lock().unwrap() = Some((names.kex.as_ref().to_owned(), names.strict_kex()));
        Ok(())
    }
}

/// What a custom signer must be able to fail with.
#[derive(Debug)]
struct SignerFailed;

impl From<russh::SendError> for SignerFailed {
    fn from(_: russh::SendError) -> Self {
        Self
    }
}

type Client = client::Handle<Recorder>;
type Server = JoinHandle<Result<EndReason, HostError>>;

fn new_key() -> PrivateKey {
    PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap()
}

fn password(secret: [u8; 32]) -> String {
    AuthPassword {
        secret: OneTimeSecret::from_bytes(secret),
        code: "483921".parse().unwrap(),
    }
    .encode()
    .to_string()
}

/// A client that would take anything strong, as `reach-client` will not.
fn client_config(kex: &'static [kex::Name]) -> client::Config {
    let mut config = client::Config::default();
    config.preferred = Preferred {
        kex: Cow::Borrowed(kex),
        ..Preferred::DEFAULT
    };
    config
}

const MLKEM: &[kex::Name] = &[
    kex::MLKEM768X25519_SHA256,
    kex::EXTENSION_SUPPORT_AS_CLIENT,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
];

const CURVE25519_ONLY: &[kex::Name] = &[
    kex::CURVE25519,
    kex::EXTENSION_SUPPORT_AS_CLIENT,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
];

impl Host {
    fn new() -> Self {
        // Room for more than one, so that a second admission would show.
        let (events, received) = mpsc::channel(4);
        Self {
            config: server_config(new_key()),
            policy: Arc::new(Counting {
                inner: InvitePolicy::new(OneTimeSecret::from_bytes(SECRET)),
                calls: AtomicUsize::new(0),
            }),
            invite: Arc::new(Mutex::new(InviteState::new(now()))),
            events,
            received,
            decisions: Mutex::new(Vec::new()),
        }
    }

    fn serve<S>(&self, stream: S) -> Server
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (decisions, taken) = mpsc::channel(1);
        self.decisions.lock().unwrap().push(decisions);
        tokio::spawn(serve(
            stream,
            self.config.clone(),
            self.policy.clone(),
            self.invite.clone(),
            self.events.clone(),
            taken,
            false,
        ))
    }

    async fn connect_with(
        &self,
        config: client::Config,
    ) -> (Result<Client, russh::Error>, Server, Negotiated) {
        let (near, far) = tokio::io::duplex(64 * 1024);
        let server = self.serve(far);
        let negotiated = Negotiated::default();
        let client =
            client::connect_stream(Arc::new(config), near, Recorder(negotiated.clone())).await;
        (client, server, negotiated)
    }

    async fn connect(&self) -> (Client, Server) {
        let (client, server, _) = self.connect_with(client_config(MLKEM)).await;
        (client.unwrap(), server)
    }

    /// A new connection that has proven a fresh device key.
    async fn proven(&self) -> (Client, Server) {
        let (mut client, server) = self.connect().await;
        let result = prove(&mut client, USER, new_key()).await;
        assert!(partial_success(&result), "{result:?}");
        (client, server)
    }

    fn spent(&self) -> Option<SpendReason> {
        self.invite.lock().unwrap().spent(now())
    }

    fn policy_calls(&self) -> usize {
        self.policy.calls.load(Ordering::SeqCst)
    }

    fn nothing_authenticated(&mut self) {
        assert!(self.received.try_recv().is_err());
    }
}

/// The clock the host reads, so that paused time moves the invite too.
fn now() -> Instant {
    tokio::time::Instant::now().into_std()
}

async fn prove(client: &mut Client, user: &str, key: PrivateKey) -> AuthResult {
    client
        .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), None))
        .await
        .unwrap()
}

async fn offer_password(client: &mut Client, user: &str, password: &str) -> AuthResult {
    client.authenticate_password(user, password).await.unwrap()
}

fn partial_success(result: &AuthResult) -> bool {
    matches!(
        result,
        AuthResult::Failure {
            partial_success: true,
            ..
        }
    )
}

#[tokio::test]
async fn key_then_secret_authenticates() {
    let mut host = Host::new();
    let key = new_key();
    let blob = key.public_key().to_bytes().unwrap();
    let (mut client, _server) = host.connect().await;
    assert!(partial_success(&prove(&mut client, USER, key).await));
    assert!(
        offer_password(&mut client, USER, &password(SECRET))
            .await
            .success()
    );

    let event = host.received.recv().await.unwrap();
    assert!(!format!("{event:?}").contains("483921"));
    let HostEvent::ApprovalRequested { label, device, .. } = event else {
        panic!("{event:?}");
    };
    assert_eq!(label, "anna@laptop");
    // SHA-256 of the SSH wire form of the public key.
    assert_eq!(device.0, <[u8; 32]>::from(Sha256::digest(&blob)));
    assert_eq!(host.spent(), None, "the session is running");

    // The code that came with the secret is the one that approves.
    let code: VerificationCode = "483921".parse().unwrap();
    let decisions = host.decisions.lock().unwrap()[0].clone();
    decisions.send(Decision::Code(code)).await.unwrap();
    let event = host.received.recv().await.unwrap();
    assert!(
        matches!(event, HostEvent::SessionActive { .. }),
        "{event:?}"
    );
}

/// The host person is shown one key and one label, so they have to be those of
/// the last proof, and the secret has to come under that name.
#[tokio::test]
async fn a_second_proven_key_takes_the_place_of_the_first() {
    let mut host = Host::new();
    let (mut client, _server) = host.proven().await;
    let second = new_key();
    let blob = second.public_key().to_bytes().unwrap();
    assert!(partial_success(
        &prove(&mut client, "bert@desk", second).await
    ));
    let under_the_first = offer_password(&mut client, USER, &password(SECRET)).await;
    assert!(!under_the_first.success());
    host.nothing_authenticated();
    let under_the_second = offer_password(&mut client, "bert@desk", &password(SECRET)).await;
    assert!(under_the_second.success());
    let Some(HostEvent::ApprovalRequested { label, device, .. }) = host.received.recv().await
    else {
        panic!("no request");
    };
    assert_eq!(label, "bert@desk");
    assert_eq!(device.0, <[u8; 32]>::from(Sha256::digest(&blob)));
}

#[tokio::test]
async fn disconnecting_after_authentication_spends_the_invite() {
    let host = Host::new();
    let (mut client, server) = host.proven().await;
    assert!(
        offer_password(&mut client, USER, &password(SECRET))
            .await
            .success()
    );
    drop(client);
    let _ = server.await.unwrap();
    assert_eq!(host.spent(), Some(SpendReason::SessionEnded));
}

#[tokio::test]
async fn secret_without_prior_key_is_rejected() {
    let mut host = Host::new();
    for _ in 0..2 {
        let (mut client, _server) = host.connect().await;
        for _ in 0..MAX_AUTH_FAILURES {
            let result = offer_password(&mut client, USER, &password(SECRET)).await;
            assert!(!result.success() && !partial_success(&result));
        }
    }
    host.nothing_authenticated();
    assert_eq!(host.spent(), None, "anonymous attempts do not count");
    assert_eq!(host.policy_calls(), 0);
}

#[tokio::test]
async fn a_key_offer_without_a_valid_signature_proves_nothing() {
    struct Forger;

    impl russh::Signer for Forger {
        type Error = SignerFailed;

        async fn auth_sign(
            &mut self,
            _key: &russh::keys::agent::AgentIdentity,
            _hash_alg: Option<HashAlg>,
            mut to_sign: Vec<u8>,
        ) -> Result<Vec<u8>, Self::Error> {
            let mut signature = Vec::new();
            for part in [b"ssh-ed25519".as_slice(), &[1; 64]] {
                signature.extend_from_slice(&u32::try_from(part.len()).unwrap().to_be_bytes());
                signature.extend_from_slice(part);
            }
            to_sign.extend_from_slice(&u32::try_from(signature.len()).unwrap().to_be_bytes());
            to_sign.extend_from_slice(&signature);
            Ok(to_sign)
        }
    }

    let mut host = Host::new();
    let (mut client, _server) = host.connect().await;
    let public: PublicKey = new_key().public_key().clone();
    let result = client
        .authenticate_publickey_with(USER, public, None, &mut Forger)
        .await
        .unwrap();
    assert!(!result.success() && !partial_success(&result));
    assert!(
        !offer_password(&mut client, USER, &password(SECRET))
            .await
            .success()
    );
    host.nothing_authenticated();
    assert_eq!(host.policy_calls(), 0);
}

#[tokio::test]
async fn only_ed25519_device_keys_are_accepted() {
    let mut host = Host::new();
    let (mut client, _server) = host.connect().await;
    // An Ed25519 key inside a security-key type is a different algorithm.
    let public = Ed25519Keypair::random(&mut safe_rng()).public;
    let sk = PublicKey::from(russh::keys::ssh_key::public::KeyData::SkEd25519(
        russh::keys::ssh_key::public::SkEd25519::from(public),
    ));
    let result = client
        .authenticate_publickey_with(USER, sk, None, &mut Unreachable)
        .await
        .unwrap();
    assert!(!result.success() && !partial_success(&result));
    host.nothing_authenticated();
}

struct Unreachable;

impl russh::Signer for Unreachable {
    type Error = SignerFailed;

    async fn auth_sign(
        &mut self,
        _key: &russh::keys::agent::AgentIdentity,
        _hash_alg: Option<HashAlg>,
        _to_sign: Vec<u8>,
    ) -> Result<Vec<u8>, Self::Error> {
        panic!("the key must be refused before anything is signed");
    }
}

#[tokio::test]
async fn wrong_secret_counts_and_fifth_spends_invite() {
    let mut host = Host::new();
    let (mut client, _server) = host.proven().await;
    for attempt in 1..=MAX_AUTH_FAILURES {
        assert_eq!(host.spent(), None, "before attempt {attempt}");
        assert!(
            !offer_password(&mut client, USER, &password([1; 32]))
                .await
                .success()
        );
    }
    assert_eq!(host.spent(), Some(SpendReason::TooManyFailures));

    let (mut client, _server) = host.proven().await;
    assert!(
        !offer_password(&mut client, USER, &password(SECRET))
            .await
            .success()
    );
    host.nothing_authenticated();
    assert_eq!(host.policy_calls(), usize::from(MAX_AUTH_FAILURES));
}

#[tokio::test]
async fn failures_add_up_across_connections() {
    let host = Host::new();
    let long = "a".repeat(100_000);
    let good = password(SECRET);
    // Wrong secret, bad format, too long, and a user name that changed after the
    // key was proven.
    let attempts = [
        (USER, password([1; 32])),
        (USER, "not a password".to_owned()),
        (USER, long),
        ("mallory", good.clone()),
        (USER, format!("{good} ")),
    ];
    for (user, attempt) in attempts {
        assert_eq!(host.spent(), None);
        let (mut client, _server) = host.proven().await;
        assert!(!offer_password(&mut client, user, &attempt).await.success());
    }
    assert_eq!(host.spent(), Some(SpendReason::TooManyFailures));
}

#[tokio::test]
async fn an_expired_invite_is_rejected_without_consulting_the_policy() {
    let mut host = Host::new();
    host.invite = Arc::new(Mutex::new(InviteState::new(now() - INVITE_TTL)));
    let (mut client, _server) = host.proven().await;
    assert!(
        !offer_password(&mut client, USER, &password(SECRET))
            .await
            .success()
    );
    host.nothing_authenticated();
    assert_eq!(host.policy_calls(), 0);
}

#[tokio::test]
async fn one_of_two_racing_connections_is_admitted() {
    let mut host = Host::new();
    let (mut first, _a) = host.proven().await;
    let (mut second, _b) = host.proven().await;
    let secret = password(SECRET);
    let (one, two) = tokio::join!(
        offer_password(&mut first, USER, &secret),
        offer_password(&mut second, USER, &secret),
    );
    assert_ne!(one.success(), two.success());
    assert!(host.received.recv().await.is_some());
    host.nothing_authenticated();
}

#[tokio::test]
async fn attempts_during_a_session_are_refused_before_the_policy() {
    let host = Host::new();
    let (mut helper, _a) = host.proven().await;
    assert!(
        offer_password(&mut helper, USER, &password(SECRET))
            .await
            .success()
    );
    let (mut stranger, _b) = host.proven().await;
    for secret in [[1; 32], SECRET] {
        assert!(
            !offer_password(&mut stranger, USER, &password(secret))
                .await
                .success()
        );
    }
    assert_eq!(host.policy_calls(), 1);
    assert_eq!(host.spent(), None);
}

#[tokio::test]
async fn nobody_is_admitted_when_no_one_listens_for_the_event() {
    let mut host = Host::new();
    host.received.close();
    let (mut client, _server) = host.proven().await;
    assert!(
        !offer_password(&mut client, USER, &password(SECRET))
            .await
            .success()
    );
    drop(client);
    assert_eq!(host.spent(), Some(SpendReason::HostClosed));
    assert!(host.invite.lock().unwrap().begin_session().is_err());
}

#[tokio::test]
async fn drop_before_auth_does_not_count() {
    let host = Host::new();
    for _ in 0..MAX_AUTH_FAILURES {
        let (client, server) = host.connect().await;
        drop(client);
        let _ = server.await.unwrap();
        let (client, server) = host.proven().await;
        drop(client);
        let _ = server.await.unwrap();
    }
    assert_eq!(host.spent(), None);
    let (mut client, _server) = host.proven().await;
    for _ in 1..MAX_AUTH_FAILURES {
        let _ = offer_password(&mut client, USER, &password([1; 32])).await;
    }
    assert_eq!(host.spent(), None, "drops must not have used up attempts");
}

#[tokio::test(start_paused = true)]
async fn a_busy_peer_that_does_not_authenticate_is_closed() {
    let host = Host::new();
    let start = tokio::time::Instant::now();
    let (mut client, server) = host.proven().await;
    // Proving a key again and again is never refused and keeps the line busy,
    // so only the deadline ends this.
    let busy = tokio::spawn(async move {
        let key = Arc::new(new_key());
        while !client.is_closed() {
            tokio::time::sleep(AUTH_TIMEOUT / 7).await;
            let key = PrivateKeyWithHashAlg::new(key.clone(), None);
            let _ = client.authenticate_publickey(USER, key).await;
        }
    });
    let result = server.await.unwrap();
    assert!(matches!(result, Err(HostError::AuthTimedOut)), "{result:?}");
    assert_eq!(start.elapsed(), AUTH_TIMEOUT);
    assert_eq!(host.spent(), None);
    busy.abort();
}

#[tokio::test(start_paused = true)]
async fn a_silent_peer_is_closed() {
    let host = Host::new();
    let (_near, far) = tokio::io::duplex(1024);
    let result = host.serve(far).await.unwrap();
    assert!(matches!(result, Err(HostError::AuthTimedOut)), "{result:?}");
}

/// A stream that keeps what has arrived to itself until a moment, once it is
/// given one, and wakes nobody then: whoever reads has to come by.
struct HeldBack {
    inner: DuplexStream,
    until: Arc<Mutex<Option<tokio::time::Instant>>>,
}

impl AsyncRead for HeldBack {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let until = *self.until.lock().unwrap();
        if until.is_some_and(|until| tokio::time::Instant::now() < until) {
            return Poll::Pending;
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for HeldBack {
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
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// The secret can be there in the very moment in which the time is up. The host
/// looks at one of the two first, at random: either the host person is asked, or
/// the invite is as good as before. It is never spent unasked.
#[tokio::test(start_paused = true)]
async fn a_sign_in_at_the_deadline_is_asked_about_or_leaves_the_invite() {
    /// One of three goes to the deadline: that none does has a chance of less
    /// than one in ten million.
    const ROUNDS: usize = 40;
    let (mut asked, mut too_late) = (0, 0);
    for _ in 0..ROUNDS {
        let mut host = Host::new();
        let (near, far) = tokio::io::duplex(64 * 1024);
        let until = Arc::default();
        let deadline = tokio::time::Instant::now() + AUTH_TIMEOUT;
        let server = host.serve(HeldBack {
            inner: far,
            until: Arc::clone(&until),
        });
        let recorder = Recorder(Negotiated::default());
        let config = Arc::new(client_config(MLKEM));
        let mut client = client::connect_stream(config, near, recorder)
            .await
            .unwrap();
        // Something is heard often enough that no keepalive is due before.
        for _ in 0..2 {
            tokio::time::sleep(AUTH_TIMEOUT / 3).await;
            assert!(partial_success(&prove(&mut client, USER, new_key()).await));
        }
        *until.lock().unwrap() = Some(deadline);
        let offer = tokio::spawn(async move {
            let _ = client.authenticate_password(USER, password(SECRET)).await;
            // Kept, so that no goodbye of the helper ends the connection.
            std::future::pending::<()>().await;
        });

        let soon = AUTH_TIMEOUT + Duration::from_secs(1);
        match tokio::time::timeout(soon, host.received.recv()).await {
            Ok(event) => {
                assert!(
                    matches!(event, Some(HostEvent::ApprovalRequested { .. })),
                    "{event:?}"
                );
                asked += 1;
            }
            Err(_) => {
                assert_eq!(host.spent(), None, "spent, and nobody was asked");
                let result = server.await.unwrap();
                assert!(matches!(result, Err(HostError::AuthTimedOut)), "{result:?}");
                too_late += 1;
            }
        }
        offer.abort();
    }
    assert!(asked > 0 && too_late > 0, "{asked} asked, {too_late} late");
}

#[tokio::test(start_paused = true)]
async fn an_authenticated_connection_outlives_the_authentication_deadline() {
    let host = Host::new();
    let (mut client, server) = host.proven().await;
    assert!(
        offer_password(&mut client, USER, &password(SECRET))
            .await
            .success()
    );
    tokio::time::sleep(AUTH_TIMEOUT * 9).await;
    assert!(!server.is_finished());
}

#[tokio::test]
async fn no_channel_opens_without_approval() {
    let host = Host::new();
    let (mut client, _server) = host.proven().await;
    assert!(
        offer_password(&mut client, USER, &password(SECRET))
            .await
            .success()
    );
    let refused = |result: Result<russh::Channel<client::Msg>, russh::Error>| {
        assert!(
            matches!(result, Err(russh::Error::ChannelOpenFailure(_))),
            "{:?}",
            result.map(|_| "channel opened")
        );
    };
    refused(client.channel_open_x11("127.0.0.1", 1).await);
    refused(
        client
            .channel_open_direct_tcpip("localhost", 22, "127.0.0.1", 1)
            .await,
    );
    refused(client.channel_open_direct_streamlocal("/tmp/socket").await);
    assert!(client.tcpip_forward("localhost", 0).await.is_err());
    // A session channel is held while pending, and refused with the denial.
    let decisions = host.decisions.lock().unwrap()[0].clone();
    let (opened, ()) = tokio::join!(client.channel_open_session(), async {
        tokio::task::yield_now().await;
        decisions.send(Decision::Deny).await.unwrap();
    });
    assert!(opened.is_err());
}

#[tokio::test]
async fn client_offering_only_curve25519_cannot_connect() {
    let host = Host::new();
    let (client, server, negotiated) = host.connect_with(client_config(CURVE25519_ONLY)).await;
    assert!(client.is_err());
    assert!(matches!(
        server.await.unwrap(),
        Err(HostError::Connection(russh::Error::NoCommonAlgo {
            kind: russh::AlgorithmKind::Kex,
            ..
        }))
    ));
    assert_eq!(*negotiated.lock().unwrap(), None);
}

#[tokio::test]
async fn negotiated_kex_is_mlkem_and_strict() {
    let host = Host::new();
    let (client, _server, negotiated) = host.connect_with(client_config(MLKEM)).await;
    let mut client = client.unwrap();
    // A reply from the server means the key exchange is over.
    let _ = prove(&mut client, USER, new_key()).await;
    assert_eq!(
        *negotiated.lock().unwrap(),
        Some(("mlkem768x25519-sha256".to_owned(), true))
    );
}

#[tokio::test]
async fn label_is_sanitised() {
    let users = [
        (
            format!("a\u{1b}[31mb\n\u{9b}\u{202e}\u{2066}{}", "é".repeat(100)),
            // The line break is whitespace, so it leaves a space.
            format!("a[31mb {}", "é".repeat(57)),
        ),
        ("\u{7}\r\n\u{202a}\u{2069}".to_owned(), "unknown".to_owned()),
        (String::new(), "unknown".to_owned()),
    ];
    for (user, expected) in users {
        let mut host = Host::new();
        let (mut client, _server) = host.connect().await;
        assert!(partial_success(&prove(&mut client, &user, new_key()).await));
        assert!(
            offer_password(&mut client, &user, &password(SECRET))
                .await
                .success()
        );
        match host.received.recv().await.unwrap() {
            HostEvent::ApprovalRequested { label, .. } => assert_eq!(label, expected),
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn auth_error_text_reveals_nothing() {
    let host = Host::new();
    let (mut client, _server) = host.proven().await;
    let wrong_secret = offer_password(&mut client, USER, &password([1; 32])).await;
    let bad_format = offer_password(&mut client, USER, "nonsense").await;
    host.invite.lock().unwrap().spend(SpendReason::HostClosed);
    let (mut client, _server) = host.proven().await;
    let spent = offer_password(&mut client, USER, &password(SECRET)).await;
    assert!(!wrong_secret.success() && !partial_success(&wrong_secret));
    assert_eq!(wrong_secret, bad_format);
    assert_eq!(wrong_secret, spent);
}

#[test]
fn server_offers_only_the_agreed_algorithms() {
    let config = server_config(new_key());
    let preferred = &config.preferred;
    assert_eq!(
        *preferred.kex,
        [
            kex::MLKEM768X25519_SHA256,
            kex::EXTENSION_SUPPORT_AS_CLIENT,
            kex::EXTENSION_SUPPORT_AS_SERVER,
            kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
            kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
        ]
    );
    assert_eq!(*preferred.key, [Algorithm::Ed25519]);
    assert_eq!(*preferred.cipher, [russh::cipher::CHACHA20_POLY1305]);
    assert_eq!(*preferred.compression, [russh::compression::NONE]);
    assert_eq!(*config.methods, [russh::MethodKind::PublicKey]);
}
