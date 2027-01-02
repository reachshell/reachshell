//! The SSH server role: authentication, and what a channel and its requests
//! get.
//!
//! Authentication has two steps. The helper first proves possession of its
//! device key, which the host answers with a partial success, and then presents
//! the one-time secret and the verification code as the SSH password.
//!
//! # Commands
//!
//! After approval a helper may have several session channels, one command each:
//! an `exec` request with the header, the text as channel data, end of file.
//! The handler collects and hands over; `exec` runs. The same request asks for a
//! transfer or for information; `transfer` and `info` answer those.
//!
//! Nothing here waits for the SSH connection: the handler runs inside it.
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
    INACTIVITY_TIMEOUT, KEEPALIVE_INTERVAL, KEEPALIVE_MAX, MAX_AUTH_FAILURES,
    MAX_AUTH_PASSWORD_LEN, MAX_LABEL_CHARS,
};
use reach_proto::transfer;
use russh::keys::{Algorithm, HashAlg, PrivateKey, PublicKey};
use russh::server::{
    Auth, ChannelOpenHandle, Config, Handler, Msg, PublicKeyOffer, Session, VerifiedPublicKey,
};
use russh::{Channel, ChannelId, MethodKind, MethodSet, Pty, Sig};
use tokio::sync::{mpsc, oneshot};

use crate::approval::{Gate, HeldOpen, Offered, Pending};
use crate::channels::{Appended, Channels, Request};
use crate::config::preferred;
use crate::events::HostEvent;
use crate::exec::{Refusal, parse_header, refuse_now};
use crate::invite_state::{InviteState, SpendReason};
use crate::policy::{Admission, AdmissionPolicy};

/// Messages of the host's own that wait for the SSH connection. It takes one
/// only while no channel has output waiting for the helper's window.
pub(crate) const HANDLE_QUEUE: usize = 10;

/// What a helper is called when its label has nothing showable in it.
const UNKNOWN_LABEL: &str = "unknown";

/// The configuration of the host's SSH server.
pub fn server_config(host_key: PrivateKey) -> Arc<Config> {
    let mut config = Config::default();
    config.preferred = preferred();
    config.keys = vec![host_key];
    config.event_buffer_size = HANDLE_QUEUE;
    config.methods = only(MethodKind::PublicKey);
    // Nothing to hide by waiting: every refusal takes the same path, and the
    // partial success after the public key must not be delayed.
    config.auth_rejection_time = std::time::Duration::ZERO;
    config.max_auth_attempts = usize::from(MAX_AUTH_FAILURES);
    config.keepalive_interval = Some(KEEPALIVE_INTERVAL);
    config.keepalive_max = KEEPALIVE_MAX;
    // Bounds a write the peer does not take. Well above the time the keepalives
    // need to give up (about 60 s), so that they report a silent peer. While a
    // write is blocked russh does not run the keepalives, and a dead peer is
    // then given up by this timeout, within 90 s.
    config.inactivity_timeout = Some(INACTIVITY_TIMEOUT);
    Arc::new(config)
}

/// A helper that proved its device key and presented the one-time secret.
pub(crate) struct Admitted {
    pub(crate) pending: Pending,
    pub(crate) device: DeviceKeyFingerprint,
    /// What it calls itself: untrusted, for display only.
    pub(crate) label: String,
    /// The code the host person has to type.
    pub(crate) code: VerificationCode,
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
    gate: Arc<Gate>,
    /// Only asked whether anyone is still listening.
    events: mpsc::Sender<HostEvent>,
    proven: Option<ProvenKey>,
    /// This connection holds the invite's one session.
    admitted: bool,
    admitted_signal: Option<oneshot::Sender<Admitted>>,
    channels: Channels,
    /// Where accepted requests go. `None` for a connection that runs none.
    requests: Option<mpsc::Sender<Request>>,
    /// The number of the last request; the next one has to be higher.
    last_seq: u64,
}

impl HostHandler {
    pub(crate) fn new(
        policy: Arc<dyn AdmissionPolicy>,
        invite: Arc<Mutex<InviteState>>,
        gate: Arc<Gate>,
        events: mpsc::Sender<HostEvent>,
        admitted_signal: oneshot::Sender<Admitted>,
        channels: Channels,
        requests: Option<mpsc::Sender<Request>>,
    ) -> Self {
        Self {
            policy,
            invite,
            gate,
            events,
            proven: None,
            admitted: false,
            admitted_signal: Some(admitted_signal),
            channels,
            requests,
            last_seq: 0,
        }
    }

    /// The `exec` request of a channel that has not had one.
    fn requested(
        &mut self,
        channel: ChannelId,
        payload: &[u8],
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        // The approval is what lets anything run.
        let (Some(approval), Some(requests)) = (self.gate.active(), &self.requests) else {
            return session.channel_failure(channel);
        };
        if !self.channels.is_open(channel) {
            return session.channel_failure(channel);
        }
        let header = if self.channels.had_early_data(channel) {
            Err(Refusal::TextTooEarly)
        } else {
            parse_header(payload)
        };
        // One sequence for commands, transfers and requests for information.
        let header = header.and_then(|header| {
            let seq = number(&header);
            (seq > self.last_seq)
                .then_some((seq, header))
                .ok_or(Refusal::OldNumber)
        });
        let refusal = match header {
            Ok((seq, header)) => {
                self.last_seq = seq;
                // Each request holds a place, so there is room for all.
                let handed_over = self
                    .channels
                    .begin(channel, approval, header)
                    .is_some_and(|request| requests.try_send(request).is_ok());
                if handed_over {
                    return session.channel_success(channel);
                }
                Refusal::Busy
            }
            Err(refusal) => refusal,
        };
        session.channel_failure(channel)?;
        self.channels.remove(channel);
        self.channels.refused();
        refuse_now(session, channel, refusal)
    }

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
        // Spent, or another connection's session is running: nothing is looked
        // at and nothing counted.
        if !invite.admits(now()) {
            return false;
        }
        // RFC 4252: a new user name discards what was authenticated before.
        let password = (user == proven.user && password.len() <= MAX_AUTH_PASSWORD_LEN)
            .then(|| AuthPassword::parse(password).ok())
            .flatten()
            .filter(|p| self.policy.admit(&proven.device, &p.secret) == Admission::Admitted);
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

        if self.events.is_closed() {
            // No live view, so no session.
            if let Ok(mut invite) = self.invite.lock() {
                invite.spend(SpendReason::HostClosed);
            }
            return false;
        }
        let Some(signal) = self.admitted_signal.take() else {
            return false;
        };
        let admitted = Admitted {
            pending: Pending::new(),
            device: proven.device,
            label: sanitise_label(&proven.user),
            code: password.code,
        };
        tracing::info!(device = %admitted.device, label = %admitted.label, "helper authenticated");
        // Pending from here, before the helper learns that it is in.
        self.gate.begin();
        // The receiver is gone only if the connection is being dropped.
        signal.send(admitted).is_ok()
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
// keyboard-interactive, certificates, every channel but a session channel, and
// every global request. The requests on a channel are named below because their
// default does not answer at all.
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

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let id = channel.id();
        // Nobody reads from it, and an unread channel stalls the SSH loop once
        // its queue is full. Requests and data arrive through this handler.
        drop(channel);
        let open = HeldOpen::new(reply);
        let Some(place) = self.channels.place() else {
            open.refuse().await;
            return Ok(());
        };
        match self.gate.offer(open) {
            Offered::Held => self.channels.open(id, place),
            Offered::Accept(open, approval) => {
                self.channels.open(id, place);
                open.accept(&approval).await;
            }
            Offered::Refuse(open) => open.refuse().await,
        }
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.requested(channel, data, session)
    }

    async fn window_adjusted(
        &mut self,
        _channel: ChannelId,
        new_size: u32,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        // `new_size` is what is left of the window after russh has sent what
        // waited for it.
        self.channels.progress.adjusted(new_size);
        Ok(())
    }

    /// Command text, the content of a file or acknowledgements. Data on a channel
    /// that takes none is discarded.
    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.channels.append(channel, data) == Appended::TooLong {
            self.channels.remove(channel);
            self.channels.refused();
            refuse_now(session, channel, Refusal::TooLong)?;
        }
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.end_of_text(channel);
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.remove(channel);
        Ok(())
    }

    async fn signal(
        &mut self,
        channel: ChannelId,
        _signal: Sig,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        // Every signal means the same here: kill the command, end the transfer.
        self.channels.cancel(channel);
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }

    async fn env_request(
        &mut self,
        channel: ChannelId,
        _variable_name: &str,
        _variable_value: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        _name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }

    async fn x11_request(
        &mut self,
        channel: ChannelId,
        _single_connection: bool,
        _x11_auth_protocol: &str,
        _x11_auth_cookie: &str,
        _x11_screen_number: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }
}

fn only(method: MethodKind) -> MethodSet {
    MethodSet::from([method].as_slice())
}

fn number(request: &transfer::Request) -> u64 {
    match request {
        transfer::Request::Command(header) => header.seq,
        transfer::Request::Push(header) => header.seq,
        transfer::Request::Pull(header) => header.seq,
        transfer::Request::Info(header) => header.seq,
    }
}

fn is_ed25519(key: &PublicKey) -> bool {
    key.algorithm() == Algorithm::Ed25519
}

/// The clock the invite is read by. Tokio's, so that tests can move it.
fn now() -> std::time::Instant {
    tokio::time::Instant::now().into_std()
}

/// Makes a label safe to show. The helper chooses it, and the host person reads
/// it while deciding on approval.
///
/// Kept are ASCII graphic characters and, beyond ASCII, what Unicode counts as
/// a letter or number, except the four Hangul fillers, which are letters that
/// show as blank. Each run of whitespace becomes one space, none at either end.
/// Everything else is dropped. At most [`MAX_LABEL_CHARS`] characters remain.
/// None if nothing is left.
///
/// Public so that a helper's program can show what the host person will see.
///
/// An allowlist, because a list of the invisible characters of Unicode is never
/// complete. The price: symbols, emoji and accents written as separate
/// combining characters are lost. (Vowel signs that Unicode counts as
/// alphabetic stay.)
pub fn cleaned_label(user: &str) -> Option<String> {
    let shown = |c: &char| {
        c.is_ascii_graphic()
            || (!c.is_ascii()
                && c.is_alphanumeric()
                && !matches!(c, '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}'))
    };
    let words: Vec<String> = user
        .split(char::is_whitespace)
        .map(|word| word.chars().filter(shown).collect::<String>())
        .filter(|word| !word.is_empty())
        .collect();
    let cut: String = words.join(" ").chars().take(MAX_LABEL_CHARS).collect();
    match cut.trim_end() {
        "" => None,
        label => Some(label.to_owned()),
    }
}

/// What the host person reads of a label: the [cleaned](cleaned_label) one, or
/// [`UNKNOWN_LABEL`] if nothing is left of it.
pub(crate) fn sanitise_label(user: &str) -> String {
    cleaned_label(user).unwrap_or_else(|| UNKNOWN_LABEL.to_owned())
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
        assert_eq!(sanitise_label("Zoë 🙂"), "Zoë");
    }

    /// The app shows a helper the one, and the host person sees the other.
    #[test]
    fn a_cleaned_label_is_what_the_approval_shows() {
        let long = "a b".repeat(40);
        for (user, cleaned) in [
            ("anna@laptop", Some("anna@laptop")),
            (" Jörg \t\n M. ", Some("Jörg M.")),
            ("an\u{200b}na\u{202e}\u{1b}[2J", Some("anna[2J")),
            ("王小明 🙂", Some("王小明")),
            (&long, Some(long[..64].trim_end())),
            // Typed, and not for want of a name.
            (UNKNOWN_LABEL, Some(UNKNOWN_LABEL)),
            ("", None),
            (" \u{a0}\n", None),
            ("🙂", None),
            ("\u{3164}", None),
        ] {
            assert_eq!(cleaned_label(user).as_deref(), cleaned, "{user:?}");
            let shown = cleaned.unwrap_or(UNKNOWN_LABEL);
            assert_eq!(sanitise_label(user), shown, "{user:?}");
        }
    }

    #[test]
    fn invisible_characters_are_dropped() {
        let invisible = [
            '\u{00ad}',
            '\u{034f}',
            '\u{115f}',
            '\u{1160}',
            '\u{180e}',
            '\u{200b}',
            '\u{200c}',
            '\u{200d}',
            '\u{2060}',
            '\u{2061}',
            '\u{2064}',
            '\u{206a}',
            '\u{2800}',
            '\u{3164}',
            '\u{fe0f}',
            '\u{feff}',
            '\u{ffa0}',
            '\u{e0041}',
        ];
        for c in invisible {
            assert_eq!(sanitise_label(&c.to_string()), UNKNOWN_LABEL, "{c:?}");
            assert_eq!(sanitise_label(&format!("{c} {c}")), UNKNOWN_LABEL, "{c:?}");
            assert_eq!(sanitise_label(&format!("a{c}b")), "ab", "{c:?}");
        }
    }

    /// Unicode's `Default_Ignorable_Code_Point`: what a renderer may show as
    /// nothing at all.
    #[test]
    fn no_default_ignorable_character_survives() {
        let ranges = [
            0xad..=0xad,
            0x34f..=0x34f,
            0x61c..=0x61c,
            0x115f..=0x1160,
            0x17b4..=0x17b5,
            0x180b..=0x180f,
            0x200b..=0x200f,
            0x202a..=0x202e,
            0x2060..=0x206f,
            0x3164..=0x3164,
            0xfe00..=0xfe0f,
            0xfeff..=0xfeff,
            0xffa0..=0xffa0,
            0xfff0..=0xfff8,
            0x1bca0..=0x1bca3,
            0x1d173..=0x1d17a,
            0xe0000..=0xe0fff,
        ];
        for c in ranges.into_iter().flatten().filter_map(char::from_u32) {
            assert_eq!(sanitise_label(&c.to_string()), UNKNOWN_LABEL, "{c:?}");
        }
    }

    #[test]
    fn ordinary_names_are_unchanged() {
        for name in ["anna@laptop", "Jörg Müller", "王小明", "R2-D2 (test)"] {
            assert_eq!(sanitise_label(name), name);
        }
    }

    #[test]
    fn whitespace_collapses_to_single_spaces() {
        assert_eq!(
            sanitise_label(" \t anna \n\u{a0}\u{3000} \u{200b} smith\r\n"),
            "anna smith"
        );
        for blank in ["", " ", "\t\n", "\u{a0}\u{3000}"] {
            assert_eq!(sanitise_label(blank), UNKNOWN_LABEL, "{blank:?}");
        }
    }

    #[test]
    fn a_long_label_is_cut_between_characters() {
        assert_eq!(sanitise_label(&"a".repeat(100)), "a".repeat(64));
        let multibyte = format!("{}{}", "a".repeat(63), "王".repeat(7));
        assert_eq!(sanitise_label(&multibyte), format!("{}王", "a".repeat(63)));
        // No space is left at the cut.
        let spaced = format!("{} b", "a".repeat(63));
        assert_eq!(sanitise_label(&spaced), "a".repeat(63));
        let hidden = format!("{}anna", "\u{200b}".repeat(64));
        assert_eq!(sanitise_label(&hidden), "anna");
    }

    /// russh gives up after `KEEPALIVE_MAX + 1` intervals of silence. The
    /// inactivity timeout must not be able to get there first.
    #[test]
    fn keepalives_give_up_before_the_inactivity_timeout() {
        let config = server_config(
            PrivateKey::random(&mut russh::keys::key::safe_rng(), Algorithm::Ed25519).unwrap(),
        );
        let keepalives_give_up =
            config.keepalive_interval.unwrap() * u32::try_from(config.keepalive_max + 1).unwrap();
        assert!(config.inactivity_timeout.unwrap() >= keepalives_give_up + KEEPALIVE_INTERVAL);
    }
}
