//! The SSH server role up to the end of authentication.
//!
//! Authentication has two steps. The helper first proves possession of its
//! device key, which the host answers with a partial success, and then presents
//! the one-time secret and the verification code as the SSH password.
//!
//! # Logging
//!
//! This module logs the device fingerprint and label of an admitted helper and
//! nothing else. `russh` logs through the `log` crate: at debug level it records
//! the SSH user name as received, before it is sanitised.

use std::sync::{Arc, Mutex, PoisonError};

use reach_proto::code::VerificationCode;
use reach_proto::exec::AuthPassword;
use reach_proto::ids::DeviceKeyFingerprint;
use reach_proto::limits::{
    AUTH_TIMEOUT, KEEPALIVE_INTERVAL, KEEPALIVE_MAX, MAX_AUTH_FAILURES, MAX_AUTH_PASSWORD_LEN,
    MAX_LABEL_CHARS,
};
use russh::keys::{Algorithm, HashAlg, PrivateKey, PublicKey};
use russh::server::{Auth, Config, Handler, PublicKeyOffer, VerifiedPublicKey};
use russh::{MethodKind, MethodSet};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot};

use crate::config::preferred;
use crate::invite_state::{InviteState, SpendReason};
use crate::policy::{Admission, AdmissionPolicy};

/// What a helper is called when its label has nothing showable in it.
const UNKNOWN_LABEL: &str = "unknown";

/// The configuration of the host's SSH server.
pub fn server_config(host_key: PrivateKey) -> Arc<Config> {
    let mut config = Config::default();
    config.preferred = preferred();
    config.keys = vec![host_key];
    config.methods = only(MethodKind::PublicKey);
    // Nothing to hide by waiting: every refusal takes the same path, and the
    // partial success after the public key must not be delayed.
    config.auth_rejection_time = std::time::Duration::ZERO;
    config.max_auth_attempts = usize::from(MAX_AUTH_FAILURES);
    config.keepalive_interval = Some(KEEPALIVE_INTERVAL);
    config.keepalive_max = KEEPALIVE_MAX;
    // Bounds a write the peer does not take. Not shorter than it takes the
    // keepalives to give up, which would otherwise never get to.
    config.inactivity_timeout = Some(
        KEEPALIVE_INTERVAL.saturating_mul(u32::try_from(KEEPALIVE_MAX + 1).unwrap_or(u32::MAX)),
    );
    Arc::new(config)
}

/// A helper that proved its device key and presented the one-time secret. Its
/// session is pending: it still needs approval.
pub struct Authenticated {
    /// The device key it proved to hold.
    pub device: DeviceKeyFingerprint,
    /// What it calls itself: untrusted, for display only.
    pub label: String,
    /// The code the host person is asked to pick.
    pub code: VerificationCode,
}

impl std::fmt::Debug for Authenticated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Authenticated")
            .field("device", &self.device)
            .field("label", &self.label)
            .field("code", &"<redacted>")
            .finish()
    }
}

/// Why a connection to the host ended.
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    /// The peer did not authenticate within [`AUTH_TIMEOUT`].
    #[error("the helper did not sign in in time")]
    AuthTimedOut,
    /// The SSH connection failed or was dropped.
    #[error("the connection to the helper failed")]
    Connection(#[from] russh::Error),
}

/// Runs the host's SSH server over `stream` until the connection ends.
///
/// Call it once the relay has paired the two sides: the peer has
/// [`AUTH_TIMEOUT`] from this call to authenticate. When a helper does,
/// [`Authenticated`] is sent on `events`; if `events` cannot take it at once,
/// the helper is refused. Once admitted, the invite is spent when this
/// connection ends, also if the returned future is dropped.
///
/// No channel can be opened.
///
/// # Errors
///
/// [`HostError::AuthTimedOut`], or [`HostError::Connection`] for any failure of
/// the connection, including the peer leaving without a goodbye.
pub async fn serve_auth<S>(
    stream: S,
    config: Arc<Config>,
    policy: Arc<dyn AdmissionPolicy>,
    invite: Arc<Mutex<InviteState>>,
    events: mpsc::Sender<Authenticated>,
) -> Result<(), HostError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (admitted_signal, admitted) = oneshot::channel();
    let handler = HostHandler {
        policy,
        invite,
        events,
        proven: None,
        admitted: false,
        admitted_signal: Some(admitted_signal),
    };
    // Not `run_stream`: that spawns a task which outlives a caller that gives
    // up. Dropping this future drops the stream.
    let connection = async {
        let (_handle, session) = russh::server::start_stream(config, stream, handler).await?;
        session.await
    };
    tokio::pin!(connection);
    tokio::select! {
        ended = &mut connection => return Ok(ended?),
        // An error means the handler is gone, so the connection is ending.
        waited = tokio::time::timeout(AUTH_TIMEOUT, admitted) => {
            if waited.is_err() {
                return Err(HostError::AuthTimedOut);
            }
        }
    }
    Ok(connection.await?)
}

/// What the public-key step established.
struct ProvenKey {
    device: DeviceKeyFingerprint,
    /// The SSH user name of that step, as received.
    user: String,
}

/// The state of one connection.
pub(crate) struct HostHandler {
    policy: Arc<dyn AdmissionPolicy>,
    invite: Arc<Mutex<InviteState>>,
    events: mpsc::Sender<Authenticated>,
    proven: Option<ProvenKey>,
    /// This connection holds the invite's one session.
    admitted: bool,
    admitted_signal: Option<oneshot::Sender<()>>,
}

impl HostHandler {
    /// The second step. Says whether the helper is let in; every refusal looks
    /// the same to the peer.
    fn admit(&mut self, user: &str, password: &str) -> bool {
        let Some(proven) = &self.proven else {
            return false;
        };
        // One lock for check, policy and claim, so that no other connection
        // gets between them. A poisoned lock admits nobody.
        let Ok(mut invite) = self.invite.lock() else {
            return false;
        };
        if invite.spent(now()).is_some() {
            return false;
        }
        // RFC 4252: a new user name discards what was authenticated before.
        let password = (user == proven.user && password.len() <= MAX_AUTH_PASSWORD_LEN)
            .then(|| AuthPassword::parse(password).ok())
            .flatten()
            .filter(|p| {
                matches!(
                    self.policy.admit(&proven.device, &p.secret),
                    // Approval is asked for whatever the policy says.
                    Admission::Admitted { .. }
                )
            });
        let Some(password) = password else {
            invite.record_auth_failure();
            return false;
        };
        if invite.begin_session().is_err() {
            return false;
        }
        drop(invite);
        // From here on, dropping the handler spends the invite.
        self.admitted = true;

        let event = Authenticated {
            device: proven.device,
            label: sanitise_label(&proven.user),
            code: password.code,
        };
        let label = event.label.clone();
        if self.events.try_send(event).is_err() {
            return false;
        }
        tracing::info!(device = %proven.device, label = %label, "helper authenticated");
        if let Some(signal) = self.admitted_signal.take() {
            // The receiver is gone only if the connection is being dropped.
            let _ = signal.send(());
        }
        true
    }
}

impl Drop for HostHandler {
    fn drop(&mut self) {
        if self.admitted {
            // Spending only narrows what is allowed, so poison does not matter.
            self.invite
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .spend(SpendReason::SessionEnded);
        }
    }
}

// Every method not named here keeps russh's default, which refuses: "none",
// keyboard-interactive, certificates, and every kind of channel and forwarding.
impl Handler for HostHandler {
    type Error = russh::Error;

    async fn auth_publickey_offered(
        &mut self,
        _user: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(if is_ed25519(offer.public_key) {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    /// russh calls this only after it has verified the signature.
    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        if !is_ed25519(key.public_key) {
            return Ok(Auth::reject());
        }
        // SHA-256 of the public key in SSH wire form.
        let Some(digest) = key.public_key.fingerprint(HashAlg::Sha256).sha256() else {
            return Ok(Auth::reject());
        };
        self.proven = Some(ProvenKey {
            device: DeviceKeyFingerprint(digest),
            user: user.to_owned(),
        });
        Ok(Auth::Reject {
            proceed_with_methods: Some(only(MethodKind::Password)),
            partial_success: true,
        })
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        // russh calls this whether or not "password" was offered to the peer.
        let next = if self.proven.is_some() {
            MethodKind::Password
        } else {
            MethodKind::PublicKey
        };
        Ok(if self.admit(user, password) {
            Auth::Accept
        } else {
            Auth::Reject {
                proceed_with_methods: Some(only(next)),
                partial_success: false,
            }
        })
    }
}

fn only(method: MethodKind) -> MethodSet {
    MethodSet::from([method].as_slice())
}

fn is_ed25519(key: &PublicKey) -> bool {
    key.algorithm() == Algorithm::Ed25519
}

/// The clock the invite is read by. Tokio's, so that tests can move it.
fn now() -> std::time::Instant {
    tokio::time::Instant::now().into_std()
}

/// Makes a label safe to show: at most [`MAX_LABEL_CHARS`] characters, none of
/// which controls a terminal or reorders the text around it.
fn sanitise_label(user: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(
                c,
                // Directional marks, line and paragraph separators, and the
                // bidirectional embedding, override and isolate characters.
                '\u{061c}'
                    | '\u{200e}'
                    | '\u{200f}'
                    | '\u{2028}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
            )
    };
    let label: String = user
        .chars()
        .filter(|&c| !hidden(c))
        .take(MAX_LABEL_CHARS)
        .collect();
    if label.is_empty() {
        UNKNOWN_LABEL.to_owned()
    } else {
        label
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_lose_everything_that_is_not_text() {
        for c in (0..=0x10ffff).filter_map(char::from_u32) {
            let bidi = matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
            if c.is_control() || bidi {
                assert_eq!(sanitise_label(&c.to_string()), UNKNOWN_LABEL, "{c:?}");
            }
        }
        assert_eq!(sanitise_label("Zoë 🙂"), "Zoë 🙂");
    }
}
