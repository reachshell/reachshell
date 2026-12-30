//! Identifiers, secrets, fingerprints and the relay URL.

use core::fmt;
use core::net::{Ipv4Addr, Ipv6Addr};
use core::str::FromStr;

use data_encoding::{BASE64_NOPAD, HEXLOWER};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::limits::{
    FINGERPRINT_LEN, MAX_ACCESS_TOKEN_LEN, MAX_RELAY_URL_LEN, SECRET_LEN, SESSION_ID_LEN,
};

/// Longest DNS name and label (RFC 1035).
const MAX_DNS_NAME_LEN: usize = 253;
const MAX_DNS_LABEL_LEN: usize = 63;

/// Names one session at the relay. Random, but not a secret from the relay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionId([u8; SESSION_ID_LEN]);

impl SessionId {
    /// Wraps random bytes as a session ID.
    pub fn from_bytes(bytes: [u8; SESSION_ID_LEN]) -> Self {
        Self(bytes)
    }

    /// The raw bytes.
    pub fn as_bytes(&self) -> &[u8; SESSION_ID_LEN] {
        &self.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&HEXLOWER.encode(&self.0))
    }
}

/// The text is not 32 lowercase hex characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a session ID is 32 lowercase hex characters")]
pub struct SessionIdError;

impl FromStr for SessionId {
    type Err = SessionIdError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut bytes = [0; SESSION_ID_LEN];
        // `decode_mut` panics unless the lengths match, so check first.
        if text.len() != 2 * SESSION_ID_LEN {
            return Err(SessionIdError);
        }
        HEXLOWER
            .decode_mut(text.as_bytes(), &mut bytes)
            .map_err(|_| SessionIdError)?;
        Ok(Self(bytes))
    }
}

/// The secret from the invite that authenticates the helper once.
///
/// Zeroized on drop. There is no `Display`, and `Debug` is redacted.
pub struct OneTimeSecret(Zeroizing<[u8; SECRET_LEN]>);

impl OneTimeSecret {
    /// Wraps random bytes as a secret.
    pub fn from_bytes(bytes: [u8; SECRET_LEN]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// Compares in constant time.
    pub fn ct_eq(&self, other: &Self) -> bool {
        self.0.as_slice().ct_eq(other.0.as_slice()).into()
    }

    /// The secret bytes. Never log or format them.
    pub fn expose(&self) -> &[u8; SECRET_LEN] {
        &self.0
    }
}

impl PartialEq for OneTimeSecret {
    fn eq(&self, other: &Self) -> bool {
        self.ct_eq(other)
    }
}

impl Eq for OneTimeSecret {}

impl fmt::Debug for OneTimeSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OneTimeSecret(<redacted>)")
    }
}

/// Why a text is not a usable access token. Never quotes the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AccessTokenError {
    /// No characters at all.
    #[error("the access token is empty")]
    Empty,
    /// More than [`MAX_ACCESS_TOKEN_LEN`] bytes.
    #[error("the access token is too long")]
    TooLong,
    /// Something other than printable ASCII without spaces.
    #[error("the access token may only contain printable ASCII characters without spaces")]
    InvalidCharacter,
}

/// Admits a host or helper to a relay that is not open to everyone.
///
/// Zeroized on drop. There is no `Display`, and `Debug` is redacted.
pub struct AccessToken(Zeroizing<String>);

impl AccessToken {
    /// Accepts 1 to [`MAX_ACCESS_TOKEN_LEN`] ASCII graphic characters.
    pub fn parse(text: &str) -> Result<Self, AccessTokenError> {
        if text.is_empty() {
            return Err(AccessTokenError::Empty);
        }
        if text.len() > MAX_ACCESS_TOKEN_LEN {
            return Err(AccessTokenError::TooLong);
        }
        if !text.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(AccessTokenError::InvalidCharacter);
        }
        Ok(Self(Zeroizing::new(text.to_owned())))
    }

    /// The token text. Never log or format it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl PartialEq for AccessToken {
    /// Constant time for tokens of equal length; the length is not hidden.
    fn eq(&self, other: &Self) -> bool {
        self.0.as_bytes().ct_eq(other.0.as_bytes()).into()
    }
}

impl Eq for AccessToken {}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccessToken(<redacted>)")
    }
}

/// The OpenSSH way of writing a SHA-256 key fingerprint.
fn write_fingerprint(f: &mut fmt::Formatter<'_>, digest: &[u8; FINGERPRINT_LEN]) -> fmt::Result {
    write!(f, "SHA256:{}", BASE64_NOPAD.encode(digest))
}

/// SHA-256 of the host's SSH public key blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HostKeyFingerprint(pub [u8; FINGERPRINT_LEN]);

impl fmt::Display for HostKeyFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_fingerprint(f, &self.0)
    }
}

/// SHA-256 of the SSH public key blob of a device key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DeviceKeyFingerprint(pub [u8; FINGERPRINT_LEN]);

impl fmt::Display for DeviceKeyFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_fingerprint(f, &self.0)
    }
}

/// Why a text is not an acceptable relay URL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RelayUrlError {
    /// More than [`MAX_RELAY_URL_LEN`] bytes.
    #[error("the relay address is too long")]
    TooLong,
    /// Whitespace, a control character or non-ASCII.
    #[error("the relay address contains a space or another character that is not allowed")]
    InvalidCharacter,
    /// Neither `wss://` nor `ws://`.
    #[error("the relay address must start with wss:// or ws://")]
    Scheme,
    /// An `@` anywhere.
    #[error("the relay address must not contain a user name or '@'")]
    UserInfo,
    /// A `?` anywhere.
    #[error("the relay address must not contain '?'")]
    Query,
    /// A `#` anywhere.
    #[error("the relay address must not contain '#'")]
    Fragment,
    /// Not a DNS name, IPv4 address or bracketed IPv6 address.
    #[error("the relay address has no valid host name")]
    Host,
    /// Not a number from 1 to 65535.
    #[error("the relay address has no valid port number")]
    Port,
    /// `ws://` to another machine.
    #[error("an unencrypted relay address (ws://) is only allowed for this computer")]
    InsecureRemote,
}

/// Where the relay is: `wss://host[:port][/path]`, or `ws://` on loopback.
///
/// Deliberately stricter than a general URL parser, so that no later parser can
/// read a different host out of an accepted text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayUrl(String);

impl RelayUrl {
    /// Validates and keeps the text unchanged.
    pub fn parse(text: &str) -> Result<Self, RelayUrlError> {
        if text.len() > MAX_RELAY_URL_LEN {
            return Err(RelayUrlError::TooLong);
        }
        if !text.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(RelayUrlError::InvalidCharacter);
        }
        let (encrypted, rest) = if let Some(rest) = text.strip_prefix("wss://") {
            (true, rest)
        } else if let Some(rest) = text.strip_prefix("ws://") {
            (false, rest)
        } else {
            return Err(RelayUrlError::Scheme);
        };
        for (forbidden, error) in [
            ('@', RelayUrlError::UserInfo),
            ('?', RelayUrlError::Query),
            ('#', RelayUrlError::Fragment),
        ] {
            if rest.contains(forbidden) {
                return Err(error);
            }
        }
        let authority = rest
            .split_once('/')
            .map_or(rest, |(authority, _)| authority);
        let loopback = check_authority(authority)?;
        if !encrypted && !loopback {
            return Err(RelayUrlError::InsecureRemote);
        }
        Ok(Self(text.to_owned()))
    }

    /// The URL as it was given.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Host and, if given, port: what a person is told about where the relay
    /// is. Nothing of the path.
    pub fn authority(&self) -> &str {
        let rest = self.0.split_once("://").map_or("", |(_, rest)| rest);
        rest.split_once('/')
            .map_or(rest, |(authority, _)| authority)
    }
}

/// Validates `host[:port]` and says whether the host is this computer.
fn check_authority(authority: &str) -> Result<bool, RelayUrlError> {
    let (loopback, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (address, after) = bracketed.split_once(']').ok_or(RelayUrlError::Host)?;
        let address: Ipv6Addr = address.parse().map_err(|_| RelayUrlError::Host)?;
        let port = match after {
            "" => None,
            _ => Some(after.strip_prefix(':').ok_or(RelayUrlError::Host)?),
        };
        (address.is_loopback(), port)
    } else {
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        };
        let loopback = match host.parse::<Ipv4Addr>() {
            Ok(address) => address.is_loopback(),
            Err(_) if is_dns_name(host) => host.eq_ignore_ascii_case("localhost"),
            Err(_) => return Err(RelayUrlError::Host),
        };
        (loopback, port)
    };
    if let Some(port) = port {
        // `u16::from_str` alone would also take a leading `+`.
        let digits = port.bytes().all(|b| b.is_ascii_digit());
        if !digits || !matches!(port.parse::<u16>(), Ok(1..)) {
            return Err(RelayUrlError::Port);
        }
    }
    Ok(loopback)
}

/// Letters, digits and inner hyphens, in dot-separated labels.
///
/// A name whose last label looks like a number is refused: some resolvers read
/// `127.1` or `0x7f000001` as an IPv4 address.
fn is_dns_name(host: &str) -> bool {
    let label_ok = |label: &str| {
        (1..=MAX_DNS_LABEL_LEN).contains(&label.len())
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    let numeric = |label: &str| match label
        .strip_prefix("0x")
        .or_else(|| label.strip_prefix("0X"))
    {
        Some(hex) => hex.bytes().all(|b| b.is_ascii_hexdigit()),
        None => label.bytes().all(|b| b.is_ascii_digit()),
    };
    host.len() <= MAX_DNS_NAME_LEN
        && host.split('.').all(label_ok)
        && !host.rsplit('.').next().is_some_and(numeric)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_authority_of_a_relay_address_is_host_and_port() {
        for (url, authority) in [
            ("wss://relay.example", "relay.example"),
            ("wss://relay.example:444/some/path", "relay.example:444"),
            ("ws://[::1]:80/x", "[::1]:80"),
        ] {
            assert_eq!(RelayUrl::parse(url).unwrap().authority(), authority);
        }
    }
    use crate::limits::{MAX_ACCESS_TOKEN_LEN, MAX_RELAY_URL_LEN, SECRET_LEN};
    use data_encoding::{BASE64, BASE64_NOPAD, BASE64URL_NOPAD, HEXLOWER, HEXUPPER};

    #[test]
    fn session_id_is_32_lowercase_hex() {
        let text = "000102030405060708090a0b0c0d0eff";
        let id: SessionId = text.parse().unwrap();
        assert_eq!(id.to_string(), text);
        assert_eq!(
            id.as_bytes(),
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 255]
        );
        assert_eq!(SessionId::from_bytes(*id.as_bytes()), id);
    }

    #[test]
    fn session_id_rejects_other_text() {
        for bad in [
            "",
            "00",
            "000102030405060708090a0b0c0d0ef",
            "000102030405060708090a0b0c0d0eff0",
            "000102030405060708090A0B0C0D0EFF",
            "000102030405060708090a0b0c0d0efg",
            "+00102030405060708090a0b0c0d0eff",
            " 00102030405060708090a0b0c0d0eff",
            "é0102030405060708090a0b0c0d0eff",
        ] {
            assert!(bad.parse::<SessionId>().is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn secret_compares_and_exposes() {
        let a = OneTimeSecret::from_bytes([7; SECRET_LEN]);
        let mut other = [7; SECRET_LEN];
        other[SECRET_LEN - 1] = 8;
        assert!(a.ct_eq(&OneTimeSecret::from_bytes([7; SECRET_LEN])));
        assert!(!a.ct_eq(&OneTimeSecret::from_bytes(other)));
        assert_eq!(a, OneTimeSecret::from_bytes([7; SECRET_LEN]));
        assert_ne!(a, OneTimeSecret::from_bytes(other));
        assert_eq!(a.expose(), &[7; SECRET_LEN]);
    }

    /// Every way the bytes could plausibly end up in a `Debug` string.
    fn renderings(bytes: &[u8]) -> Vec<String> {
        let list = format!("{bytes:?}");
        let mut all = vec![
            HEXLOWER.encode(bytes),
            HEXUPPER.encode(bytes),
            BASE64.encode(bytes),
            BASE64_NOPAD.encode(bytes),
            BASE64URL_NOPAD.encode(bytes),
            list.trim_matches(['[', ']']).to_owned(),
        ];
        all.extend(std::str::from_utf8(bytes).map(str::to_owned));
        all
    }

    #[test]
    fn secret_debug_is_redacted() {
        let bytes = *b"QzJxKvWqYbZg0123456789!#$%&*+=^~";
        let shown = format!("{:?}", OneTimeSecret::from_bytes(bytes));
        for (n, leak) in renderings(&bytes).iter().enumerate() {
            assert!(!shown.contains(leak), "leaked, rendering {n}");
        }
        assert_eq!(shown, "OneTimeSecret(<redacted>)");
        for byte in bytes {
            assert!(!shown.contains(&format!("{byte:02x}")));
        }
    }

    #[test]
    fn access_token_debug_is_redacted() {
        let text = "QZ9-kvw_7Jq!";
        let token = AccessToken::parse(text).unwrap();
        let shown = format!("{token:?}");
        for (n, leak) in renderings(text.as_bytes()).iter().enumerate() {
            assert!(!shown.contains(leak), "leaked, rendering {n}");
        }
        assert_eq!(shown, "AccessToken(<redacted>)");
        for ch in "QZ9-_7J!".chars() {
            assert!(!shown.contains(ch), "leaked {ch}");
        }
    }

    #[test]
    fn access_token_accepts_ascii_graphic_within_limit() {
        for good in ["a", "!~", &"x".repeat(MAX_ACCESS_TOKEN_LEN)] {
            assert_eq!(AccessToken::parse(good).unwrap().expose(), good);
        }
        assert_eq!(AccessToken::parse("abc"), AccessToken::parse("abc"));
        assert_ne!(AccessToken::parse("abc"), AccessToken::parse("abd"));
        assert_ne!(AccessToken::parse("abc"), AccessToken::parse("abcd"));
    }

    #[test]
    fn access_token_rejects_the_rest() {
        assert_eq!(AccessToken::parse(""), Err(AccessTokenError::Empty));
        assert_eq!(
            AccessToken::parse(&"x".repeat(MAX_ACCESS_TOKEN_LEN + 1)),
            Err(AccessTokenError::TooLong)
        );
        for bad in ["a b", "a\n", "a\0", "a\x7f", "é"] {
            assert_eq!(
                AccessToken::parse(bad),
                Err(AccessTokenError::InvalidCharacter)
            );
        }
    }

    #[test]
    fn fingerprints_display_in_openssh_form() {
        // SHA-256 of the empty string, as `ssh-keygen -l` would render it.
        let digest: [u8; 32] = HEXLOWER
            .decode(b"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
            .unwrap()
            .try_into()
            .unwrap();
        let expected = "SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU";
        assert_eq!(HostKeyFingerprint(digest).to_string(), expected);
        assert_eq!(DeviceKeyFingerprint(digest).to_string(), expected);
    }

    #[test]
    fn relay_url_accepts() {
        for good in [
            "wss://relay.example.com",
            "wss://relay.example.com:443",
            "wss://relay.example.com:65535/",
            "wss://relay.example.com/a/b-c_d.e",
            "wss://xn--bcher-kva.example",
            "wss://203.0.113.7:8443/ws",
            "wss://[2001:db8::1]",
            "wss://[2001:db8::1]:9000/ws",
            "ws://localhost",
            "ws://LocalHost:8080/ws",
            "ws://127.0.0.1:1",
            "ws://127.255.255.254/ws",
            "ws://[::1]",
            "ws://[::1]:8080/ws",
            "ws://[0:0:0:0:0:0:0:1]",
        ] {
            let url = RelayUrl::parse(good);
            assert_eq!(url.as_ref().map(RelayUrl::as_str), Ok(good), "{good}");
        }
        let prefix = "wss://h/";
        let longest = format!("{prefix}{}", "a".repeat(MAX_RELAY_URL_LEN - prefix.len()));
        assert!(RelayUrl::parse(&longest).is_ok());
        assert_eq!(
            RelayUrl::parse(&format!("{longest}a")),
            Err(RelayUrlError::TooLong)
        );
    }

    #[test]
    fn relay_url_rejects() {
        use RelayUrlError as E;
        let cases = [
            ("", E::Scheme),
            ("relay.example.com", E::Scheme),
            ("https://relay.example.com", E::Scheme),
            ("WSS://relay.example.com", E::Scheme),
            ("wss:/relay.example.com", E::Scheme),
            (" wss://h", E::InvalidCharacter),
            ("wss://h ", E::InvalidCharacter),
            ("wss://h/a b", E::InvalidCharacter),
            ("wss://h\n", E::InvalidCharacter),
            ("wss://h\t", E::InvalidCharacter),
            ("wss://h\0", E::InvalidCharacter),
            ("wss://h\x7f", E::InvalidCharacter),
            ("wss://bücher.example", E::InvalidCharacter),
            ("wss://user@h", E::UserInfo),
            ("wss://user:pw@h", E::UserInfo),
            ("ws://localhost@example.com", E::UserInfo),
            ("wss://h/a@b", E::UserInfo),
            ("wss://h?x=1", E::Query),
            ("wss://h/p?", E::Query),
            ("wss://h#f", E::Fragment),
            ("wss://h/p#", E::Fragment),
            ("wss://", E::Host),
            ("wss:///path", E::Host),
            ("wss://:443", E::Host),
            ("wss://-a.example", E::Host),
            ("wss://a-.example", E::Host),
            ("wss://a..example", E::Host),
            ("wss://.example", E::Host),
            ("wss://example.", E::Host),
            ("wss://a_b", E::Host),
            ("wss://a%2eb", E::Host),
            ("ws://localhost\\.evil.example", E::Host),
            ("wss://256.0.0.1", E::Host),
            ("wss://127.1", E::Host),
            ("wss://2130706433", E::Host),
            ("wss://0x7f000001", E::Host),
            ("wss://[::1", E::Host),
            ("wss://[]", E::Host),
            ("wss://[127.0.0.1]", E::Host),
            ("wss://[fe80::1%25eth0]", E::Host),
            ("wss://[::1]x", E::Host),
            ("wss://::1", E::Host),
            ("wss://h:", E::Port),
            ("wss://h:0", E::Port),
            ("wss://h:65536", E::Port),
            ("wss://h:+80", E::Port),
            ("wss://h:8a", E::Port),
            ("wss://h:1:2", E::Port),
            ("wss://[::1]:", E::Port),
            ("ws://example.com", E::InsecureRemote),
            ("ws://localhost.example.com", E::InsecureRemote),
            ("ws://128.0.0.1", E::InsecureRemote),
            ("ws://10.0.0.1:80", E::InsecureRemote),
            ("ws://0.0.0.0", E::InsecureRemote),
            ("ws://[::]", E::InsecureRemote),
            ("ws://[::2]", E::InsecureRemote),
            ("ws://[::ffff:127.0.0.1]", E::InsecureRemote),
        ];
        for (input, expected) in cases {
            assert_eq!(RelayUrl::parse(input), Err(expected), "{input:?}");
        }
    }

    proptest::proptest! {
        #[test]
        fn relay_url_parse_never_panics(s in "(wss?://)?.*") {
            let _ = RelayUrl::parse(&s);
        }

        #[test]
        fn session_id_parse_never_panics(s in ".*") {
            let _ = s.parse::<SessionId>();
        }
    }
}
