//! What the texts that people paste have in common: a prefix, then unpadded
//! base64url of some fields and the first 4 bytes of SHA-256 over them.
//!
//! The checksum catches damage in transit. It is not authentication: anyone can
//! write such a text.

use data_encoding::BASE64URL_NOPAD;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::ids::{AccessToken, RelayUrl, RelayUrlError};
use crate::limits::{MAX_ACCESS_TOKEN_LEN, MAX_RELAY_URL_LEN};

pub(crate) const CHECKSUM_LEN: usize = 4;

// The length fields of the wire form must be able to hold the limits.
const _: () = assert!(MAX_ACCESS_TOKEN_LEN <= u8::MAX as usize);
const _: () = assert!(MAX_RELAY_URL_LEN <= u16::MAX as usize);

/// What stopped [`clean`] before the end of the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stopped {
    /// A character that no such text has and no chat program adds.
    ForeignCharacter,
    /// More characters than the limit.
    TooLong,
}

/// Why the part behind the prefix cannot be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    Damaged,
    BadRelay(RelayUrlError),
}

/// Whitespace, quoting and invisible characters that may be added to a pasted
/// text. None of them can be part of one.
fn is_mangling(c: char) -> bool {
    c.is_ascii_whitespace()
        || matches!(c, '"' | '\'' | '`' | '<' | '>')
        // Typographic quotes (high and low) and guillemets (double and single).
        || matches!(c, '\u{2018}'..='\u{201A}' | '\u{201C}'..='\u{201E}')
        || matches!(c, '\u{AB}' | '\u{BB}' | '\u{2039}' | '\u{203A}')
        // No-break space, zero-width characters, word joiner, byte order mark.
        || matches!(c, '\u{A0}' | '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}')
}

/// Drops [`is_mangling`] characters. Where it stops early it says why, with
/// what came before, so that the caller can still tell by the prefix what the
/// text was meant to be.
pub(crate) fn clean(text: &str, limit: usize) -> (Zeroizing<String>, Option<Stopped>) {
    // Sized once: a growing buffer would leave copies of the secret behind.
    let mut cleaned = Zeroizing::new(String::with_capacity(limit));
    for c in text.chars() {
        if is_mangling(c) {
            continue;
        }
        // All ASCII from here on, so `len` counts characters.
        if !c.is_ascii() {
            return (cleaned, Some(Stopped::ForeignCharacter));
        }
        if cleaned.len() >= limit {
            return (cleaned, Some(Stopped::TooLong));
        }
        cleaned.push(c);
    }
    (cleaned, None)
}

/// Writes the fields, one after the other, as a text with the prefix.
pub(crate) fn seal(prefix: &str, fields: &[&[u8]]) -> Zeroizing<String> {
    let bytes = with_checksum(fields);
    // Sized for the whole. No test can tell: from a smaller size it would grow
    // when only the prefix is in it, which is no secret, and to this same size.
    let mut text = Zeroizing::new(String::with_capacity(
        prefix.len() + BASE64URL_NOPAD.encode_len(bytes.len()),
    ));
    text.push_str(prefix);
    BASE64URL_NOPAD.encode_append(&bytes, &mut text);
    text
}

fn with_checksum(fields: &[&[u8]]) -> Zeroizing<Vec<u8>> {
    let len = fields.iter().map(|field| field.len()).sum::<usize>() + CHECKSUM_LEN;
    // Sized once: a growing buffer would leave copies of the secret behind.
    let mut bytes = Zeroizing::new(Vec::with_capacity(len));
    for field in fields {
        bytes.extend_from_slice(field);
    }
    let digest = Sha256::digest(bytes.as_slice());
    bytes.extend(digest.iter().take(CHECKSUM_LEN));
    bytes
}

/// The bytes behind the prefix, without the checksum, which held. Nothing of
/// them may be interpreted before.
pub(crate) fn open(encoded: &str) -> Result<Zeroizing<Vec<u8>>, Fault> {
    // Decoding into our own buffer means a failure leaves no unwiped copy.
    let len = BASE64URL_NOPAD
        .decode_len(encoded.len())
        .map_err(|_| Fault::Damaged)?;
    let mut bytes = Zeroizing::new(vec![0; len]);
    let written = BASE64URL_NOPAD
        .decode_mut(encoded.as_bytes(), &mut bytes)
        .map_err(|_| Fault::Damaged)?;
    let split = written.checked_sub(CHECKSUM_LEN).ok_or(Fault::Damaged)?;
    let (body, checksum) = bytes
        .get(..written)
        .and_then(|bytes| bytes.split_at_checked(split))
        .ok_or(Fault::Damaged)?;
    if Sha256::digest(body).get(..CHECKSUM_LEN) != Some(checksum) {
        return Err(Fault::Damaged);
    }
    // What is cut off stays in the buffer, which is wiped whole.
    bytes.truncate(split);
    Ok(bytes)
}

/// The bytes not yet read. Running short means the text is damaged.
pub(crate) struct Fields<'a>(pub(crate) &'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], Fault> {
        let (field, rest) = self.0.split_at_checked(len).ok_or(Fault::Damaged)?;
        self.0 = rest;
        Ok(field)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Result<&'a [u8; N], Fault> {
        self.take(N)?.try_into().map_err(|_| Fault::Damaged)
    }

    /// The last fields: token length (`u8`, 0 for none), token, relay URL
    /// length (`u16`, big endian), relay URL. Bytes left over are damage.
    pub(crate) fn relay_at_the_end(mut self) -> Result<(RelayUrl, Option<AccessToken>), Fault> {
        let [token_len] = *self.array()?;
        let token_len = usize::from(token_len);
        // `AccessToken::parse` refuses a longer one too, with the same result,
        // so no test can tell whether this is here. It keeps the rule that a
        // length is checked before it is used.
        if token_len > MAX_ACCESS_TOKEN_LEN {
            return Err(Fault::Damaged);
        }
        let access_token = match self.take(token_len)? {
            [] => None,
            token => Some(AccessToken::parse(utf8(token)?).map_err(|_| Fault::Damaged)?),
        };

        let url_len = usize::from(u16::from_be_bytes(*self.array()?));
        if url_len > MAX_RELAY_URL_LEN {
            return Err(Fault::BadRelay(RelayUrlError::TooLong));
        }
        let relay = RelayUrl::parse(utf8(self.take(url_len)?)?).map_err(Fault::BadRelay)?;
        if !self.0.is_empty() {
            return Err(Fault::Damaged);
        }
        Ok((relay, access_token))
    }
}

fn utf8(bytes: &[u8]) -> Result<&str, Fault> {
    core::str::from_utf8(bytes).map_err(|_| Fault::Damaged)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A buffer that had to grow has another capacity than the one asked for,
    /// and has left a copy of what was in it behind.
    #[test]
    fn no_buffer_with_a_secret_grows() {
        let bytes = with_checksum(&[&[1; 3], &[2; 50], &[3; 20]]);
        assert_eq!((bytes.len(), bytes.capacity()), (77, 77));
        let (cleaned, stopped) = clean(&"a".repeat(101), 100);
        assert_eq!((cleaned.len(), cleaned.capacity()), (100, 100));
        assert_eq!(stopped, Some(Stopped::TooLong));
    }
}
