//! What the window must not reach, read from the crate's own files.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};

use reach_proto::ids::{AccessToken, RelayUrl};
use reach_proto::setup::RelaySetup;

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

/// The functions of `platform` that start another program.
const STARTS: [&str; 2] = ["show_folder", "launch"];

/// What a `use` or a path of this text takes from `platform` in a way that a count of
/// `platform::launch` does not see: one of [`STARTS`] in braces, everything, or `platform`
/// itself under another name.
fn taken_unseen(source: &str) -> Vec<String> {
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut taken = Vec::new();
    for (at, name) in source.match_indices("platform") {
        let rest = source[at + name.len()..].trim_start();
        if let Some(new) = rest.strip_prefix("as ") {
            taken.push(format!(
                "platform as {}",
                words(new.lines().next().unwrap())
            ));
            continue;
        }
        let Some(rest) = rest.strip_prefix("::").map(str::trim_start) else {
            continue;
        };
        if rest.starts_with('*') {
            taken.push("platform::*".to_owned());
        }
        let Some(rest) = rest.strip_prefix('{') else {
            continue;
        };
        // A name within braces of its own counts like any other, also one of a module: it
        // is better seen once too often.
        let names = list(rest).split([',', '{', '}']);
        taken.extend(names.map(words).filter(|one| {
            let name = one.split(' ').next().unwrap();
            STARTS.contains(&name) || name == "*" || one.starts_with("self as ")
        }));
    }
    taken
}

/// What is before the brace that closes the one before this text, or all of it if none
/// does.
fn list(rest: &str) -> &str {
    let mut open = 1_usize;
    let end = rest.find(|c| {
        match c {
            '{' => open += 1,
            '}' => open -= 1,
            _ => {}
        }
        open == 0
    });
    &rest[..end.unwrap_or(rest.len())]
}

#[test]
fn another_name_for_what_starts_a_program_is_seen() {
    for (source, seen) in [
        ("use crate::platform::{launch as x};", "launch as x"),
        (
            "use crate::platform::{\r\n    self,\r\n    launch,\r\n};",
            "launch",
        ),
        (
            "use crate::platform::{Launch, show_folder as y};",
            "show_folder as y",
        ),
        (
            "use crate::platform::{testing::{self, link}, launch as x};",
            "launch as x",
        ),
        (
            "use crate::{platform::{at_exit, {show_folder}}, life};",
            "show_folder",
        ),
        ("use crate::platform::*;", "platform::*"),
        ("use crate::platform::{self as p};", "self as p"),
        ("use crate::{life, platform as p};", "platform as p};"),
    ] {
        assert_eq!(taken_unseen(source), [seen], "{source}");
    }
    // What comes after the end of the list is none of it.
    for plain in [
        "use crate::platform::{self, Launch};\nplatform::launch;\n",
        "use crate::{platform::{self, testing::{link}}, other::{launch}};",
    ] {
        assert_eq!(taken_unseen(plain), [""; 0], "{plain}");
    }
}

/// A tripwire, which reads the source and does not understand it: what starts another
/// program has one name outside `platform`, in the function that opens the app's own
/// window, and the name of that function is called in `run` only. That is what keeps the
/// tests of this crate and the helper programs away from it. It sees the plain ways to
/// another name ([`taken_unseen`]), and none that somebody hides: a macro, a name that
/// `platform` itself gives it, a module of tests in a file called `tests.rs`. The tests
/// inside `platform` do start programs, by `launch`, without a window.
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
    for real in STARTS.map(|name| format!("platform::{name}")) {
        assert_eq!(open.matches(&real).count(), 1, "{real}");
        assert_eq!(count(&real), 1, "{real}");
    }
    for (path, source) in &outside {
        assert_eq!(taken_unseen(source), [""; 0], "{}", path.display());
    }
    let (_, run) = lib.split_once("\npub fn run() -> ExitCode {\n").unwrap();
    let (run, _) = run.split_once("\n}\n").unwrap();
    assert_eq!(run.matches("= open();").count(), 1);
    assert_eq!(count("= open();"), 1);
    for starts in ["process::Command", "Command::new", "ShellExecute"] {
        assert_eq!(count(starts), 0, "{starts}");
    }
}

/// How often this is in the source.
fn count(text: &str) -> usize {
    let sources = sources();
    let counts = sources
        .iter()
        .map(|(_, source)| source.matches(text).count());
    counts.sum()
}

/// The entry points of the helper programs are there, and nothing of the app has them.
#[test]
fn the_app_runs_only_behind_its_window() {
    // Two have the one before them.
    for (entry, named) in [
        ("run_without_a_window", 1),
        ("app_with_rights", 2),
        ("app_of_a_helper", 2),
        ("gives_help", 1),
        ("ends_with_its_window", 1),
    ] {
        assert_eq!(count(entry), named, "{entry}");
    }
}

/// A tripwire for what no test runs, since it opens a window: `open` hands on the file that
/// runs and takes what `put_together` makes of it. What that does is tested with processes
/// (`tests/program.rs`).
#[test]
fn the_app_gives_its_sessions_the_shipped_program_and_no_other() {
    assert_eq!(count("RealHelpers::new("), 1);
    assert_eq!(count("RealHelpers::for_tests"), 0);
    let lib = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs");
    let lib = std::fs::read_to_string(lib).unwrap().replace("\r\n", "\n");
    let (_, open) = lib.split_once("\nfn open() -> Over {\n").unwrap();
    let (open, _) = open.split_once("\n}\n").unwrap();
    for step in [
        "let program = std::env::current_exe().ok();",
        "app_path: program.as_deref(),",
        "elevated: reach_host::is_elevated(),",
        "let (app, setup, helpers) = put_together(&store, &instance, around);",
        "drive(app, hosts, helpers, setup, wake)",
        // No second one in the place of the first.
        "let program =",
        "around =",
    ] {
        assert_eq!(open.matches(step).count(), 1, "{step}");
    }
    assert_eq!(open.matches("helpers").count(), 2);
    assert!(!open.contains("hipped"), "open knows of the program");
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

/// What a manifest gives the program itself, in every table for it: without comments, and
/// without what only tests have.
fn built_in(manifest: &str) -> String {
    let mut is_for_tests = false;
    let lines = manifest.lines().map(str::trim).filter(|line| {
        if line.starts_with('[') {
            is_for_tests = line.contains("dev-dependencies");
        }
        !is_for_tests && !line.starts_with('#')
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// The sessions of a helper, and what their processes and logs say, reach the window only
/// as `reach-app` hands them over.
#[test]
fn the_window_has_no_edge_to_the_helper_core() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let manifest = std::fs::read_to_string(manifest).unwrap();
    let manifest = built_in(&manifest);
    assert!(
        manifest.contains("[dependencies]") && manifest.contains("[target."),
        "the tables were not found"
    );
    assert!(!manifest.contains("reach-client"), "{manifest}");
    let planted = "[dev-dependencies]\na = 1\n[target.'cfg(unix)'.dependencies]\nreach-client = 1";
    assert!(built_in(planted).contains("reach-client"));
}

/// Whether this word is in a text, and not only a longer one that holds it.
fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|one| one == word)
}

/// As with the events of a host: what a session process answers, and what is in a log,
/// goes to the model in `reach-app`.
#[test]
fn the_window_names_no_record_reply_or_request() {
    for (path, source) in sources() {
        for name in ["Record", "Reply", "Request", "reach_client"] {
            assert!(!has_word(&source, name), "{}: {name}", path.display());
        }
    }
}

/// The source without its tests: nothing of a file of tests, and without the blocks
/// `mod tests` of the others.
fn without_tests(path: &Path, source: &str) -> String {
    let name = path.file_name().unwrap().to_str().unwrap();
    let is_test = |part: &std::ffi::OsStr| part == "tests";
    let src = path.iter().skip_while(|part| *part != "src");
    if name == "tests.rs" || name.ends_with("_tests.rs") || src.into_iter().any(is_test) {
        return String::new();
    }
    // A checkout on Windows can have its own line ends.
    let source = source.replace("\r\n", "\n");
    let Some(begin) = source.find("mod tests {\n") else {
        return source;
    };
    let (before, tests) = source.split_at(begin);
    let after = tests.split_once("\n}\n").map_or("", |(_, after)| after);
    format!("{before}{after}")
}

/// Every file below this directory of the workspace that is text, with its place.
fn files_below(directory: &str) -> Vec<(PathBuf, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut directories = vec![root.join(directory)];
    let mut files = Vec::new();
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                files.push((path, text));
            }
        }
    }
    assert!(files.len() > 1, "{directory} was not found");
    files
}

/// The code of a source, without the lines that are comments.
fn code(source: &str) -> String {
    let lines = source.lines().filter(|l| !l.trim_start().starts_with("//"));
    lines.collect::<Vec<_>>().join("\n")
}

/// Whether a module `process` is taken or used here, also under another name. The word in
/// a sentence is not that.
fn takes_process(source: &str) -> bool {
    source.match_indices("process").any(|(at, name)| {
        let rest = source[at + name.len()..].trim_start();
        ["::", "as ", ",", ";", "}"]
            .iter()
            .any(|next| rest.starts_with(next))
    })
}

/// A tripwire: the session process of a helper is started by the one function for it, with
/// the path that the app gives it, and nothing else names what starts a program. It sees
/// the plain ways, under whatever name `std::process` is taken, and none that somebody
/// hides, such as a macro, a call of the system itself or a function of another crate.
#[test]
fn one_place_in_the_app_without_its_window_starts_a_program() {
    let real = Path::new("helping").join("real.rs");
    let mut starts = 0;
    for (path, source) in files_below("crates/reach-app/src") {
        let source = code(&without_tests(&path, &source));
        // Who the user is, the one thing of a module of that name that the app asks.
        let source = source.replace("rustix::process::geteuid()", "");
        let place = path.display();
        assert!(!takes_process(&source), "{place}: process");
        assert!(
            !source.contains("spawn_detached"),
            "{place}: spawn_detached"
        );
        // That of `view.rs` is a row of the live view.
        if !source.contains("\nstruct Command {") {
            assert!(!has_word(&source, "Command"), "{place}: Command");
        }
        if path.ends_with(&real) {
            assert!(source.contains(" start_session(&request,"), "{place}");
            starts += source.matches("start_session").count();
        } else {
            assert!(!source.contains("start_session"), "{place}: start_session");
        }
    }
    // Where it is taken from, and the one call. Another name for it, or the function with
    // more to it, is one more or one less.
    assert_eq!(starts, 2, "named in {}", real.display());
}

/// Whether a setup text with an access token is in this text, be it in pieces, as on
/// several lines.
fn holds_a_token(text: &str) -> bool {
    let is_of_one = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    text.match_indices("rss1.").any(|(at, begin)| {
        let rest = &text[at + begin.len()..];
        let mut whole = begin.to_owned();
        let pieces = rest.split(|c: char| !is_of_one(c));
        // More than one of the longest has on lines of 70 characters.
        pieces
            .filter(|piece| !piece.is_empty())
            .take(16)
            .any(|piece| {
                whole.push_str(piece);
                RelaySetup::decode(&whole).is_ok_and(|setup| setup.access_token.is_some())
            })
    })
}

/// A token in a program or beside it would be everybody's who has the download.
#[test]
fn no_text_in_the_source_is_a_setup_text_with_a_token() {
    let token = AccessToken::parse("made-up-by-this-test").unwrap();
    let mut setup = RelaySetup {
        relay: RelayUrl::parse("wss://relay.example").unwrap(),
        access_token: Some(token),
    };
    let text = setup.encode();
    assert!(holds_a_token(&format!("see \"{}\", or", *text)));
    let (one, two) = text.split_at(text.len() / 2);
    assert!(holds_a_token(&format!("rss1. \"{one}\\\n    {two}\"")));
    setup.access_token = None;
    assert!(!holds_a_token(&setup.encode()));

    for (path, source) in files_below("crates") {
        let is_source =
            path.extension().is_some_and(|it| it == "rs") && path.iter().any(|part| part == "src");
        let source = without_tests(&path, &source);
        // Not the text, which would be in the log.
        assert!(!is_source || !holds_a_token(&source), "{}", path.display());
    }
    for (path, text) in files_below("packaging") {
        assert!(!holds_a_token(&text), "{}", path.display());
    }
}
