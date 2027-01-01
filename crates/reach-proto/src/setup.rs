//! The setup text codec.
//!
//! `"rss1."` followed by unpadded base64url of: version `0x01`, token length
//! (`u8`, 0 for none), token, relay URL length (`u16`, big endian), relay URL,
//! and the first 4 bytes of SHA-256 over everything before them.
//!
//! The checksum catches damage in transit. It is not authentication: anyone can
//! write a setup text, and one names whatever relay its writer chose. Base64
//! hides nothing: who has the text has the access token.

use zeroize::Zeroizing;

use crate::ids::{AccessToken, RelayUrl, RelayUrlError};
use crate::invite;
use crate::limits::{MAX_ACCESS_TOKEN_LEN, MAX_RELAY_URL_LEN, MAX_SETUP_TEXT_LEN};
use crate::pasted::{self, CHECKSUM_LEN, Fault, Fields, Stopped};

/// How a setup text starts. The digit is the version.
pub const SETUP_PREFIX: &str = "rss1.";
const VERSION: u8 = 1;

/// The largest setup text before base64.
const MAX_BYTES: usize = 1 + 1 + MAX_ACCESS_TOKEN_LEN + 2 + MAX_RELAY_URL_LEN + CHECKSUM_LEN;
const _: () = assert!(MAX_BYTES == 648);
const _: () = assert!(SETUP_PREFIX.len() + (MAX_BYTES * 4).div_ceil(3) <= MAX_SETUP_TEXT_LEN);

/// Which relay the app uses. It gives nobody access to a host.
#[derive(Debug, PartialEq, Eq)]
pub struct RelaySetup {
    /// The relay to connect to.
    pub relay: RelayUrl,
    /// Admission to that relay, if it asks for one.
    pub access_token: Option<AccessToken>,
}

/// Why a text could not be used as a setup text. Never quotes the text.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SetupError {
    /// An invite was pasted.
    #[error("this is an invite, not a setup text; a setup text starts with rss1.")]
    AnInvite,
    /// Something else was pasted: the text does not start like a setup text.
    #[error("this is not a setup text; a setup text starts with rss1.")]
    NotASetupText,
    /// Changed or cut off on the way.
    #[error("the setup text is damaged; copy the whole text and try again")]
    Damaged,
    /// Written by a version of reachshell this one does not understand.
    #[error("the setup text has version {0}, which this version of reachshell does not understand")]
    UnsupportedVersion(u8),
    /// More than [`MAX_SETUP_TEXT_LEN`] characters.
    #[error("the text is too long to be a setup text")]
    TooLong,
    /// The relay address in the setup text is not acceptable.
    #[error("the setup text names a relay address that is not allowed")]
    BadRelay(#[from] RelayUrlError),
}

impl From<Fault> for SetupError {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Damaged => Self::Damaged,
            Fault::BadRelay(error) => Self::BadRelay(error),
        }
    }
}

impl RelaySetup {
    /// The text the helper hands to the host person. It contains the access
    /// token, so it is wiped on drop.
    pub fn encode(&self) -> Zeroizing<String> {
        let token = self.access_token.as_ref().map_or("", AccessToken::expose);
        let url = self.relay.as_str();
        // Both lengths fit: the types enforce limits that `pasted` asserts to.
        pasted::seal(
            SETUP_PREFIX,
            &[
                &[VERSION, token.len() as u8],
                token.as_bytes(),
                &(url.len() as u16).to_be_bytes(),
                url.as_bytes(),
            ],
        )
    }

    /// Reads a setup text as pasted, ignoring the line breaks, quoting and
    /// invisible characters that chat and mail programs add.
    pub fn decode(text: &str) -> Result<Self, SetupError> {
        let (cleaned, stopped) = pasted::clean(text, MAX_SETUP_TEXT_LEN);
        // What the text is comes before what is wrong with it: an invite or a
        // later version need not keep to the limit of this one.
        if cleaned.starts_with(invite::PREFIX) {
            return Err(SetupError::AnInvite);
        }
        let encoded = cleaned.strip_prefix(SETUP_PREFIX);
        if encoded.is_none()
            && let Some(version) = version_in_prefix(&cleaned)
        {
            return Err(SetupError::UnsupportedVersion(version));
        }
        match stopped {
            Some(Stopped::TooLong) => return Err(SetupError::TooLong),
            Some(Stopped::ForeignCharacter) if encoded.is_some() => {
                return Err(SetupError::Damaged);
            }
            Some(Stopped::ForeignCharacter) | None => {}
        }
        // From here on the text claims to be a setup text, so a fault is damage.
        let body = pasted::open(encoded.ok_or(SetupError::NotASetupText)?)?;

        let mut fields = Fields(&body);
        let [version] = *fields.array()?;
        if version != VERSION {
            return Err(SetupError::UnsupportedVersion(version));
        }
        let (relay, access_token) = fields.relay_at_the_end()?;
        Ok(Self {
            relay,
            access_token,
        })
    }
}

/// The version that a text starting with `rss`, a number and a dot claims. No
/// version has a number that a version byte cannot hold, or starts with a zero.
fn version_in_prefix(cleaned: &str) -> Option<u8> {
    let (number, _) = cleaned.strip_prefix("rss")?.split_once('.')?;
    // `u8::from_str` alone would also take a leading `+`.
    if number.starts_with(['0', '+']) {
        return None;
    }
    number.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{AccessToken, RelayUrl, RelayUrlError};
    use crate::invite::{Invite, InviteError};
    use crate::limits::{MAX_ACCESS_TOKEN_LEN, MAX_RELAY_URL_LEN, MAX_SETUP_TEXT_LEN};
    use data_encoding::BASE64URL_NOPAD;
    use proptest::prelude::*;
    use sha2::{Digest, Sha256};

    const URL: &[u8] = b"wss://relay.example.com/ws";

    fn sample() -> RelaySetup {
        RelaySetup {
            relay: RelayUrl::parse("wss://relay.example.com/ws").unwrap(),
            access_token: Some(AccessToken::parse("relay-token").unwrap()),
        }
    }

    fn largest() -> RelaySetup {
        let url = format!("wss://h/{}", "a".repeat(MAX_RELAY_URL_LEN - 8));
        RelaySetup {
            relay: RelayUrl::parse(&url).unwrap(),
            access_token: Some(AccessToken::parse(&"t".repeat(MAX_ACCESS_TOKEN_LEN)).unwrap()),
        }
    }

    fn arb_setup() -> impl Strategy<Value = RelaySetup> {
        let relay =
            "wss://[a-z]{1,20}(\\.[a-z]{1,10}){0,3}(:[1-9][0-9]{0,3})?(/[a-zA-Z0-9_.-]{0,40}){0,3}";
        (relay, proptest::option::of("[!-~]{1,128}")).prop_map(|(relay, token)| RelaySetup {
            relay: RelayUrl::parse(&relay).unwrap(),
            access_token: token.map(|t| AccessToken::parse(&t).unwrap()),
        })
    }

    /// Wraps a body in a valid checksum, base64 and prefix.
    fn wire(body: &[u8]) -> String {
        let mut bytes = body.to_vec();
        bytes.extend_from_slice(&Sha256::digest(body)[..4]);
        format!("rss1.{}", BASE64URL_NOPAD.encode(&bytes))
    }

    /// A hand-built body, independent of `encode`.
    fn body(version: u8, token: &[u8], url: &[u8]) -> Vec<u8> {
        let mut body = vec![version, u8::try_from(token.len()).unwrap()];
        body.extend_from_slice(token);
        body.extend_from_slice(&u16::try_from(url.len()).unwrap().to_be_bytes());
        body.extend_from_slice(url);
        body
    }

    #[test]
    fn the_wire_form_is_what_the_design_says() {
        let mut by_hand = b"\x01\x0brelay-token\x00\x1awss://relay.example.com/ws".to_vec();
        assert_eq!(by_hand, body(1, b"relay-token", URL));
        // Not `assert_eq!`: that would print a whole setup text.
        let is_as_by_hand = *sample().encode() == wire(&by_hand);
        assert!(is_as_by_hand, "another text with a token");
        let mut setup = sample();
        setup.access_token = None;
        by_hand = b"\x01\x00\x00\x1awss://relay.example.com/ws".to_vec();
        let is_as_by_hand = *setup.encode() == wire(&by_hand);
        assert!(is_as_by_hand, "another text without a token");
    }

    #[test]
    fn round_trip_with_and_without_a_token() {
        let mut setup = sample();
        assert_eq!(RelaySetup::decode(&setup.encode()), Ok(sample()));
        setup.access_token = None;
        assert_eq!(RelaySetup::decode(&setup.encode()), Ok(setup));
    }

    #[test]
    fn the_largest_setup_text_fits() {
        let text = largest().encode();
        assert_eq!(text.len(), 869);
        assert_eq!(RelaySetup::decode(&text), Ok(largest()));
    }

    #[test]
    fn an_invite_is_named_as_one() {
        // Whatever else is wrong with it.
        let long = format!("rs1.{}", "A".repeat(2 * MAX_SETUP_TEXT_LEN));
        for text in ["rs1.", "rs1.AAAA", " \"rs1.\nAAAA\"", "rs1.é", &long] {
            assert_eq!(
                RelaySetup::decode(text),
                Err(SetupError::AnInvite),
                "{text:.20}"
            );
        }
    }

    #[test]
    fn the_invite_codec_names_a_setup_text() {
        let text = sample().encode();
        let mangled = format!("\u{201E}{}\n{}\u{201C}", &text[..3], &text[3..]);
        let long = format!("rss1.{}", "A".repeat(3000));
        for text in [&text[..], &mangled, "rss1.", "rss1.é", &long] {
            assert_eq!(
                Invite::decode(text),
                Err(InviteError::ASetupText),
                "{text:.20}"
            );
        }
        assert_eq!(
            InviteError::ASetupText.to_string(),
            "this is a setup text, not an invite; ask the person at the host for the invite, \
             which starts with rs1."
        );
    }

    #[test]
    fn other_text_is_not_a_setup_text() {
        for text in [
            "",
            "hello",
            "é",
            "wss://relay.example.com/ws",
            "rss",
            "rss1",
            "rss.AAAA",
            "RSS1.AAAA",
            "rssé1.AAAA",
            "rss1é.AAAA",
            "rssx.AAAA",
            "rss+2.AAAA",
            "rss-1.AAAA",
            "rs2.AAAA",
            "xrss1.AAAA",
            // No version byte can say these.
            "rss01.AAAA",
            "rss256.AAAA",
            "rss99999999999999999999999.AAAA",
        ] {
            assert_eq!(
                RelaySetup::decode(text),
                Err(SetupError::NotASetupText),
                "{text}"
            );
        }
    }

    #[test]
    fn rss2_and_a_version_byte_of_2_are_a_newer_version() {
        // A later version need not share the layout, the limit or the characters.
        let long = format!("rss2.{}", "A".repeat(2 * MAX_SETUP_TEXT_LEN));
        for text in ["rss2.", "rss2.AAAA", "rss2.é", &long, &wire(&[2])] {
            assert_eq!(
                RelaySetup::decode(text),
                Err(SetupError::UnsupportedVersion(2)),
                "{text:.20}"
            );
        }
        assert_eq!(
            RelaySetup::decode(&wire(&body(2, b"", URL))),
            Err(SetupError::UnsupportedVersion(2))
        );
        assert_eq!(
            RelaySetup::decode("rss12.AAAA"),
            Err(SetupError::UnsupportedVersion(12))
        );
    }

    #[test]
    fn every_changed_character_is_damage_or_refused() {
        let text = sample().encode();
        for position in 0..text.len() {
            for replacement in ['A', 'B', '_', '!', 'é', '2'] {
                let mut chars: Vec<char> = text.chars().collect();
                if chars[position] == replacement {
                    continue;
                }
                chars[position] = replacement;
                let changed: String = chars.into_iter().collect();
                let expected = match (position, replacement) {
                    (3, '2') => SetupError::UnsupportedVersion(2),
                    (0..5, _) => SetupError::NotASetupText,
                    _ => SetupError::Damaged,
                };
                assert_eq!(
                    RelaySetup::decode(&changed),
                    Err(expected),
                    "position {position} {replacement}"
                );
            }
        }
    }

    #[test]
    fn every_truncation_is_refused() {
        let text = sample().encode();
        for end in 0..text.len() {
            let expected = if end < 5 {
                SetupError::NotASetupText
            } else {
                SetupError::Damaged
            };
            assert_eq!(
                RelaySetup::decode(&text[..end]),
                Err(expected),
                "length {end}"
            );
        }
        // Cut before the checksum was made.
        let whole = body(1, b"tok", URL);
        for end in 0..whole.len() {
            assert_eq!(
                RelaySetup::decode(&wire(&whole[..end])),
                Err(SetupError::Damaged),
                "body of {end}"
            );
        }
    }

    #[test]
    fn bytes_left_over_are_damage() {
        let mut longer = body(1, b"tok", URL);
        longer.push(0);
        assert_eq!(RelaySetup::decode(&wire(&longer)), Err(SetupError::Damaged));
    }

    #[test]
    fn fields_that_are_none_are_refused_under_a_checksum_that_holds() {
        let long_token = [b'a'; MAX_ACCESS_TOKEN_LEN + 1];
        for bad in [
            body(1, &long_token, URL),
            body(1, b"a b", URL),
            body(1, &[0xff], URL),
            body(1, b"", &[0xff]),
        ] {
            assert_eq!(RelaySetup::decode(&wire(&bad)), Err(SetupError::Damaged));
        }
        let long_url = [b'a'; MAX_RELAY_URL_LEN + 1];
        assert_eq!(
            RelaySetup::decode(&wire(&body(1, b"", &long_url))),
            Err(SetupError::BadRelay(RelayUrlError::TooLong))
        );
        // The length is judged before a byte of the address is looked at.
        assert_eq!(
            RelaySetup::decode(&wire(&body(1, b"", &[0xff; MAX_RELAY_URL_LEN + 1]))),
            Err(SetupError::BadRelay(RelayUrlError::TooLong))
        );
    }

    #[test]
    fn chat_mangling_is_cleaned() {
        let text = sample().encode();
        for (n, mangled) in [
            format!("\"{}\"", &text[..]),
            format!("\u{201E}{}\u{201C}", &text[..]),
            format!("{}\r\n{}\n{}", &text[..2], &text[2..30], &text[30..]),
            format!("{}\u{200B}{}", &text[..20], &text[20..]),
            format!("{} ", &text[..]),
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(RelaySetup::decode(mangled), Ok(sample()), "way {n}");
        }
    }

    /// The last character carries bits that belong to no byte. Only zeros are
    /// taken there, so that one setup text has one spelling.
    #[test]
    fn a_second_spelling_of_the_same_setup_text_is_damage() {
        let mut setup = sample();
        setup.access_token = None;
        let text = setup.encode();
        let (rest, last) = text.split_at(text.len() - 1);
        let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let at = alphabet.find(last).unwrap();
        assert_eq!(at % 16, 0, "four bits are left over");
        for other in alphabet[at + 1..at + 16].chars() {
            assert_eq!(
                RelaySetup::decode(&format!("{rest}{other}")),
                Err(SetupError::Damaged),
                "{last} as {other}"
            );
        }
        for padding in ["=", "=="] {
            assert_eq!(
                RelaySetup::decode(&format!("{}{padding}", &text[..])),
                Err(SetupError::Damaged)
            );
        }
    }

    #[test]
    fn a_foreign_character_behind_a_whole_text_is_damage() {
        let text = format!("{}é", &sample().encode()[..]);
        assert_eq!(RelaySetup::decode(&text), Err(SetupError::Damaged));
    }

    #[test]
    fn a_text_over_the_limit_is_too_long() {
        // No valid text is as long as the limit, so one of that length is
        // damaged; what counts is that its length is let through.
        let at_limit = format!("rss1.{}", "A".repeat(MAX_SETUP_TEXT_LEN - 5));
        assert_eq!(at_limit.len(), 1024);
        assert_eq!(RelaySetup::decode(&at_limit), Err(SetupError::Damaged));
        let over = at_limit + "A";
        assert_eq!(RelaySetup::decode(&over), Err(SetupError::TooLong));
        let other = "x".repeat(MAX_SETUP_TEXT_LEN + 1);
        assert_eq!(RelaySetup::decode(&other), Err(SetupError::TooLong));
        // What is cleaned away does not count.
        let padded = format!("{}{}", &sample().encode()[..], " ".repeat(3000));
        assert_eq!(RelaySetup::decode(&padded), Ok(sample()));
    }

    #[test]
    fn ws_to_a_public_host_is_a_bad_relay() {
        assert_eq!(
            RelaySetup::decode(&wire(&body(1, b"", b"ws://example.com"))),
            Err(SetupError::BadRelay(RelayUrlError::InsecureRemote))
        );
        assert!(RelaySetup::decode(&wire(&body(1, b"", b"ws://127.0.0.1:9000"))).is_ok());
    }

    #[test]
    fn debug_shows_no_token() {
        let shown = format!("{:?}", sample());
        assert!(shown.contains("AccessToken(<redacted>)"));
        assert!(!shown.contains("relay-token"));
    }

    /// The text ends at exactly the size of its buffer. That no buffer grows with
    /// a secret in it is seen by `no_buffer_with_a_secret_grows` in `pasted`.
    #[test]
    fn the_buffers_are_sized_once() {
        let mut without = sample();
        without.access_token = None;
        for setup in [without, sample(), largest()] {
            let text = setup.encode();
            assert_eq!(text.capacity(), text.len());
        }
    }

    proptest! {
        #[test]
        fn decode_never_panics(text in "(rss?[0-9]{0,4}\\.)?.*") {
            let _ = RelaySetup::decode(&text);
        }

        // Random text never gets past the checksum, so reach the fields directly.
        #[test]
        fn decode_never_panics_on_checksummed_bytes(
            tail in proptest::collection::vec(any::<u8>(), 0..700),
            keep in 0usize..40,
        ) {
            let mut bytes = body(1, b"tok", URL);
            bytes.truncate(keep);
            bytes.extend(tail);
            let _ = RelaySetup::decode(&wire(&bytes));
        }

        #[test]
        fn round_trip_any(setup in arb_setup()) {
            prop_assert_eq!(RelaySetup::decode(&setup.encode()), Ok(setup));
        }
    }
}
