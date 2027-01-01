//! Looks for a host's private key in texts.
//!
//! The host draws its key and hands it to nobody, so a test cannot know the
//! bytes to search for. It does know the fingerprint of the public key, from the
//! invite. So every run of 32 bytes that a text can be read as is tried as a
//! private key, and the one that gives that public key is the host's.
//!
//! Not recognised: the key as raw bytes in a text that was read lossily, the
//! expanded form of the key, hexadecimal grouped as `hexdump` groups it, and
//! base64 that is wrapped into pieces of fewer than 43 characters.

use std::collections::HashSet;

use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use data_encoding::{BASE64_NOPAD, Encoding};
use reach_proto::ids::HostKeyFingerprint;

const KEY: usize = 32;

/// The first of `texts` that holds the private key behind `public`, written as
/// hexadecimal, base64 or base64url, as a list of numbers, or as a byte string
/// with escapes.
pub fn find_private_key<'a>(
    texts: impl IntoIterator<Item = &'a str>,
    public: &HostKeyFingerprint,
) -> Option<&'a str> {
    let mut tried = HashSet::new();
    texts.into_iter().find(|text| {
        let mut found = false;
        each_reading(text, &mut |bytes| {
            for window in bytes.windows(KEY) {
                let seed: [u8; KEY] = window.try_into().expect("a window of that length");
                found = found || (tried.insert(seed) && is_behind(&seed, public));
            }
        });
        found
    })
}

/// The fingerprint of the public key of `seed`, as the invite holds it.
fn is_behind(seed: &[u8; KEY], public: &HostKeyFingerprint) -> bool {
    let pair = Ed25519KeyPair::from_seed_unchecked(seed).expect("any 32 bytes are a seed");
    let mut blob = Vec::new();
    for part in [b"ssh-ed25519".as_slice(), pair.public_key().as_ref()] {
        blob.extend((part.len() as u32).to_be_bytes());
        blob.extend(part);
    }
    digest(&SHA256, &blob).as_ref() == public.0
}

/// Calls `read` with every way of reading a stretch of `text` as bytes.
fn each_reading(text: &str, read: &mut impl FnMut(&[u8])) {
    for run in text.split(|c: char| !c.is_ascii_hexdigit()) {
        // Twice: a digit too many may precede it.
        for skip in 0..2 {
            let digits = run.get(skip..).unwrap_or_default();
            if digits.len() >= 2 * KEY {
                let bytes: Vec<u8> = digits
                    .as_bytes()
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| {
                        let pair = std::str::from_utf8(pair).expect("ASCII digits");
                        u8::from_str_radix(pair, 16).expect("hexadecimal digits")
                    })
                    .collect();
                read(&bytes);
            }
        }
    }
    let lenient = lenient_base64();
    let in_alphabet = |c: char| c.is_ascii_alphanumeric() || "+/-_".contains(c);
    for run in text.split(|c| !in_alphabet(c)) {
        // 32 bytes are 43 characters.
        if run.len() < 43 {
            continue;
        }
        let run = run.replace('-', "+").replace('_', "/");
        // It may follow other characters of the alphabet, such as a path.
        for skip in 0..4 {
            let mut characters = run.get(skip..).unwrap_or_default();
            if characters.len() % 4 == 1 {
                characters = characters.get(..characters.len() - 1).unwrap_or_default();
            }
            if let Ok(bytes) = lenient.decode(characters.as_bytes()) {
                read(&bytes);
            }
        }
    }
    for radix in [10, 16] {
        let mut numbers = Vec::new();
        for word in text.split(|c: char| !c.is_ascii_alphanumeric()) {
            let word = word.strip_prefix("0x").unwrap_or(word);
            match u8::from_str_radix(word, radix) {
                Ok(number) => numbers.push(number),
                // Between two numbers there is only punctuation.
                Err(_) if word.is_empty() => {}
                Err(_) => {
                    read(&numbers);
                    numbers.clear();
                }
            }
        }
        read(&numbers);
    }
    let mut escaped = text.to_owned();
    // A string that was quoted again has its escapes doubled.
    for _ in 0..3 {
        if !escaped.contains("\\x") {
            break;
        }
        let bytes = unescape(&escaped);
        read(&bytes);
        escaped = String::from_utf8_lossy(&bytes).into_owned();
    }
}

fn lenient_base64() -> Encoding {
    let mut specification = BASE64_NOPAD.specification();
    specification.check_trailing_bits = false;
    specification.encoding().expect("a valid encoding")
}

/// The bytes of a text with the escapes of `escape_ascii` and `Debug`.
fn unescape(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        rest = tail;
        if *first != b'\\' {
            bytes.push(*first);
            continue;
        }
        let (byte, taken) = match rest {
            [b'x', high, low, ..] => {
                let hex = [*high, *low];
                let byte = std::str::from_utf8(&hex)
                    .ok()
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok());
                byte.map_or((b'\\', 0), |byte| (byte, 3))
            }
            [b'n', ..] => (b'\n', 1),
            [b'r', ..] => (b'\r', 1),
            [b't', ..] => (b'\t', 1),
            [b'0', ..] => (0, 1),
            [quoted @ (b'\\' | b'"' | b'\''), ..] => (*quoted, 1),
            _ => (b'\\', 0),
        };
        bytes.push(byte);
        rest = rest.get(taken..).unwrap_or_default();
    }
    bytes
}

#[cfg(test)]
mod tests {
    use data_encoding::{BASE64, BASE64URL_NOPAD, HEXLOWER, HEXUPPER};

    use super::*;

    /// The public key of this seed, computed by the SSH library the host uses.
    fn fingerprint(seed: &[u8; KEY]) -> HostKeyFingerprint {
        use russh::keys::ssh_key::private::Ed25519Keypair;
        use russh::keys::{HashAlg, PrivateKey};

        let key = PrivateKey::from(Ed25519Keypair::from_seed(seed));
        let digest = key.public_key().fingerprint(HashAlg::Sha256).sha256();
        HostKeyFingerprint(digest.unwrap())
    }

    #[test]
    fn every_way_of_writing_the_key_is_found() {
        let seed: [u8; KEY] = std::array::from_fn(|i| (i * 37 + 201) as u8);
        let public = fingerprint(&seed);
        let written = [
            format!("seed={}", HEXLOWER.encode(&seed)),
            format!("key 0{} end", HEXUPPER.encode(&seed)),
            format!("seed={}", BASE64.encode(&seed)),
            format!("path /tmp/{}", BASE64URL_NOPAD.encode(&seed)),
            format!("INFO seed={seed:?}"),
            format!("Zeroizing({seed:x?}) done"),
            format!("seed=b\"{}\"", seed.escape_ascii()),
            format!("{:?}", seed.escape_ascii().to_string()),
            // A whole key pair, the seed first.
            format!("{}{}", HEXLOWER.encode(&seed), "ab".repeat(32)),
        ];
        for (n, text) in written.iter().enumerate() {
            assert!(
                find_private_key([text.as_str()], &public) == Some(text.as_str()),
                "way {n} is not found"
            );
        }
    }

    #[test]
    fn other_bytes_and_the_public_key_are_not_it() {
        let seed = [5; KEY];
        let public = fingerprint(&seed);
        let other = HEXLOWER.encode(&[6; KEY]);
        let texts = [other.as_str(), "nothing to see", "[1, 2, 3]"];
        assert_eq!(find_private_key(texts, &public), None);
        let pair = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        let shown = HEXLOWER.encode(pair.public_key().as_ref());
        assert_eq!(find_private_key([shown.as_str()], &public), None);
    }
}
