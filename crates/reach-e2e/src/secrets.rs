//! Looks for a secret that a test knows, in every way it could be written.

use std::path::Path;

use data_encoding::{BASE64, BASE64_NOPAD, BASE64URL, BASE64URL_NOPAD, HEXLOWER, HEXUPPER};

/// The ways bytes could show in a text.
pub fn spellings(bytes: &[u8]) -> Vec<String> {
    let list = |hex: bool| {
        bytes
            .iter()
            .map(|byte| {
                if hex {
                    format!("{byte:x}")
                } else {
                    byte.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut all = vec![
        BASE64.encode(bytes),
        BASE64_NOPAD.encode(bytes),
        BASE64URL.encode(bytes),
        BASE64URL_NOPAD.encode(bytes),
        HEXLOWER.encode(bytes),
        HEXUPPER.encode(bytes),
        list(false),
        list(true),
        // As `Debug` of a byte string shows it.
        bytes.escape_ascii().to_string(),
    ];
    if let Ok(text) = std::str::from_utf8(bytes) {
        all.push(text.to_owned());
    }
    all
}

/// Something that must not be in a text, in any of its spellings.
pub struct Secret {
    pub name: &'static str,
    pub spellings: Vec<String>,
}

impl Secret {
    pub fn found_in(&self, text: &str) -> bool {
        self.spellings
            .iter()
            .any(|spelling| text.contains(spelling))
    }
}

/// The content of every file in `dir`.
pub fn read_all(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect()
}
