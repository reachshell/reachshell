//! The verification code the helper tells the host person.

use core::convert::Infallible;
use core::fmt;
use core::str::FromStr;

use subtle::ConstantTimeEq;

/// Number of distinct codes: six decimal digits.
const CODE_SPACE: u32 = 1_000_000;

/// Largest multiple of [`CODE_SPACE`] that fits in a `u32`. Values from here on
/// would make low codes slightly more likely.
const REJECT_FROM: u32 = 4_294_000_000;

/// A six-digit verification code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerificationCode(u32);

impl VerificationCode {
    /// A uniform code from four uniform bytes, or `None` if these bytes would
    /// bias the result and fresh ones are needed (rejection sampling).
    pub fn from_entropy(bytes: [u8; 4]) -> Option<Self> {
        let value = u32::from_be_bytes(bytes);
        (value < REJECT_FROM).then_some(Self(value % CODE_SPACE))
    }

    /// Whether the two are the same code, compared in constant time.
    pub fn ct_eq(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0).into()
    }

    /// The real code and two distinct decoys, the real one at a random place.
    ///
    /// `entropy` must return fresh random bytes on every call: this draws until
    /// it has two usable decoys, so a constant source would never finish.
    pub fn candidates(real: Self, mut entropy: impl FnMut() -> [u8; 4]) -> [Self; 3] {
        match Self::try_candidates(real, || Ok::<_, Infallible>(entropy())) {
            Ok(candidates) => candidates,
            Err(never) => match never {},
        }
    }

    /// [`candidates`](Self::candidates) from a source that can fail.
    ///
    /// The source also has to fail when it cannot make progress: as long as it
    /// answers, this keeps drawing until it has two usable decoys.
    ///
    /// # Errors
    ///
    /// The first error of `entropy`.
    pub fn try_candidates<E>(
        real: Self,
        mut entropy: impl FnMut() -> Result<[u8; 4], E>,
    ) -> Result<[Self; 3], E> {
        let mut draw_other_than = |taken: [Self; 2]| loop {
            if let Some(code) = Self::from_entropy(entropy()?).filter(|c| !taken.contains(c)) {
                break Ok(code);
            }
        };
        let first = draw_other_than([real, real])?;
        let second = draw_other_than([real, first])?;
        // 2^32 leaves a remainder of 1 when divided by 3: drop that one value.
        let place = loop {
            let value = u32::from_be_bytes(entropy()?);
            if value < u32::MAX {
                break value % 3;
            }
        };
        Ok(match place {
            0 => [real, first, second],
            1 => [first, real, second],
            _ => [first, second, real],
        })
    }
}

impl fmt::Display for VerificationCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:06}", self.0)
    }
}

/// The text is not a six-digit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a verification code is six digits")]
pub struct VerificationCodeError;

impl FromStr for VerificationCode {
    type Err = VerificationCodeError;

    /// Exactly six ASCII digits, with one optional space after the third.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let digits = match text.as_bytes() {
            [a, b, c, d, e, f] | [a, b, c, b' ', d, e, f] => [a, b, c, d, e, f],
            _ => return Err(VerificationCodeError),
        };
        digits
            .into_iter()
            .try_fold(0, |value, &digit| {
                digit
                    .is_ascii_digit()
                    .then(|| value * 10 + u32::from(digit - b'0'))
            })
            .map(Self)
            .ok_or(VerificationCodeError)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn code(text: &str) -> VerificationCode {
        text.parse().unwrap()
    }

    /// splitmix64, so that a failing case can be replayed from its seed. No
    /// test needs more than a few draws: one that keeps drawing is failed here
    /// instead of running for ever.
    fn seeded(mut state: u64) -> impl FnMut() -> [u8; 4] {
        let mut left = 1000;
        move || {
            assert!(left > 0, "usable bytes keep being refused");
            left -= 1;
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            let [a, b, c, d, ..] = (z ^ (z >> 31)).to_be_bytes();
            [a, b, c, d]
        }
    }

    /// Returns the given values in order.
    fn scripted<const N: usize>(values: [u32; N]) -> impl FnMut() -> [u8; 4] {
        let mut values = values.into_iter();
        move || values.next().unwrap().to_be_bytes()
    }

    #[test]
    fn displays_six_digits() {
        assert_eq!(
            VerificationCode::from_entropy([0, 0, 0, 7])
                .unwrap()
                .to_string(),
            "000007"
        );
    }

    #[test]
    fn rejects_biased_range() {
        assert!(VerificationCode::from_entropy(4_294_000_000u32.to_be_bytes()).is_none());
        assert!(VerificationCode::from_entropy(u32::MAX.to_be_bytes()).is_none());
        let last = VerificationCode::from_entropy(4_293_999_999u32.to_be_bytes()).unwrap();
        assert_eq!(last.to_string(), "999999");
    }

    #[test]
    fn parses_with_optional_space() {
        assert_eq!(code("483 921"), code("483921"));
        assert_eq!(code("000007").to_string(), "000007");
    }

    #[test]
    fn rejects_five_digits_and_letters() {
        for bad in [
            "",
            "48392",
            "48392a",
            "4839210",
            "48 3921",
            "4839 21",
            "483  921",
            "483-921",
            " 483921",
            "483921 ",
            "483 92",
            "+83921",
            "４８３９２１",
        ] {
            assert!(bad.parse::<VerificationCode>().is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn candidates_redraws_rejected_and_colliding_entropy() {
        // decoy: rejected, equals real, 2; second decoy: equals first, 3; position: rejected, 1.
        let entropy = scripted([u32::MAX, 1, 2, 2, 3, u32::MAX, 1]);
        let got = VerificationCode::candidates(code("000001"), entropy);
        assert_eq!(got, [code("000002"), code("000001"), code("000003")]);
    }

    #[test]
    fn candidates_places_real_at_every_position() {
        for (draw, expected) in [(0, [1, 2, 3]), (1, [2, 1, 3]), (2, [2, 3, 1])] {
            let got = VerificationCode::candidates(code("000001"), scripted([2, 3, draw]));
            assert_eq!(
                got.map(|c| c.to_string()),
                expected.map(|n| format!("{n:06}"))
            );
        }
    }

    #[test]
    fn ct_eq_agrees_with_eq() {
        assert!(code("483921").ct_eq(&code("483921")));
        assert!(!code("483921").ct_eq(&code("483920")));
    }

    #[test]
    fn a_failing_source_ends_the_drawing() {
        // Fails on the draw of a decoy and on the draw of the position.
        for good in [0, 1, 2] {
            let mut left = good;
            let mut next = 2;
            let drawn = VerificationCode::try_candidates(code("000001"), || {
                if left == 0 {
                    return Err("no entropy");
                }
                left -= 1;
                next += 1;
                Ok(u32::to_be_bytes(next))
            });
            assert_eq!(drawn, Err("no entropy"), "after {good} draws");
        }
    }

    proptest! {
        #[test]
        fn candidates_distinct_and_contain_real(seed in any::<u64>()) {
            let mut entropy = seeded(seed);
            let real = loop {
                if let Some(c) = VerificationCode::from_entropy(entropy()) {
                    break c;
                }
            };
            let [a, b, c] = VerificationCode::candidates(real, entropy);
            prop_assert!(a != b && b != c && a != c);
            prop_assert_eq!([a, b, c].iter().filter(|x| **x == real).count(), 1);
        }

        #[test]
        fn parse_never_panics(s in ".*") {
            let _ = s.parse::<VerificationCode>();
        }
    }
}
