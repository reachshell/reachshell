//! The verification code the helper tells the host person.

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
    fn ct_eq_agrees_with_eq() {
        assert!(code("483921").ct_eq(&code("483921")));
        assert!(!code("483921").ct_eq(&code("483920")));
    }

    proptest! {
        #[test]
        fn parse_never_panics(s in ".*") {
            let _ = s.parse::<VerificationCode>();
        }
    }
}
