//! The long-lived key pair that identifies one helper installation.
//!
//! It is stored as an unencrypted OpenSSH private key that only its owner can
//! read. On Unix that is checked on every load. On Windows nothing is checked:
//! what keeps others out is the access list the file inherits from its
//! directory, so the caller chooses a place inside the user's profile.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::Arc;

use reach_proto::ids::DeviceKeyFingerprint;
use russh::keys::ssh_key::LineEnding;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{Algorithm, HashAlg, PrivateKey};
use zeroize::Zeroizing;

use crate::entropy::random;
use crate::platform;

/// Far more than an Ed25519 key in OpenSSH format takes.
const MAX_KEY_FILE: u64 = 16 * 1024;

/// Why the device key could not be used.
#[derive(Debug, thiserror::Error)]
pub enum DeviceKeyError {
    /// The file or its directory could not be read or written.
    #[error("the device key file cannot be read or written")]
    Io(#[from] io::Error),
    /// Other users of this computer have access to the file.
    #[error("the device key file is open to other users; allow access to its owner only")]
    OpenToOthers,
    /// Not an unencrypted Ed25519 private key in OpenSSH format.
    #[error("the device key file is damaged or is not a device key")]
    Damaged,
    /// No key could be generated.
    #[error("the operating system provides no randomness")]
    Randomness,
}

/// The helper's device key. Cheap to clone; wiped when the last clone goes.
#[derive(Clone)]
pub struct DeviceKey {
    key: Arc<PrivateKey>,
    fingerprint: DeviceKeyFingerprint,
}

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceKey(<redacted>)")
    }
}

/// The text of a key file, unless it is longer than one is.
fn read_key_text(file: impl Read) -> Result<Zeroizing<Vec<u8>>, DeviceKeyError> {
    // Sized once: a growing buffer would leave copies of the key behind.
    let mut text = Zeroizing::new(Vec::with_capacity(MAX_KEY_FILE as usize + 1));
    file.take(MAX_KEY_FILE + 1).read_to_end(&mut text)?;
    if text.len() as u64 > MAX_KEY_FILE {
        return Err(DeviceKeyError::Damaged);
    }
    Ok(text)
}

impl DeviceKey {
    /// Reads the key at `path`, or creates one there, readable by its owner
    /// only from the moment it exists. An existing file is never replaced.
    ///
    /// Blocking file I/O.
    ///
    /// # Errors
    ///
    /// See [`DeviceKeyError`].
    pub fn load_or_create(path: &Path) -> Result<Self, DeviceKeyError> {
        match std::fs::metadata(path) {
            Ok(_) => Self::load(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::create(path),
            Err(error) => Err(error.into()),
        }
    }

    /// SHA-256 of the public key in SSH wire form, as the host computes it.
    pub fn fingerprint(&self) -> DeviceKeyFingerprint {
        self.fingerprint
    }

    pub(crate) fn private_key(&self) -> Arc<PrivateKey> {
        self.key.clone()
    }

    fn from_private(key: PrivateKey) -> Result<Self, DeviceKeyError> {
        if key.is_encrypted() || key.algorithm() != Algorithm::Ed25519 {
            return Err(DeviceKeyError::Damaged);
        }
        let digest = key
            .public_key()
            .fingerprint(HashAlg::Sha256)
            .sha256()
            .ok_or(DeviceKeyError::Damaged)?;
        Ok(Self {
            key: Arc::new(key),
            fingerprint: DeviceKeyFingerprint(digest),
        })
    }

    fn load(path: &Path) -> Result<Self, DeviceKeyError> {
        // Before opening: opening a pipe would wait for a writer.
        if !std::fs::metadata(path)?.is_file() {
            return Err(DeviceKeyError::Damaged);
        }
        let file = File::open(path)?;
        // Of the file that is open, so that it cannot be swapped in between.
        if platform::open_to_others(&file.metadata()?) {
            return Err(DeviceKeyError::OpenToOthers);
        }
        let text = read_key_text(file)?;
        let key = PrivateKey::from_openssh(text.as_slice()).map_err(|_| DeviceKeyError::Damaged)?;
        Self::from_private(key)
    }

    fn create(path: &Path) -> Result<Self, DeviceKeyError> {
        let seed = random::<32>().map_err(|_| DeviceKeyError::Randomness)?;
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
        let text = key
            .to_openssh(LineEnding::LF)
            .map_err(|_| DeviceKeyError::Damaged)?;
        let directory = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        platform::create_private_dir(directory)?;
        // Written beside and then moved into place, so that the file is never
        // there half written and two processes cannot both create one. A
        // temporary file is its owner's only from the start.
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        file.write_all(text.as_bytes())?;
        file.as_file().sync_all()?;
        match file.persist_noclobber(path) {
            Ok(_) => Self::from_private(key),
            Err(failed) if failed.error.kind() == io::ErrorKind::AlreadyExists => Self::load(path),
            Err(failed) => Err(failed.error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_file_is_read_up_to_its_longest_and_no_longer() {
        const LONGEST: usize = 16 * 1024;
        let read = |length| read_key_text(vec![b'x'; length].as_slice());
        assert_eq!(read(LONGEST).unwrap().len(), LONGEST);
        assert!(matches!(read(LONGEST + 1), Err(DeviceKeyError::Damaged)));
    }

    /// The other of two processes that start at once has made its key between
    /// the look for one and this.
    #[test]
    fn a_key_that_another_process_made_meanwhile_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device_key");
        let first = DeviceKey::create(&path).unwrap();
        let second = DeviceKey::create(&path).unwrap();
        assert_eq!(first.fingerprint(), second.fingerprint());
    }

    /// The host takes no other, and says only that it does not.
    #[test]
    fn a_key_of_another_kind_is_no_device_key() {
        use russh::keys::ssh_key::private::{KeypairData, OpaqueKeypair};
        use russh::keys::ssh_key::public::OpaquePublicKey;

        let public = OpaquePublicKey::new(vec![7; 32], Algorithm::new("other@example").unwrap());
        let other = KeypairData::Other(OpaqueKeypair::new(vec![7; 32], public));
        let key = PrivateKey::try_from(other).unwrap();
        assert!(matches!(
            DeviceKey::from_private(key),
            Err(DeviceKeyError::Damaged)
        ));
    }
}
