//! What the manifests of the crates promise each other.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;

/// The lines of a table of a manifest, without comments.
fn table(manifest: &str, name: &str) -> Vec<String> {
    let header = format!("[{name}]");
    manifest
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != header)
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// A crate with a `platform` module that has `unsafe` in it cannot take over the
/// lints of the workspace, which forbid it, and has a copy of the others.
#[test]
fn a_crate_with_lints_of_its_own_has_all_of_the_workspaces() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |path: &Path| std::fs::read_to_string(path).unwrap();
    let workspace = read(&root.join("Cargo.toml"));
    let common = table(&workspace, "workspace.lints.clippy");
    assert!(!common.is_empty());
    assert_eq!(
        table(&workspace, "workspace.lints.rust"),
        [r#"unsafe_code = "forbid""#]
    );
    let mut copies = 0;
    for entry in std::fs::read_dir(root.join("crates")).unwrap() {
        let path = entry.unwrap().path().join("Cargo.toml");
        let manifest = read(&path);
        if table(&manifest, "lints") == ["workspace = true"] {
            continue;
        }
        copies += 1;
        let crate_file = path.display();
        assert_eq!(
            table(&manifest, "lints.rust"),
            [r#"unsafe_code = "deny""#],
            "{crate_file}"
        );
        let own = table(&manifest, "lints.clippy");
        for lint in &common {
            assert!(own.contains(lint), "{crate_file} lacks {lint}");
        }
        let documented = r#"undocumented_unsafe_blocks = "deny""#;
        assert!(own.iter().any(|lint| lint == documented), "{crate_file}");
    }
    assert!(copies > 0, "no crate has lints of its own");
}

/// The fuzz targets stop at an overflow. What is shipped must not go on with a
/// wrapped number where they would have stopped.
#[test]
fn a_release_checks_for_overflow_as_the_fuzz_targets_do() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for manifest in ["Cargo.toml", "fuzz/Cargo.toml"] {
        let text = std::fs::read_to_string(root.join(manifest)).unwrap();
        let release = table(&text, "profile.release");
        assert!(
            release.iter().any(|line| line == "overflow-checks = true"),
            "{manifest}: {release:?}"
        );
        // A test can plant a panic in a host that has these.
        assert!(!text.contains("debug-assertions"), "{manifest}");
        // A table for one package would take it out again.
        assert!(!text.contains("overflow-checks = false"), "{manifest}");
    }
}
