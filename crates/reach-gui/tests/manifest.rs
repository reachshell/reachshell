//! What the window must not reach, read from the crate's own files.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};

/// Untrusted text reaches the window only as `reach-app` hands it over.
#[test]
fn the_window_has_no_edge_to_the_text_rules_or_the_terminal() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let manifest = std::fs::read_to_string(manifest).unwrap();
    for name in ["reach-text", "reach-term"] {
        assert!(!manifest.contains(name), "Cargo.toml names {name}");
    }
}

/// Every file below `src`, with its place.
fn sources() -> Vec<(PathBuf, String)> {
    let mut directories = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    let mut sources = Vec::new();
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            sources.push((path, source));
        }
    }
    assert!(sources.len() > 1, "the source was not found");
    sources
}

/// Events of the host core go to the model in `reach-app`, never to the window.
#[test]
fn the_window_names_no_host_event() {
    for (path, source) in sources() {
        assert!(!source.contains("HostEvent"), "{}", path.display());
    }
}

/// The entry point of the helper programs is there, and nothing of the app has it.
#[test]
fn the_app_runs_only_behind_its_window() {
    let named = sources()
        .iter()
        .map(|(_, source)| source.matches("run_without_a_window").count())
        .sum::<usize>();
    assert_eq!(named, 1);
}

/// Nothing runs before `run`, whose first statement counts (below).
#[test]
fn the_executable_is_run_and_nothing_else() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/main.rs");
    let source = std::fs::read_to_string(source).unwrap();
    let code: Vec<&str> = source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//"))
        .collect();
    assert_eq!(
        code,
        [
            "#![forbid(unsafe_code)]",
            "#![windows_subsystem = \"windows\"]",
            "use std::process::ExitCode;",
            "fn main() -> ExitCode {",
            "reach_gui::run()",
            "}",
        ]
    );
}

/// The tests on Windows show what the call does, in a program of their own. That
/// the app makes it, and before anything can load a library, shows only here.
#[test]
fn the_app_first_of_all_says_where_libraries_come_from() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs");
    let source = std::fs::read_to_string(source).unwrap();
    let first = source
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "pub fn run() -> ExitCode {")
        .skip(1)
        .find(|line| !line.is_empty() && !line.starts_with("//"));
    assert_eq!(first, Some("platform::search_system_libraries_only();"));
}
