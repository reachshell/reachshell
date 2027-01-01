//! The search path of Windows as a text: folders with a semicolon between them.
//! What is changed is one entry, and every other character stays as it was.

/// The path with this entry behind all others, so that no program of another folder is
/// hidden by one in it. None if it is there already, whatever the case of its letters
/// and with a `\` at its end or without.
#[must_use]
pub fn with_entry(path: &str, entry: &str) -> Option<String> {
    let plain = |entry: &str| entry.strip_suffix('\\').unwrap_or(entry).to_lowercase();
    if path.split(';').any(|one| plain(one) == plain(entry)) {
        return None;
    }
    Some(if path.is_empty() {
        entry.to_owned()
    } else if path.ends_with(';') {
        // With one behind it too, so that taking it out leaves what was there.
        format!("{path}{entry};")
    } else {
        format!("{path};{entry}")
    })
}

/// The path without this entry. Only what is written exactly like it goes, also if it
/// is there twice. None if it is not there.
#[must_use]
pub fn without_entry(path: &str, entry: &str) -> Option<String> {
    let all = path.split(';');
    let others: Vec<&str> = all.clone().filter(|one| *one != entry).collect();
    (others.len() < all.count()).then(|| others.join(";"))
}

/// Whether a folder stays one entry and itself there. A `;` would make two of it, `%`
/// stands around the name of a variable, and a quotation mark is taken out.
#[must_use]
pub fn can_be_entry(folder: &str) -> bool {
    !folder.is_empty() && !folder.contains([';', '%', '"', '\0'])
}

/// As long as a variable of Windows can be, in units of UTF-16 and with the zero behind
/// it.
pub const MOST_OF_PATH: usize = 32_767;

/// Whether the path is no longer than that.
#[must_use]
pub fn fits(path: &str) -> bool {
    path.encode_utf16().count() < MOST_OF_PATH
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const OURS: &str = r"C:\Users\Jörg Müller\AppData\Local\Programs\reachshell";

    fn with(path: &str) -> String {
        with_entry(path, OURS).expect("it is there already")
    }

    #[test]
    fn adding_twice_adds_once() {
        let once = with(r"C:\a");
        assert_eq!(once, format!(r"C:\a;{OURS}"));
        assert_eq!(with_entry(&once, OURS), None);
        // Windows takes each of these for the same folder.
        for same in [
            OURS.to_uppercase(),
            OURS.to_lowercase(),
            format!(r"{OURS}\"),
        ] {
            let path = format!(r"{same};C:\a");
            assert_eq!(with_entry(&path, OURS), None, "{path}");
        }
    }

    #[test]
    fn removing_takes_exactly_our_entry() {
        let path = format!(r"C:\a;{OURS};C:\b");
        assert_eq!(without_entry(&path, OURS).as_deref(), Some(r"C:\a;C:\b"));
        assert_eq!(without_entry(OURS, OURS).as_deref(), Some(""));
        // Somebody else wrote these.
        for other in [
            "",
            r"C:\a",
            &OURS.to_uppercase(),
            &OURS.replace("Users", "users"),
            &format!(r"{OURS}\"),
        ] {
            assert_eq!(without_entry(other, OURS), None, "{other}");
        }
    }

    #[test]
    fn with_and_without_a_trailing_semicolon() {
        for (before, after) in [
            ("", OURS.to_owned()),
            (r"C:\a", format!(r"C:\a;{OURS}")),
            (r"C:\a;", format!(r"C:\a;{OURS};")),
            (r"C:\a;;", format!(r"C:\a;;{OURS};")),
            (";", format!(";{OURS};")),
        ] {
            assert_eq!(with(before), after);
            assert_eq!(without_entry(&after, OURS).as_deref(), Some(before));
        }
    }

    #[test]
    fn an_entry_that_only_starts_like_ours_stays() {
        for other in [
            format!("{OURS}2"),
            format!(r"{OURS}\bin"),
            format!("{OURS} "),
            format!("\"{OURS}\""),
            format!("x{OURS}"),
        ] {
            assert_eq!(without_entry(&other, OURS), None);
            let both = with(&other);
            assert_eq!(both, format!("{other};{OURS}"));
            assert_eq!(without_entry(&both, OURS).as_deref(), Some(&*other));
        }
    }

    #[test]
    fn a_folder_that_would_be_read_as_another_cannot_be_an_entry() {
        assert!(can_be_entry(OURS));
        for odd in ["", r"C:\a;b", r"C:\%TEMP%\a", "C:\\a\"b", "C:\\a\0b"] {
            assert!(!can_be_entry(odd), "{odd:?}");
        }
    }

    /// In units, of which a letter can have two, and not in bytes or letters.
    #[test]
    fn a_path_is_as_long_as_a_variable_can_be_at_the_most() {
        for (letter, units) in [("x", 1), ("ä", 1), ("\u{1f600}", 2)] {
            let most = letter.repeat((MOST_OF_PATH - 1) / units);
            assert!(fits(&most));
            assert!(!fits(&format!("{most}{letter}")));
        }
    }

    proptest! {
        /// Variables, blanks, empty ones and letters of every kind among them.
        #[test]
        fn other_entries_and_their_order_survive(
            path in r#"([A-Za-z%\\:. "äß漢]{0,12};?){0,8}"#,
            at in any::<prop::sample::Index>(),
        ) {
            let added = with(&path);
            prop_assert!(added.starts_with(&path));
            prop_assert!(added.trim_end_matches(';').ends_with(OURS));
            prop_assert_eq!(without_entry(&added, OURS), Some(path.clone()));
            prop_assert_eq!(without_entry(&path, OURS), None);

            let mut entries: Vec<&str> = path.split(';').collect();
            entries.insert(at.index(entries.len() + 1), OURS);
            prop_assert_eq!(without_entry(&entries.join(";"), OURS), Some(path));
        }
    }
}
