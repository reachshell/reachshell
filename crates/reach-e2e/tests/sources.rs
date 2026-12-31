//! What no test of behaviour can hold for every place in the source.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};

/// Every Rust file below the `src` of a crate.
fn sources() -> Vec<PathBuf> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut directories: Vec<PathBuf> = std::fs::read_dir(crates)
        .unwrap()
        .map(|entry| entry.unwrap().path().join("src"))
        .filter(|path| path.is_dir())
        .collect();
    let mut sources = Vec::new();
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else if path.extension().is_some_and(|name| name == "rs") {
                sources.push(path);
            }
        }
    }
    sources
}

/// The error of a task that was waited for quotes what a panic in it said, which can
/// be anything. `reach_transfer::unfinished` stands in for it.
#[test]
fn no_error_of_a_task_is_made_a_text() {
    let (mut steps, mut quoted) = (0, Vec::new());
    for path in sources() {
        let source: String = std::fs::read_to_string(&path)
            .unwrap()
            .split_whitespace()
            .collect();
        steps += source.matches("spawn_blocking(").count();
        for (_, after) in source.match_indices(".await.map_err(").map(|(at, found)| {
            let after = &source[at + found.len()..];
            (at, after.split([';', '?']).next().unwrap())
        }) {
            if after.contains("Error::other)") || after.contains("Error::other(error)") {
                quoted.push(path.display().to_string());
            }
        }
    }
    assert!(steps > 10, "the source was not found");
    assert!(quoted.is_empty(), "{quoted:#?}");
}
