//! What a session is called, and what the helper is called.

use std::iter::once;

use reach_client::ipc::validate_name;
use reach_proto::limits::MAX_SESSION_NAME_LEN;

use super::{ID_CHARS_AGAIN, NAME_STEM_CHARS};

// So no name is ever cut, which would cost it characters of the ID.
const _: () = assert!(NAME_STEM_CHARS + 1 + ID_CHARS_AGAIN == MAX_SESSION_NAME_LEN);

/// What a session is called if nothing is left of what was typed.
const NO_STEM: &str = "host";

/// The name of a session, as the session process takes one: 1 to 32 characters of
/// `a-z`, `0-9` and `-`. It becomes part of the name of a socket or pipe and of a
/// command, and there is no value of this type with anything else in it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SessionName {
    /// Zeros behind the name.
    bytes: [u8; MAX_SESSION_NAME_LEN],
    len: usize,
}

impl SessionName {
    /// Reads a name by the rule of [`validate_name`]. None if it is none.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        validate_name(name).ok()?;
        let mut bytes = [0; MAX_SESSION_NAME_LEN];
        bytes
            .get_mut(..name.len())?
            .copy_from_slice(name.as_bytes());
        Some(Self {
            bytes,
            len: name.len(),
        })
    }

    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        let name = self.bytes.get(..self.len).unwrap_or_default();
        // It is ASCII.
        std::str::from_utf8(name).unwrap_or_default()
    }
}

/// What a session name has of what was typed: small letters and digits of ASCII,
/// the German letters written out, one hyphen for each run of anything else between
/// them and none at either end. At most [`NAME_STEM_CHARS`]; it may be empty.
pub(crate) fn stem(typed: &str) -> String {
    let mut stem = String::new();
    let mut gap = false;
    for c in typed.chars().flat_map(char::to_lowercase) {
        if stem.len() >= NAME_STEM_CHARS {
            break;
        }
        let written_out = match c {
            'a'..='z' | '0'..='9' => "",
            'ä' => "ae",
            'ö' => "oe",
            'ü' => "ue",
            'ß' => "ss",
            _ => {
                gap = true;
                continue;
            }
        };
        if gap && !stem.is_empty() {
            stem.push('-');
        }
        gap = false;
        if written_out.is_empty() {
            stem.push(c);
        } else {
            stem.push_str(written_out);
        }
    }
    // All of it is ASCII, so this is between characters.
    stem.truncate(NAME_STEM_CHARS);
    stem.truncate(stem.trim_end_matches('-').len());
    stem
}

fn stem_or_host(typed: &str) -> String {
    Some(stem(typed))
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| NO_STEM.to_owned())
}

/// What a session is called, from what was typed in "Who are you helping?" and the
/// first characters of its ID: [`ID_CHARS`](super::ID_CHARS) of them, or
/// [`ID_CHARS_AGAIN`] if a session of the shorter name runs. They keep a sentence
/// that an agent still has from reaching the next session with the same person
/// (threat 10).
///
/// `session_id` is a [`SessionId`](reach_proto::ids::SessionId) as it is written.
/// The host chose it, so a character that no name has is left out of any other text.
pub(crate) fn session_name(typed: &str, session_id: &str, id_chars: usize) -> SessionName {
    let stem = stem_or_host(typed);
    let id = session_id
        .bytes()
        .take(id_chars)
        .filter(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
    let mut bytes = [0; MAX_SESSION_NAME_LEN];
    let mut len = 0;
    for (place, byte) in bytes
        .iter_mut()
        .zip(stem.bytes().chain(once(b'-')).chain(id))
    {
        *place = byte;
        len += 1;
    }
    SessionName { bytes, len }
}

/// The name as far as it is known before the invite is checked, for the line under
/// the field.
pub(crate) fn name_to_come(typed: &str) -> String {
    format!("{}-…", stem_or_host(typed))
}

/// The helper's own name as the other person will see it at the approval, by the
/// host's rule. None if nothing is left: then the field counts as empty.
pub(crate) fn own_label(typed: &str) -> Option<String> {
    reach_host::cleaned_label(typed)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use reach_client::ipc::validate_name;
    use reach_proto::ids::SessionId;
    use reach_proto::limits::{MAX_LABEL_CHARS, MAX_SESSION_NAME_LEN};

    use super::*;
    use crate::helping::{ID_CHARS, ID_CHARS_AGAIN};

    const ID: &str = "3fa9c1d2000102030405060708090a0b";

    fn named(typed: &str) -> String {
        session_name(typed, ID, ID_CHARS).as_str().to_owned()
    }

    #[test]
    fn a_name_is_made_of_what_was_typed() {
        for (typed, name) in [
            ("Jörg M.", "joerg-m-3fa9"),
            ("", "host-3fa9"),
            ("山田", "host-3fa9"),
            ("---", "host-3fa9"),
            ("Straße  ÄÖÜ", "strasse-aeoeue-3fa9"),
            ("GROẞ 7", "gross-7-3fa9"),
            // Nothing that is more than a name gets through.
            ("--help", "help-3fa9"),
            ("../../etc/passwd", "etc-passwd-3fa9"),
            (r"..\pipe\x", "pipe-x-3fa9"),
            ("a\"; rm -rf ~ #\n$(b)`c`\0", "a-rm-rf-b-c-3fa9"),
            ("CON", "con-3fa9"),
            ("nul.txt", "nul-txt-3fa9"),
            ("\u{202e}anna\u{200b}", "anna-3fa9"),
        ] {
            assert_eq!(named(typed), name, "{typed:?}");
        }
        let long = "a".repeat(40);
        assert_eq!(named(&long), format!("{}-3fa9", "a".repeat(23)));
        let again = session_name(&long, ID, ID_CHARS_AGAIN);
        assert_eq!(again.as_str(), format!("{}-3fa9c1d2", "a".repeat(23)));
        assert_eq!(again.as_str().len(), MAX_SESSION_NAME_LEN);
        // Cut inside what one letter became, and no hyphen is left at the cut.
        let cut = format!("{}ß", "a".repeat(22));
        assert_eq!(named(&cut), format!("{}s-3fa9", "a".repeat(22)));
        let cut = format!("{} b", "a".repeat(22));
        assert_eq!(named(&cut), format!("{}-3fa9", "a".repeat(22)));
    }

    fn ids() -> impl Strategy<Value = String> {
        any::<[u8; 16]>().prop_map(|bytes| SessionId::from_bytes(bytes).to_string())
    }

    proptest! {
        #[test]
        fn whatever_is_typed_gives_a_name_the_session_process_accepts(
            typed in any::<String>(), id in ids(), eight in any::<bool>()
        ) {
            let chars = if eight { ID_CHARS_AGAIN } else { ID_CHARS };
            let name = session_name(&typed, &id, chars);
            prop_assert!(validate_name(name.as_str()).is_ok(), "{name:?}");
            let end = format!("-{}", &id[..chars]);
            prop_assert!(name.as_str().ends_with(&end), "{name:?}");
            prop_assert!(!name.as_str().starts_with('-'), "{name:?}");
            prop_assert_eq!(SessionName::parse(name.as_str()), Some(name));
        }

        /// Also if what is handed in as the ID is none.
        #[test]
        fn no_id_gives_a_name_that_is_none(
            typed in any::<String>(), id in any::<String>(), chars in any::<usize>()
        ) {
            let name = session_name(&typed, &id, chars);
            prop_assert!(validate_name(name.as_str()).is_ok(), "{name:?}");
        }

        #[test]
        fn a_name_is_read_by_the_rule_of_the_session_process(name in "[a-zA-Z0-9 ./-]{0,34}") {
            let read = SessionName::parse(&name);
            prop_assert_eq!(read.is_some(), validate_name(&name).is_ok());
            if let Some(read) = read {
                prop_assert_eq!(read.as_str(), name);
            }
        }
    }

    #[test]
    fn what_is_no_session_name_is_not_read_as_one() {
        let long = "a".repeat(33);
        for bad in ["", "A", "a b", "a/b", r"a\b", "a\n", "ä", "a\0", &long] {
            assert_eq!(SessionName::parse(bad), None, "{bad:?}");
        }
        let longest = "a".repeat(32);
        for good in ["a", "host-3fa9", &longest] {
            assert_eq!(SessionName::parse(good).unwrap().as_str(), good);
        }
    }

    #[test]
    fn the_line_under_the_field_shows_the_name_to_come() {
        assert_eq!(name_to_come("Jörg M."), "joerg-m-…");
        assert_eq!(name_to_come(""), "host-…");
        assert_eq!(name_to_come("山田"), "host-…");
    }

    /// The rule itself is tested in `reach-host`, against what the approval shows.
    #[test]
    fn the_own_name_is_what_the_host_will_show() {
        let long = "a".repeat(MAX_LABEL_CHARS + 1);
        for (typed, shown) in [
            (" Anna \t\n B. ", Some("Anna B.")),
            ("An\u{200b}na\u{202e}\u{1b}", Some("Anna")),
            (&long, Some(&long[..MAX_LABEL_CHARS])),
            ("unknown", Some("unknown")),
            ("🙂", None),
            ("", None),
        ] {
            assert_eq!(own_label(typed).as_deref(), shown, "{typed:?}");
        }
    }
}
