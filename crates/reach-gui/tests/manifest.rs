//! What the window must not reach, read from the crate's own files.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;

/// Untrusted text reaches the window only as `reach-app` hands it over.
#[test]
fn the_window_has_no_edge_to_the_text_rules_or_the_terminal() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let manifest = std::fs::read_to_string(manifest).unwrap();
    for name in ["reach-text", "reach-term"] {
        assert!(!manifest.contains(name), "Cargo.toml names {name}");
    }
}

/// Events of the host core go to the model in `reach-app`, never to the window.
#[test]
fn the_window_names_no_host_event() {
    let mut directories = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    let mut files = 0;
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
                continue;
            }
            files += 1;
            let source = std::fs::read_to_string(&path).unwrap();
            assert!(!source.contains("HostEvent"), "{}", path.display());
        }
    }
    assert!(files > 1, "the source was not found");
}
