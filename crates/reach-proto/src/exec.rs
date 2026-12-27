//! What the helper sends to the host to authenticate and to run a command.

use core::fmt;
use core::str::FromStr;

use data_encoding::BASE64URL_NOPAD;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::code::VerificationCode;
use crate::ids::OneTimeSecret;
use crate::limits::{MAX_AUTH_PASSWORD_LEN, SECRET_B64_LEN, SECRET_LEN, VERIFICATION_CODE_LEN};

/// The shell that runs a command on the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shell {
    /// POSIX `sh`.
    Sh,
    /// Bash.
    Bash,
    /// PowerShell 6 and later.
    Pwsh,
    /// Windows PowerShell.
    Powershell,
    /// The Windows command prompt.
    Cmd,
}

/// The text is not the name of a [`Shell`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the shell must be one of sh, bash, pwsh, powershell or cmd")]
pub struct ShellError;

impl fmt::Display for Shell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Shell::Sh => "sh",
            Shell::Bash => "bash",
            Shell::Pwsh => "pwsh",
            Shell::Powershell => "powershell",
            Shell::Cmd => "cmd",
        })
    }
}

impl FromStr for Shell {
    type Err = ShellError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "sh" => Ok(Shell::Sh),
            "bash" => Ok(Shell::Bash),
            "pwsh" => Ok(Shell::Pwsh),
            "powershell" => Ok(Shell::Powershell),
            "cmd" => Ok(Shell::Cmd),
            _ => Err(ShellError),
        }
    }
}

/// What precedes the text of a command: the payload of the SSH `exec` request,
/// as JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecHeader {
    /// Number of the command within its session.
    pub seq: u64,
    /// The shell to use, or `None` for the host's default. The field itself is
    /// required: left to itself, serde would take a missing one for `None`.
    #[serde(deserialize_with = "Option::deserialize")]
    pub shell: Option<Shell>,
    /// How long the command may run, in seconds. The host checks the range.
    pub timeout_secs: u32,
}

/// The text is not an authentication password. Never quotes the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not an authentication password")]
pub struct AuthPasswordError;

/// What the helper sends as the SSH password: the one-time secret and the
/// verification code it drew for this connection.
///
/// There is no `Display`, and `Debug` shows nothing of the secret.
pub struct AuthPassword {
    /// The secret from the invite.
    pub secret: OneTimeSecret,
    /// The code the host person is asked to pick.
    pub code: VerificationCode,
}

impl AuthPassword {
    /// `<secret as unpadded base64url>.<six digits>`, wiped on drop.
    pub fn encode(&self) -> Zeroizing<String> {
        // Sized once: a growing buffer would leave copies of the secret behind.
        let mut text = Zeroizing::new(String::with_capacity(MAX_AUTH_PASSWORD_LEN));
        BASE64URL_NOPAD.encode_append(self.secret.expose(), &mut text);
        text.push('.');
        text.push_str(&self.code.to_string());
        text
    }

    /// Reads exactly what [`encode`](Self::encode) writes.
    pub fn parse(text: &str) -> Result<Self, AuthPasswordError> {
        if text.len() > MAX_AUTH_PASSWORD_LEN {
            return Err(AuthPasswordError);
        }
        let (secret, code) = text.split_once('.').ok_or(AuthPasswordError)?;
        // `VerificationCode` also reads the spaced form people type, which is
        // longer. `decode_mut` panics unless the lengths match.
        if secret.len() != SECRET_B64_LEN || code.len() != VERIFICATION_CODE_LEN {
            return Err(AuthPasswordError);
        }
        let code = code.parse().map_err(|_| AuthPasswordError)?;
        // Decoding into our own buffer means a failure leaves no unwiped copy.
        let mut bytes = Zeroizing::new([0; SECRET_LEN]);
        BASE64URL_NOPAD
            .decode_mut(secret.as_bytes(), bytes.as_mut_slice())
            .map_err(|_| AuthPasswordError)?;
        Ok(Self {
            secret: OneTimeSecret::from_bytes(*bytes),
            code,
        })
    }
}

impl fmt::Debug for AuthPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthPassword")
            .field("secret", &self.secret)
            .field("code", &self.code)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::MAX_AUTH_PASSWORD_LEN;
    use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
    use proptest::prelude::*;

    const SHELLS: [(Shell, &str); 5] = [
        (Shell::Sh, "sh"),
        (Shell::Bash, "bash"),
        (Shell::Pwsh, "pwsh"),
        (Shell::Powershell, "powershell"),
        (Shell::Cmd, "cmd"),
    ];

    /// 32 bytes whose base64url form uses both `-` and `_`.
    const SECRET: [u8; 32] = [0xfb; 32];

    fn sample() -> AuthPassword {
        AuthPassword {
            secret: OneTimeSecret::from_bytes(SECRET),
            code: "004217".parse().unwrap(),
        }
    }

    fn valid_b64() -> String {
        BASE64URL_NOPAD.encode(&SECRET)
    }

    #[test]
    fn header_round_trip() {
        let header = ExecHeader {
            seq: u64::MAX,
            shell: Some(Shell::Bash),
            timeout_secs: u32::MAX,
        };
        let json = serde_json::to_string(&header).unwrap();
        assert_eq!(
            json,
            r#"{"seq":18446744073709551615,"shell":"bash","timeout_secs":4294967295}"#
        );
        assert_eq!(serde_json::from_str::<ExecHeader>(&json).unwrap(), header);
        let default_shell: ExecHeader =
            serde_json::from_str(r#"{"seq":1,"shell":null,"timeout_secs":5}"#).unwrap();
        assert_eq!(default_shell.shell, None);
    }

    #[test]
    fn header_rejects_unknown_fields() {
        assert!(
            serde_json::from_str::<ExecHeader>(
                r#"{"seq":1,"shell":null,"timeout_secs":5,"cwd":"/"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn header_rejects_malformed() {
        for json in [
            "",
            "{}",
            r#"{"shell":null,"timeout_secs":5}"#,
            r#"{"seq":1,"shell":null}"#,
            r#"{"seq":1,"timeout_secs":5}"#,
            r#"{"seq":-1,"shell":null,"timeout_secs":5}"#,
            r#"{"seq":1,"shell":null,"timeout_secs":4294967296}"#,
            r#"{"seq":1,"shell":"zsh","timeout_secs":5}"#,
            r#"{"seq":1,"shell":"Bash","timeout_secs":5}"#,
            r#"{"seq":1,"seq":2,"shell":null,"timeout_secs":5}"#,
            r#"{"seq":1,"shell":null,"timeout_secs":5} x"#,
        ] {
            assert!(
                serde_json::from_str::<ExecHeader>(json).is_err(),
                "accepted {json}"
            );
        }
    }

    #[test]
    fn header_shell_names() {
        assert_eq!(
            serde_json::to_string(&Shell::Powershell).unwrap(),
            "\"powershell\""
        );
    }

    #[test]
    fn shell_display_from_str_and_serde_agree() {
        for (shell, name) in SHELLS {
            let json = format!("\"{name}\"");
            assert_eq!(shell.to_string(), name);
            assert_eq!(name.parse::<Shell>(), Ok(shell));
            assert_eq!(serde_json::to_string(&shell).unwrap(), json);
            assert_eq!(serde_json::from_str::<Shell>(&json).unwrap(), shell);
        }
        for bad in ["", "zsh", "Bash", "BASH", " sh", "sh ", "cmd.exe"] {
            assert_eq!(bad.parse::<Shell>(), Err(ShellError), "{bad:?}");
        }
    }

    #[test]
    fn auth_password_wire_form() {
        let text = sample().encode();
        assert_eq!(*text, format!("{}.004217", valid_b64()));
        assert_eq!(text.len(), MAX_AUTH_PASSWORD_LEN);
    }

    #[test]
    fn auth_password_round_trip() {
        let p = sample();
        let q = AuthPassword::parse(&p.encode()).unwrap();
        assert!(q.secret.ct_eq(&p.secret));
        assert_eq!(q.code, p.code);
    }

    #[test]
    fn auth_password_rejects_malformed() {
        let b64 = valid_b64();
        // The last of 43 characters carries two bits that must be zero.
        let trailing_bits = format!("{}B", "A".repeat(42));
        for s in [
            "",
            ".",
            "abc",
            "abc.123456",
            &b64,
            &format!("{b64}."),
            &format!("{b64}.12345"),
            &format!("{b64}.1234567"),
            &format!("{b64}.123456.x"),
            &format!("{b64}.123456."),
            &format!("{b64}.123 456"),
            &format!("{b64}.12345a"),
            &format!("{b64}.+12345"),
            &format!("{b64}.１２３４５６"),
            &format!("{b64}123456"),
            &format!("{b64}..123456"),
            &format!(" {b64}.123456"),
            &format!("{b64}.123456\n"),
            &format!("{}.123456", &b64[1..]),
            &format!("{b64}A.123456"),
            &format!("{b64}=.123456"),
            &format!("{}=.123456", &b64[1..]),
            &format!("{}+.123456", &b64[1..]),
            &format!("{}/.123456", &b64[1..]),
            &format!("{}é.123456", &b64[2..]),
            &format!("{trailing_bits}.123456"),
            &"A".repeat(100_000),
        ] {
            assert!(
                matches!(AuthPassword::parse(s), Err(AuthPasswordError)),
                "accepted {s:?}"
            );
        }
    }

    #[test]
    fn auth_password_debug_shows_code_but_no_secret() {
        let shown = format!("{:?}", sample());
        assert_eq!(
            shown,
            "AuthPassword { secret: OneTimeSecret(<redacted>), code: VerificationCode(4217) }"
        );
        assert!(!shown.contains(&valid_b64()));
        assert!(!shown.contains(&HEXLOWER.encode(&SECRET)));
        assert!(!shown.contains("251"));
    }

    #[test]
    fn auth_password_error_quotes_nothing() {
        let text = format!("{}.12345x", valid_b64());
        let Err(error) = AuthPassword::parse(&text) else {
            panic!("accepted");
        };
        assert_eq!(error.to_string(), "not an authentication password");
        assert_eq!(format!("{error:?}"), "AuthPasswordError");
    }

    proptest! {
        #[test]
        fn auth_password_parse_never_panics(s in ".*") {
            let _ = AuthPassword::parse(&s);
        }

        #[test]
        fn auth_password_parse_never_panics_near_the_form(s in "[A-Za-z0-9_é-]{41,44}\\.?.{0,8}") {
            let _ = AuthPassword::parse(&s);
        }

        #[test]
        fn auth_password_round_trip_any(bytes in any::<[u8; 32]>(), code in 0u32..1_000_000) {
            let p = AuthPassword {
                secret: OneTimeSecret::from_bytes(bytes),
                code: format!("{code:06}").parse().unwrap(),
            };
            let q = AuthPassword::parse(&p.encode()).unwrap();
            prop_assert!(q.secret.ct_eq(&p.secret));
            prop_assert_eq!(q.code, p.code);
        }
    }
}
