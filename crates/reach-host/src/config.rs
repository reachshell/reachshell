//! The algorithms the host offers. Nothing else is negotiable.

use std::borrow::Cow;

use russh::keys::Algorithm;
use russh::{Preferred, cipher, compression, kex};

/// The hybrid post-quantum key exchange and nothing else (ADR 0005).
///
/// The other four names are not key exchanges. The `strict-*` ones switch on
/// strict key exchange; without them russh leaves it off without a word.
const KEX: &[kex::Name] = &[
    kex::MLKEM768X25519_SHA256,
    kex::EXTENSION_SUPPORT_AS_CLIENT,
    kex::EXTENSION_SUPPORT_AS_SERVER,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
];

pub(crate) fn preferred() -> Preferred {
    Preferred {
        kex: Cow::Borrowed(KEX),
        key: Cow::Borrowed(&[Algorithm::Ed25519]),
        // Authenticated encryption only, so no MAC is ever negotiated.
        cipher: Cow::Borrowed(&[cipher::CHACHA20_POLY1305]),
        compression: Cow::Borrowed(&[compression::NONE]),
        ..Preferred::DEFAULT
    }
}
