//! The one place this crate takes randomness from.

use zeroize::Zeroizing;

/// The operating system could not provide randomness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EntropyError;

/// Fresh random bytes, wiped on drop. A failure is an error: there is no
/// fallback.
pub(crate) fn random<const N: usize>() -> Result<Zeroizing<[u8; N]>, EntropyError> {
    let mut bytes = Zeroizing::new([0; N]);
    getrandom::fill(bytes.as_mut_slice()).map_err(|_| EntropyError)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The device key and the verification code are made of it.
    #[test]
    fn bytes_are_drawn_anew_each_time() {
        let (one, other) = (random::<32>().unwrap(), random::<32>().unwrap());
        assert_ne!(*one, *other);
        // Not the bytes the buffer was made with.
        assert!(one.iter().any(|&byte| byte != one[0]));
    }
}
