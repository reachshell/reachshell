//! The one place this crate takes randomness from.

use zeroize::Zeroizing;

/// The operating system could not provide randomness.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the operating system provides no randomness")]
pub(crate) struct EntropyError;

/// Fresh random bytes, wiped on drop. A failure is an error: there is no
/// fallback.
pub(crate) fn random<const N: usize>() -> Result<Zeroizing<[u8; N]>, EntropyError> {
    let mut bytes = Zeroizing::new([0; N]);
    getrandom::fill(bytes.as_mut_slice()).map_err(|_| EntropyError)?;
    Ok(bytes)
}
