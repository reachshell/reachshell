//! What the host program is configured with, and the algorithms the host
//! offers. Nothing else is negotiable.

use std::borrow::Cow;
use std::path::PathBuf;

use reach_proto::ids::{AccessToken, RelayUrl};
use russh::keys::Algorithm;
use russh::{Preferred, cipher, compression, kex};

/// What a host needs to be told.
#[derive(Debug)]
pub struct HostConfig {
    /// The relay both sides dial.
    pub relay: RelayUrl,
    /// Admission to that relay, if it asks for one. It goes into the invite.
    pub access_token: Option<AccessToken>,
    /// Where the audit logs are written. Created for the owner only if it is
    /// missing. On Windows choose a directory inside the user's profile: what
    /// keeps others out there is the access list it inherits.
    pub audit_dir: PathBuf,
    /// The parent of the directories in which the text of commands is written,
    /// or `None` for the usual one of this user (see
    /// [`Runner::new`](crate::Runner::new)). It has to be as private as that
    /// one. Tests name one of their own, so that they leave the user's alone.
    pub command_files: Option<PathBuf>,
}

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
        // Each field is named, so that none falls back to a default unseen.
        cipher: Cow::Borrowed(&[cipher::CHACHA20_POLY1305]),
        compression: Cow::Borrowed(&[compression::NONE]),
        // The one list that is russh's own, and so can change with it. The
        // cipher authenticates by itself: no MAC is ever negotiated.
        mac: Preferred::DEFAULT.mac,
        host_key_certificates: Cow::Borrowed(&[]),
    }
}
