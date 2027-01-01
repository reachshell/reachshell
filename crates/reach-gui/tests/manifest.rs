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

/// What opens a window of another program has one name outside `platform`, in the
/// function that opens the app's own window, which only `run` calls. So no test of this
/// crate comes to it, and no helper program.
#[test]
fn other_programs_are_reached_only_from_the_app_itself() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let outside: Vec<_> = sources()
        .into_iter()
        .filter(|(path, _)| !path.starts_with(src.join("platform")))
        // A module of tests in a file of its own.
        .filter(|(path, _)| !path.ends_with("tests.rs"))
        .collect();
    let count = |text: &str| -> usize {
        let counts = outside
            .iter()
            .map(|(_, source)| source.matches(text).count());
        counts.sum()
    };
    // A checkout on Windows can have its own line ends.
    let lib = std::fs::read_to_string(src.join("lib.rs")).unwrap();
    let lib = lib.replace("\r\n", "\n");
    let (_, open) = lib.split_once("\nfn open() -> Over {\n").unwrap();
    let (open, _) = open.split_once("\n}\n").unwrap();
    for real in ["platform::show_folder", "platform::launch"] {
        assert_eq!(open.matches(real).count(), 1, "{real}");
        assert_eq!(count(real), 1, "{real}");
    }
    let (_, run) = lib.split_once("\npub fn run() -> ExitCode {\n").unwrap();
    let (run, _) = run.split_once("\n}\n").unwrap();
    assert_eq!(run.matches("= open();").count(), 1);
    assert_eq!(count("= open();"), 1);
    for starts in ["process::Command", "Command::new", "ShellExecute"] {
        assert_eq!(count(starts), 0, "{starts}");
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
