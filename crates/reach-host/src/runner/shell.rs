//! What is the same about shells on every system: the file a command is written
//! to, the arguments before its path, and the search on the `PATH`.

use std::ffi::OsStr;
use std::path::PathBuf;

use reach_proto::exec::Shell;

/// Windows PowerShell 5.1 reads a script without this in the ANSI code page.
const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";

/// The ending a shell expects of its script.
pub(super) fn extension(shell: Shell) -> &'static str {
    match shell {
        Shell::Sh | Shell::Bash => ".sh",
        Shell::Pwsh | Shell::Powershell => ".ps1",
        Shell::Cmd => ".cmd",
    }
}

/// The bytes of the script: the text as UTF-8, line endings as given.
///
/// Only `powershell` gets a byte-order mark; `pwsh` reads UTF-8 without one.
/// `cmd` reads its script in the console code page and no mark changes that, so
/// non-ASCII text in a `cmd` command may not mean what it says.
pub(super) fn file_content(shell: Shell, text: &str) -> Vec<u8> {
    let mark = if shell == Shell::Powershell {
        UTF8_BOM
    } else {
        b""
    };
    [mark, text.as_bytes()].concat()
}

/// The arguments between the shell and the path of the script.
pub(super) fn arguments(shell: Shell) -> &'static [&'static str] {
    match shell {
        Shell::Sh | Shell::Bash => &[],
        Shell::Pwsh | Shell::Powershell => &[
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ],
        // `/V:OFF`: the registry cannot turn on a second reading of `!`.
        Shell::Cmd => &["/D", "/Q", "/V:OFF", "/C"],
    }
}

/// What the names of the variables begin with by which the .NET runtimes, and so
/// both PowerShells, are told what to load: profilers, start-up hooks and more
/// switches than a list would keep up with.
const OF_DOTNET: [&str; 4] = ["COR_", "CORECLR_", "COMPlus_", "DOTNET_"];

/// The variables that name a file `bash` and `sh` run first.
const OF_BASH: [&str; 2] = ["BASH_ENV", "ENV"];

/// Whether an elevated Windows host keeps this variable from the shells it starts:
/// by it a program that is not elevated would have its own code run in the shell.
///
/// Compared without regard to the case of the letters `a` to `z`, which are all
/// that these names have; any name is taken, also one that is no text.
pub(super) fn loads_code(name: &OsStr) -> bool {
    let name = name.as_encoded_bytes();
    let begins_with = |start: &str| {
        name.get(..start.len())
            .is_some_and(|begin| begin.eq_ignore_ascii_case(start.as_bytes()))
    };
    OF_DOTNET.into_iter().any(begins_with)
        || OF_BASH
            .iter()
            .any(|whole| name.eq_ignore_ascii_case(whole.as_bytes()))
}

/// Where a program called `name` can be: in each absolute directory of `path`, in
/// that order. Relative and empty entries, which mean the current directory, are
/// skipped.
pub(super) fn candidates_on_path(
    name: &str,
    path: Option<&OsStr>,
) -> impl Iterator<Item = PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    path.into_iter()
        .flat_map(std::env::split_paths)
        .filter(|dir| dir.is_absolute())
        .map(move |dir| dir.join(&file))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn only_windows_powershell_gets_a_byte_order_mark() {
        assert_eq!(
            file_content(Shell::Powershell, "é"),
            b"\xef\xbb\xbf\xc3\xa9"
        );
        for shell in [Shell::Sh, Shell::Bash, Shell::Pwsh, Shell::Cmd] {
            assert_eq!(file_content(shell, "é\r\n"), b"\xc3\xa9\r\n", "{shell}");
        }
    }

    #[test]
    fn the_variables_that_load_code_are_these() {
        for name in [
            "COR_PROFILER",
            "cor_profiler_path",
            "CORECLR_PROFILER_PATH_64",
            "COMPlus_ReadyToRun",
            "COMPLUS_Version",
            "DOTNET_STARTUP_HOOKS",
            "DOTNET_ROOT",
            "dotnet_root(x86)",
            "DOTNET_",
            "DOTNET_é",
            "COR_ ",
            "BASH_ENV",
            "Bash_Env",
            "ENV",
            "env",
        ] {
            assert!(loads_code(OsStr::new(name)), "{name:?}");
        }
        for name in [
            "PATH",
            "ENVIRONMENT",
            "CORPUS",
            "PSModulePath",
            "USERPROFILE",
            "COR",
            "DOTNET",
            "XBASH_ENV",
            "BASH_ENV ",
            "",
            "=",
            "=C:",
            "=COR_PROFILER",
            "é",
            "CORé",
            "COMPLU\u{17f}_ReadyToRun",
            "NoDefaultCurrentDirectoryInExePath",
        ] {
            assert!(!loads_code(OsStr::new(name)), "{name:?}");
        }
    }

    #[test]
    fn the_search_skips_the_current_directory() {
        let absolute = std::env::temp_dir();
        let path = std::env::join_paths([Path::new(""), Path::new("."), &absolute]).unwrap();
        let found: Vec<_> = candidates_on_path("sh", Some(&path)).collect();
        let name = format!("sh{}", std::env::consts::EXE_SUFFIX);
        assert_eq!(found, [absolute.join(name)]);

        let relative = std::env::join_paths([Path::new("."), Path::new("bin")]).unwrap();
        assert_eq!(candidates_on_path("sh", Some(&relative)).count(), 0);
        assert_eq!(candidates_on_path("sh", None).count(), 0);
    }

    /// What the command text says is all that runs: no profile and no start-up
    /// command of the registry before it, and no question that waits for ever.
    #[test]
    fn shells_run_the_script_and_nothing_of_the_users_before_it() {
        for shell in [Shell::Sh, Shell::Bash] {
            assert!(arguments(shell).is_empty(), "{shell}");
        }
        for shell in [Shell::Pwsh, Shell::Powershell] {
            let given = arguments(shell);
            assert!(given.contains(&"-NoProfile"), "{shell}");
            assert!(given.contains(&"-NonInteractive"), "{shell}");
            // The path of the script comes next.
            assert_eq!(given.last(), Some(&"-File"), "{shell}");
        }
        let given = arguments(Shell::Cmd);
        assert!(given.contains(&"/D") && given.contains(&"/V:OFF"));
        assert_eq!(given.last(), Some(&"/C"));
    }
}
