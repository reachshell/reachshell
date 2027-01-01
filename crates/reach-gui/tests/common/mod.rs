//! What the tests of the program and of its helper programs share.

use std::path::{Path, PathBuf};

pub const PROGRAM: &str = env!("CARGO_BIN_EXE_reachshell-app");

/// A standard error that takes nothing, as long as what is beside it is there.
#[cfg(unix)]
pub async fn nobody_reads() -> (std::process::Stdio, tokio::net::unix::pipe::Receiver) {
    let (errors, reader) = tokio::net::unix::pipe::pipe().unwrap();
    // Before it was waited for once, the runtime says of every pipe that it is full.
    errors.writable().await.unwrap();
    // One by one, so that there is no room for a short line either.
    let mut filled = 0;
    while errors.try_write(b"x").is_ok() {
        filled += 1;
    }
    assert!(filled >= 4096, "not full: {filled}");
    (errors.into_blocking_fd().unwrap().into(), reader)
}

/// Files of which nothing is in a helper program: the executable's own, those of
/// the other systems, and the tests inside the crate.
fn is_elsewhere(path: &Path) -> bool {
    let other = if cfg!(windows) {
        "src/platform/unix"
    } else {
        "src/platform/windows"
    };
    let is_test = |part: &std::ffi::OsStr| part == "tests" || part == "tests.rs";
    path.ends_with("src/main.rs")
        // The file, and the directory beside it.
        || path.with_extension("").ends_with(other)
        || path.ends_with("src/draw/testing.rs")
        || path.iter().skip_while(|part| *part != "src").any(is_test)
}

/// A helper program of these tests, beside the app. Only a `cargo test` of
/// the whole package builds them: with one test file named it is the one of the
/// last such run, which says nothing about a change made since. So one that is
/// older than what it is made of is refused.
pub fn example(name: &str) -> PathBuf {
    let path = Path::new(PROGRAM)
        .with_file_name("examples")
        .join(name)
        .with_extension(std::env::consts::EXE_EXTENSION);
    assert!(path.exists(), "{} is not built", path.display());
    let modified = |path: &Path| path.metadata().unwrap().modified().unwrap();
    let built = modified(&path);
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = package.join("examples").join(name).with_extension("rs");
    assert!(
        modified(&source) <= built,
        "{name} is old: test the package"
    );
    let mut directories = vec![package.join("src")];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if is_elsewhere(&path) {
                continue;
            }
            if path.is_dir() {
                directories.push(path);
                continue;
            }
            assert!(
                modified(&path) <= built,
                "{name} is older than {}: test the whole package",
                path.display()
            );
        }
    }
    path
}
