//! The invite codec.
//!
//! `"rs1."` followed by unpadded base64url of: version `0x01`, session ID (16),
//! one-time secret (32), host key fingerprint (32), token length (`u8`, 0 for
//! none), token, relay URL length (`u16`, big endian), relay URL, and the first
//! 4 bytes of SHA-256 over everything before them.
//!
//! The checksum catches damage in transit. It is not authentication: anyone can
//! write an invite.

use data_encoding::BASE64URL_NOPAD;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::ids::{
    AccessToken, HostKeyFingerprint, OneTimeSecret, RelayUrl, RelayUrlError, SessionId,
};
use crate::limits::{
    FINGERPRINT_LEN, MAX_ACCESS_TOKEN_LEN, MAX_INVITE_LEN, MAX_RELAY_URL_LEN, SECRET_LEN,
    SESSION_ID_LEN,
};

const PREFIX: &str = "rs1.";
const VERSION: u8 = 1;
const CHECKSUM_LEN: usize = 4;

// The length fields of the wire form must be able to hold the limits.
const _: () = assert!(MAX_ACCESS_TOKEN_LEN <= u8::MAX as usize);
const _: () = assert!(MAX_RELAY_URL_LEN <= u16::MAX as usize);

/// Everything the helper needs to reach and authenticate one host.
#[derive(Debug, PartialEq, Eq)]
pub struct Invite {
    /// The relay both sides connect to.
    pub relay: RelayUrl,
    /// Admission to that relay, if it asks for one.
    pub access_token: Option<AccessToken>,
    /// The session to join at the relay.
    pub session_id: SessionId,
    /// The only host key the helper may accept.
    pub host_key: HostKeyFingerprint,
    /// Authenticates the helper, once.
    pub secret: OneTimeSecret,
}

/// Why a text could not be used as an invite. Never quotes the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InviteError {
    /// Something else was pasted: the text does not start like an invite.
    #[error("this is not a reachshell invite")]
    NotAnInvite,
    /// Changed or cut off on the way.
    #[error("the invite is damaged; copy the whole text and try again")]
    Damaged,
    /// Written by a version of reachshell this one does not understand.
    #[error("the invite has version {0}, which this version of reachshell does not understand")]
    UnsupportedVersion(u8),
    /// More than [`MAX_INVITE_LEN`] characters.
    #[error("the text is too long to be an invite")]
    TooLong,
    /// The relay address in the invite is not acceptable.
    #[error("the invite names a relay address that is not allowed")]
    BadRelay(#[from] RelayUrlError),
}

impl Invite {
    /// The text the host person hands to the helper. It contains the secret,
    /// so it is wiped on drop.
    pub fn encode(&self) -> Zeroizing<String> {
        let token = self.access_token.as_ref().map_or("", AccessToken::expose);
        let url = self.relay.as_str();
        let len = 1
            + SESSION_ID_LEN
            + SECRET_LEN
            + FINGERPRINT_LEN
            + 1
            + token.len()
            + 2
            + url.len()
            + CHECKSUM_LEN;
        // Sized once: a growing buffer would leave copies of the secret behind.
        let mut bytes = Zeroizing::new(Vec::with_capacity(len));
        bytes.push(VERSION);
        bytes.extend_from_slice(self.session_id.as_bytes());
        bytes.extend_from_slice(self.secret.expose());
        bytes.extend_from_slice(&self.host_key.0);
        // Both lengths fit: the types enforce limits that are asserted above.
        bytes.push(token.len() as u8);
        bytes.extend_from_slice(token.as_bytes());
        bytes.extend_from_slice(&(url.len() as u16).to_be_bytes());
        bytes.extend_from_slice(url.as_bytes());
        let digest = Sha256::digest(bytes.as_slice());
        bytes.extend(digest.iter().take(CHECKSUM_LEN));

        // Sized once, for the same reason.
        let mut text = Zeroizing::new(String::with_capacity(
            PREFIX.len() + BASE64URL_NOPAD.encode_len(len),
        ));
        text.push_str(PREFIX);
        BASE64URL_NOPAD.encode_append(&bytes, &mut text);
        text
    }

    /// Reads an invite as pasted, ignoring the line breaks, quoting and
    /// invisible characters that chat and mail programs add.
    pub fn decode(text: &str) -> Result<Invite, InviteError> {
        let cleaned = clean(text)?;
        let encoded = cleaned
            .strip_prefix(PREFIX)
            .ok_or(InviteError::NotAnInvite)?;
        // From here on the text claims to be an invite, so a fault is damage.
        // Decoding into our own buffer means a failure leaves no unwiped copy.
        let len = BASE64URL_NOPAD
            .decode_len(encoded.len())
            .map_err(|_| InviteError::Damaged)?;
        let mut bytes = Zeroizing::new(vec![0; len]);
        let written = BASE64URL_NOPAD
            .decode_mut(encoded.as_bytes(), &mut bytes)
            .map_err(|_| InviteError::Damaged)?;
        let bytes = bytes.get(..written).ok_or(InviteError::Damaged)?;

        // Nothing is interpreted before the checksum has been verified.
        let split = bytes
            .len()
            .checked_sub(CHECKSUM_LEN)
            .ok_or(InviteError::Damaged)?;
        let (body, checksum) = bytes.split_at_checked(split).ok_or(InviteError::Damaged)?;
        if Sha256::digest(body).get(..CHECKSUM_LEN) != Some(checksum) {
            return Err(InviteError::Damaged);
        }

        let mut fields = Fields(body);
        let [version] = *fields.array()?;
        if version != VERSION {
            return Err(InviteError::UnsupportedVersion(version));
        }
        let session_id = SessionId::from_bytes(*fields.array()?);
        let secret = OneTimeSecret::from_bytes(*fields.array()?);
        let host_key = HostKeyFingerprint(*fields.array()?);

        let [token_len] = *fields.array()?;
        let token_len = usize::from(token_len);
        if token_len > MAX_ACCESS_TOKEN_LEN {
            return Err(InviteError::Damaged);
        }
        let access_token = match fields.take(token_len)? {
            [] => None,
            token => Some(AccessToken::parse(utf8(token)?).map_err(|_| InviteError::Damaged)?),
        };

        let url_len = usize::from(u16::from_be_bytes(*fields.array()?));
        if url_len > MAX_RELAY_URL_LEN {
            return Err(RelayUrlError::TooLong.into());
        }
        let relay = RelayUrl::parse(utf8(fields.take(url_len)?)?)?;
        if !fields.0.is_empty() {
            return Err(InviteError::Damaged);
        }

        Ok(Invite {
            relay,
            access_token,
            session_id,
            host_key,
            secret,
        })
    }
}

/// Whitespace, quoting and invisible characters that may be added to a pasted
/// invite. None of them can be part of one.
fn is_mangling(c: char) -> bool {
    c.is_ascii_whitespace()
        || matches!(c, '"' | '\'' | '`' | '<' | '>')
        // Typographic quotes (high and low) and guillemets (double and single).
        || matches!(c, '\u{2018}'..='\u{201A}' | '\u{201C}'..='\u{201E}')
        || matches!(c, '\u{AB}' | '\u{BB}' | '\u{2039}' | '\u{203A}')
        // No-break space, zero-width characters, word joiner, byte order mark.
        || matches!(c, '\u{A0}' | '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}')
}

/// Drops [`is_mangling`] characters, stopping at the length limit.
fn clean(text: &str) -> Result<Zeroizing<String>, InviteError> {
    let mut cleaned = Zeroizing::new(String::with_capacity(MAX_INVITE_LEN));
    for c in text.chars() {
        if is_mangling(c) {
            continue;
        }
        // All ASCII from here on, so `len` counts characters.
        if !c.is_ascii() {
            // The prefix, if there is one, has been read by now.
            return Err(if cleaned.starts_with(PREFIX) {
                InviteError::Damaged
            } else {
                InviteError::NotAnInvite
            });
        }
        if cleaned.len() >= MAX_INVITE_LEN {
            return Err(InviteError::TooLong);
        }
        cleaned.push(c);
    }
    Ok(cleaned)
}

fn utf8(bytes: &[u8]) -> Result<&str, InviteError> {
    core::str::from_utf8(bytes).map_err(|_| InviteError::Damaged)
}

/// The bytes not yet read. Running short means the invite is damaged.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], InviteError> {
        let (field, rest) = self.0.split_at_checked(len).ok_or(InviteError::Damaged)?;
        self.0 = rest;
        Ok(field)
    }

    fn array<const N: usize>(&mut self) -> Result<&'a [u8; N], InviteError> {
        self.take(N)?.try_into().map_err(|_| InviteError::Damaged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{
        AccessToken, HostKeyFingerprint, OneTimeSecret, RelayUrl, RelayUrlError, SessionId,
    };
    use crate::limits::{MAX_ACCESS_TOKEN_LEN, MAX_INVITE_LEN, MAX_RELAY_URL_LEN};
    use data_encoding::BASE64URL_NOPAD;
    use proptest::prelude::*;
    use sha2::{Digest, Sha256};

    fn sample() -> Invite {
        Invite {
            relay: RelayUrl::parse("wss://relay.example.com/ws").unwrap(),
            access_token: Some(AccessToken::parse("relay-token").unwrap()),
            session_id: SessionId::from_bytes([1; 16]),
            host_key: HostKeyFingerprint([2; 32]),
            secret: OneTimeSecret::from_bytes([3; 32]),
        }
    }

    fn arb_invite() -> impl Strategy<Value = Invite> {
        let relay =
            "wss://[a-z]{1,20}(\\.[a-z]{1,10}){0,3}(:[1-9][0-9]{0,3})?(/[a-zA-Z0-9_.-]{0,40}){0,3}";
        (
            relay,
            proptest::option::of("[!-~]{1,128}"),
            any::<[u8; 16]>(),
            any::<[u8; 32]>(),
            any::<[u8; 32]>(),
        )
            .prop_map(|(relay, token, session, host_key, secret)| Invite {
                relay: RelayUrl::parse(&relay).unwrap(),
                access_token: token.map(|t| AccessToken::parse(&t).unwrap()),
                session_id: SessionId::from_bytes(session),
                host_key: HostKeyFingerprint(host_key),
                secret: OneTimeSecret::from_bytes(secret),
            })
    }

    /// Wraps a body in a valid checksum, base64 and prefix.
    fn wire(body: &[u8]) -> String {
        let mut bytes = body.to_vec();
        bytes.extend_from_slice(&Sha256::digest(body)[..4]);
        format!("rs1.{}", BASE64URL_NOPAD.encode(&bytes))
    }

    /// A hand-built body, independent of `encode`.
    fn body(version: u8, token: &[u8], url: &[u8]) -> Vec<u8> {
        let mut body = vec![version];
        body.extend_from_slice(&[1; 16]);
        body.extend_from_slice(&[3; 32]);
        body.extend_from_slice(&[2; 32]);
        body.push(u8::try_from(token.len()).unwrap());
        body.extend_from_slice(token);
        body.extend_from_slice(&u16::try_from(url.len()).unwrap().to_be_bytes());
        body.extend_from_slice(url);
        body
    }

    /// Damage inside the prefix leaves nothing that says "this was an invite".
    fn expected_for_damage_at(position: usize) -> InviteError {
        if position < "rs1.".len() {
            InviteError::NotAnInvite
        } else {
            InviteError::Damaged
        }
    }

    const URL: &[u8] = b"wss://relay.example.com/ws";

    #[test]
    fn round_trip() {
        let i = sample();
        assert_eq!(Invite::decode(&i.encode()).unwrap(), i);
    }

    #[test]
    fn encoded_text_is_wiped_on_drop() {
        let text: zeroize::Zeroizing<String> = sample().encode();
        assert_eq!(Invite::decode(&text), Ok(sample()));
    }

    #[test]
    fn wire_form_is_as_specified() {
        assert_eq!(*sample().encode(), wire(&body(1, b"relay-token", URL)));
    }

    #[test]
    fn round_trip_without_token_and_at_maximum_size() {
        let mut i = sample();
        i.access_token = None;
        assert_eq!(Invite::decode(&i.encode()).unwrap(), i);
        i.access_token = Some(AccessToken::parse(&"t".repeat(MAX_ACCESS_TOKEN_LEN)).unwrap());
        let url = format!("wss://h/{}", "a".repeat(MAX_RELAY_URL_LEN - 8));
        i.relay = RelayUrl::parse(&url).unwrap();
        let text = i.encode();
        assert!(text.len() <= MAX_INVITE_LEN);
        assert_eq!(Invite::decode(&text).unwrap(), i);
    }

    /// A buffer that had to grow leaves a copy of the secret behind in freed
    /// memory, and one larger than needed shows that it was not sized for what
    /// goes in.
    #[test]
    fn encoding_sizes_its_buffer_for_exactly_the_invite() {
        let mut invite = sample();
        for (token, path) in [(0, 1), (1, 40), (MAX_ACCESS_TOKEN_LEN, 400)] {
            invite.access_token =
                (token > 0).then(|| AccessToken::parse(&"t".repeat(token)).unwrap());
            invite.relay = RelayUrl::parse(&format!("wss://h/{}", "a".repeat(path))).unwrap();
            let text = invite.encode();
            assert_eq!(text.capacity(), text.len(), "token {token}, path {path}");
        }
    }

    #[test]
    fn starts_with_prefix() {
        assert!(sample().encode().starts_with("rs1."));
    }

    #[test]
    fn tolerates_chat_mangling() {
        let e = sample().encode();
        let wrapped = format!("  \"{}\n{}\"\r\n", &e[..40], &e[40..]);
        assert_eq!(Invite::decode(&wrapped).unwrap(), sample());
        let quoted = format!("<`'r s1.\t{}'`>\x0c", &e[4..]);
        assert_eq!(Invite::decode(&quoted).unwrap(), sample());
    }

    #[test]
    fn tolerates_typographic_and_invisible_characters() {
        let e = sample().encode();
        for added in [
            '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{AB}', '\u{BB}', '\u{200B}',
            '\u{200C}', '\u{200D}', '\u{2060}', '\u{A0}', '\u{FEFF}', '\u{201E}', '\u{201A}',
            '\u{2039}', '\u{203A}',
        ] {
            // Around the text, inside the prefix and inside the payload.
            let mangled = format!(
                "{added}{}{added}{}{added}{}{added}",
                &e[..2],
                &e[2..40],
                &e[40..]
            );
            assert_eq!(
                Invite::decode(&mangled),
                Ok(sample()),
                "U+{:04X}",
                u32::from(added)
            );
        }
    }

    #[test]
    fn tolerates_low_and_angle_quotes_around_the_invite() {
        let e = sample().encode();
        for (open, close) in [
            ('\u{201E}', '\u{201C}'),
            ('\u{201A}', '\u{2018}'),
            ('\u{2039}', '\u{203A}'),
        ] {
            let quoted = format!("{open}{}{close}", &e[..]);
            assert_eq!(Invite::decode(&quoted), Ok(sample()), "{quoted:.1}");
        }
    }

    #[test]
    fn stripped_characters_do_not_count_toward_the_limit() {
        let padded = format!("{}{}", &sample().encode()[..], "\u{200B}".repeat(3000));
        assert_eq!(Invite::decode(&padded), Ok(sample()));
        let long = "rs1.".to_owned() + &"A\u{200B}".repeat(MAX_INVITE_LEN);
        assert_eq!(Invite::decode(&long), Err(InviteError::TooLong));
    }

    #[test]
    fn one_flipped_char_is_damaged() {
        let e = sample().encode();
        for position in 0..e.len() {
            for replacement in ['A', 'B', '_', '!', 'é'] {
                let mut chars: Vec<char> = e.chars().collect();
                if chars[position] == replacement {
                    continue;
                }
                chars[position] = replacement;
                let damaged: String = chars.into_iter().collect();
                assert_eq!(
                    Invite::decode(&damaged),
                    Err(expected_for_damage_at(position)),
                    "position {position} {replacement}"
                );
            }
        }
    }

    #[test]
    fn every_truncation_is_rejected() {
        let e = sample().encode();
        for end in 0..e.len() {
            assert_eq!(
                Invite::decode(&e[..end]),
                Err(expected_for_damage_at(end)),
                "length {end}"
            );
        }
    }

    #[test]
    fn other_text_is_not_an_invite() {
        for text in ["", "hello", "rs1", "rs2.AAAA", "RS1.AAAA", "é", "rsé1.AAAA"] {
            assert_eq!(
                Invite::decode(text),
                Err(InviteError::NotAnInvite),
                "{text}"
            );
        }
    }

    #[test]
    fn broken_text_after_the_prefix_is_damaged() {
        // Empty, impossible length, trailing bits, padding, stray characters.
        for text in [
            "rs1.",
            "rs1.A",
            "rs1.AB",
            "rs1.AA=A",
            "rs1.AAA!",
            "rs1.é",
            "rs1.AA€A",
        ] {
            assert_eq!(Invite::decode(text), Err(InviteError::Damaged), "{text}");
        }
    }

    #[test]
    fn rejects_plain_ws_to_public_host() {
        let r = Invite::decode(&wire(&body(1, b"", b"ws://example.com")));
        assert_eq!(r, Err(InviteError::BadRelay(RelayUrlError::InsecureRemote)));
    }

    #[test]
    fn rejects_longer_than_limit() {
        let long = "rs1.".to_owned() + &"A".repeat(3000);
        assert_eq!(Invite::decode(&long), Err(InviteError::TooLong));
    }

    #[test]
    fn limit_counts_characters_after_cleaning() {
        let at_limit = "rs1.".to_owned() + &"A".repeat(MAX_INVITE_LEN - 4);
        assert_ne!(Invite::decode(&at_limit), Err(InviteError::TooLong));
        assert_eq!(Invite::decode(&(at_limit + "A")), Err(InviteError::TooLong));
        let padded = format!("{}{}", &sample().encode()[..], " ".repeat(3000));
        assert_eq!(Invite::decode(&padded).unwrap(), sample());
    }

    #[test]
    fn unknown_version_is_reported() {
        let r = Invite::decode(&wire(&body(2, b"", URL)));
        assert_eq!(r, Err(InviteError::UnsupportedVersion(2)));
        // A later version need not share this layout.
        let r = Invite::decode(&wire(&[9]));
        assert_eq!(r, Err(InviteError::UnsupportedVersion(9)));
    }

    #[test]
    fn well_checksummed_but_malformed_is_rejected() {
        let good = body(1, b"tok", URL);
        for end in 0..good.len() {
            assert_eq!(
                Invite::decode(&wire(&good[..end])),
                Err(InviteError::Damaged),
                "length {end}"
            );
        }
        let mut trailing = good;
        trailing.push(0);
        let long_token = [b'a'; MAX_ACCESS_TOKEN_LEN + 1];
        for bad in [
            trailing,
            body(1, &long_token, URL),
            body(1, b"a b", URL),
            body(1, &[0xff], URL),
            body(1, b"", &[0xff]),
        ] {
            assert_eq!(Invite::decode(&wire(&bad)), Err(InviteError::Damaged));
        }
        let long_url = [b'a'; MAX_RELAY_URL_LEN + 1];
        assert_eq!(
            Invite::decode(&wire(&body(1, b"", &long_url))),
            Err(InviteError::BadRelay(RelayUrlError::TooLong))
        );
    }

    #[test]
    fn debug_shows_no_secret() {
        let shown = format!("{:?}", sample());
        assert!(shown.contains("OneTimeSecret(<redacted>)"));
        assert!(shown.contains("AccessToken(<redacted>)"));
        assert!(!shown.contains("relay-token"));
        assert!(!shown.contains("3, 3, 3"));
    }

    proptest! {
        #[test]
        fn decode_never_panics(s in ".*") {
            let _ = Invite::decode(&s);
        }

        // Random text never gets past the checksum, so reach the field parser directly.
        #[test]
        fn decode_never_panics_on_checksummed_bytes(
            tail in proptest::collection::vec(any::<u8>(), 0..800),
            keep in 0usize..100,
        ) {
            let mut bytes = body(1, b"tok", URL);
            bytes.truncate(keep);
            bytes.extend(tail);
            let _ = Invite::decode(&wire(&bytes));
        }

        #[test]
        fn round_trip_any(i in arb_invite()) {
            prop_assert_eq!(Invite::decode(&i.encode()).unwrap(), i);
        }
    }
}
