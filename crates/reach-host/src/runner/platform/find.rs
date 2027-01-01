//! Where the shells of a Windows host come from. Apart from the calls that ask the
//! system, and compiled for the tests of every system.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use reach_proto::exec::Shell;

use super::super::shell::candidates_on_path;

/// The directories the system names, never the environment: a program of the user
/// can change that.
pub(super) struct Places {
    /// The system directory.
    pub(super) system: PathBuf,
    /// The program folders, resolved. Without one an elevated host has no shell
    /// but those of the system.
    pub(super) programs: Vec<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Found {
    /// What to start.
    Shell(PathBuf),
    /// There is one, but not where an elevated host may take it from.
    OutOfReach,
    Missing,
}

/// The program folders, as the system gave them.
pub(super) fn known_programs(asked: io::Result<Vec<PathBuf>>) -> Vec<PathBuf> {
    asked.unwrap_or_else(|error| {
        tracing::warn!(%error, "no program folders: an elevated host finds no shell on the PATH");
        Vec::new()
    })
}

/// The folders directly below a program folder that programs without administrator
/// rights can fill. Packages (MSIX) are installed for one user and by that user,
/// into the first; the second has what a package lets its user change.
const OF_PACKAGES: [&str; 2] = ["WindowsApps", "ModifiableWindowsApps"];

/// Whether an elevated host may run the shell at `resolved`, a path without a link
/// or junction in it: only under one of the program folders, which programs
/// without administrator rights cannot write, and not in one [`OF_PACKAGES`]. The
/// Windows directory is none of them, because it has folders that every user can
/// write.
///
/// Compared name by name: both sides are as the system spells them, so no short
/// name, no dot at the end and no junction is left in them. Where a folder has to
/// be a program folder the case counts too; where it must not be one of packages
/// neither the case does nor a stream named after it.
fn out_of_reach(resolved: &Path, programs: &[PathBuf]) -> bool {
    let of_packages = |below: &Path| {
        let first = below.components().next();
        first.is_none_or(|first| {
            let first = first.as_os_str().to_string_lossy();
            let name = first.split(':').next().unwrap_or_default();
            OF_PACKAGES
                .iter()
                .any(|folder| name.eq_ignore_ascii_case(folder))
        })
    };
    // Each one it is under, should one lie in another.
    let mut below = programs
        .iter()
        .filter_map(|folder| resolved.strip_prefix(folder).ok())
        .peekable();
    below.peek().is_none() || below.any(of_packages)
}

/// The shell of commands that name none.
pub(super) fn default_shell(path: Option<&OsStr>, places: &Places, elevated: bool) -> Shell {
    match find_shell(Shell::Pwsh, path, places, elevated) {
        Found::Shell(_) => Shell::Pwsh,
        Found::OutOfReach | Found::Missing => Shell::Powershell,
    }
}

/// The path of the shell. `powershell` and `cmd` come from the system directory
/// only, so that no file planted on the `PATH` can stand in for them. The others
/// are searched for on `path`.
///
/// An elevated host passes over those that are [`out_of_reach`], and gets the
/// resolved path it checked, not the one on the `PATH`: a junction in that could
/// be switched before the start.
pub(super) fn find_shell(
    shell: Shell,
    path: Option<&OsStr>,
    places: &Places,
    elevated: bool,
) -> Found {
    search(shell, path, places, elevated, |file| file.canonicalize())
}

/// [`find_shell`] with what resolves the file that was found.
fn search(
    shell: Shell,
    path: Option<&OsStr>,
    places: &Places,
    elevated: bool,
    resolve: impl Fn(&Path) -> io::Result<PathBuf>,
) -> Found {
    let in_system = |file: PathBuf| {
        if file.is_absolute() && file.is_file() {
            Found::Shell(file)
        } else {
            Found::Missing
        }
    };
    let (name, is_bash) = match shell {
        Shell::Cmd => return in_system(places.system.join("cmd.exe")),
        Shell::Powershell => {
            let directory = places.system.join("WindowsPowerShell").join("v1.0");
            return in_system(directory.join("powershell.exe"));
        }
        Shell::Pwsh => ("pwsh", false),
        Shell::Sh => ("sh", true),
        Shell::Bash => ("bash", true),
    };
    let system = places.system.canonicalize().ok();
    let mut seen = false;
    for file in candidates_on_path(name, path).filter(|file| file.is_file()) {
        let resolved = resolve(&file).ok();
        if elevated && resolved.is_none() {
            // Nobody can say where it is, so not that it is safe.
            seen = true;
            continue;
        }
        // A `bash` in the system directory starts the Windows Subsystem for Linux,
        // which cannot read a `C:\` path and runs outside the job.
        if is_bash
            && resolved.as_deref().is_none_or(|resolved| {
                system
                    .as_deref()
                    .is_some_and(|system| resolved.starts_with(system))
            })
        {
            continue;
        }
        if !elevated {
            return Found::Shell(file);
        }
        seen = true;
        // By its own name too: a link may lead to any other program there.
        if let Some(resolved) = resolved
            && !out_of_reach(&resolved, &places.programs)
            && same_name(&resolved, &file)
        {
            return Found::Shell(plain(resolved));
        }
    }
    if seen {
        Found::OutOfReach
    } else {
        Found::Missing
    }
}

fn same_name(one: &Path, other: &Path) -> bool {
    match (one.file_name(), other.file_name()) {
        (Some(one), Some(other)) => one.eq_ignore_ascii_case(other),
        _ => false,
    }
}

/// `C:\…` for `\\?\C:\…` where that means the same: a shell works out from its own
/// path where its parts are.
#[cfg(windows)]
fn plain(resolved: PathBuf) -> PathBuf {
    super::windows::same_in_plain_form(&resolved).unwrap_or(resolved)
}

#[cfg(not(windows))]
fn plain(resolved: PathBuf) -> PathBuf {
    resolved
}

#[cfg(test)]
mod tests {
    use std::env::{consts::EXE_SUFFIX, join_paths};
    use std::ffi::OsString;
    use std::fs;

    use super::*;

    /// A computer of the test's own.
    struct Computer {
        _temp: tempfile::TempDir,
        /// Resolved, and in the form in which a shell is given.
        root: PathBuf,
        places: Places,
    }

    impl Computer {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let resolved = temp.path().canonicalize().unwrap();
            for folder in ["Windows/System32", "Program Files", "user"] {
                fs::create_dir_all(resolved.join(folder)).unwrap();
            }
            let places = Places {
                system: resolved.join("Windows").join("System32"),
                programs: vec![resolved.join("Program Files")],
            };
            Self {
                _temp: temp,
                root: plain(resolved),
                places,
            }
        }

        /// Puts a shell into a folder, and gives its path.
        fn has(&self, folder: &[&str], name: &str) -> PathBuf {
            let folder = self.folder(folder);
            fs::create_dir_all(&folder).unwrap();
            let file = folder.join(format!("{name}{EXE_SUFFIX}"));
            fs::write(&file, "").unwrap();
            file
        }

        fn folder(&self, names: &[&str]) -> PathBuf {
            names
                .iter()
                .fold(self.root.clone(), |path, name| path.join(name))
        }

        fn find(&self, shell: Shell, path: &[&Path], elevated: bool) -> Found {
            let path = join_paths(path).unwrap();
            find_shell(shell, Some(&path), &self.places, elevated)
        }

        fn default(&self, path: &[&Path], elevated: bool) -> Shell {
            default_shell(Some(&join_paths(path).unwrap()), &self.places, elevated)
        }
    }

    #[cfg(unix)]
    fn link(at: &Path, to: &Path) {
        std::os::unix::fs::symlink(to, at).unwrap();
    }

    /// A junction, which needs no privilege.
    #[cfg(windows)]
    fn link(at: &Path, to: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([at, to])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    fn dir(file: &Path) -> &Path {
        file.parent().unwrap()
    }

    #[test]
    fn an_elevated_host_takes_no_shell_from_a_folder_of_the_user() {
        let computer = Computer::new();
        for (shell, name) in [
            (Shell::Pwsh, "pwsh"),
            (Shell::Bash, "bash"),
            (Shell::Sh, "sh"),
        ] {
            let planted = computer.has(&["user", "bin"], name);
            let installed = computer.has(&["Program Files", "Shell"], name);
            let path = [dir(&planted), dir(&installed)];
            assert_eq!(
                computer.find(shell, &path, true),
                Found::Shell(installed.clone())
            );
            assert_eq!(
                computer.find(shell, &path, false),
                Found::Shell(planted.clone())
            );
            assert_eq!(
                computer.find(shell, &[dir(&planted)], true),
                Found::OutOfReach
            );
            assert_eq!(computer.find(shell, &[], true), Found::Missing);
        }
    }

    /// Whatever else a folder is called that is not the one the system names.
    #[test]
    fn a_folder_that_is_only_called_like_a_program_folder_does_not_count() {
        let computer = Computer::new();
        for folder in [
            &["Program Files of the user"][..],
            &["user", "Program Files"],
            &["Program Files (x86)"],
        ] {
            let planted = computer.has(folder, "pwsh");
            let found = computer.find(Shell::Pwsh, &[dir(&planted)], true);
            assert_eq!(found, Found::OutOfReach, "{folder:?}");
        }
        let leads_out = computer.folder(&["Program Files", "..", "user"]);
        computer.has(&["user"], "pwsh");
        assert_eq!(
            computer.find(Shell::Pwsh, &[&leads_out], true),
            Found::OutOfReach
        );
        let installed = computer.has(&["Program Files", "Shell"], "pwsh");
        let none = Places {
            system: computer.places.system.clone(),
            programs: Vec::new(),
        };
        let path = OsString::from(dir(&installed));
        let found = find_shell(Shell::Pwsh, Some(&path), &none, true);
        assert_eq!(found, Found::OutOfReach, "without a program folder");
    }

    /// Any user can have a package installed, and some packages let the user change
    /// what is in them.
    #[test]
    fn the_folders_of_packages_do_not_count() {
        for folder in ["WindowsApps", "windowsapps", "ModifiableWindowsApps"] {
            let computer = Computer::new();
            let package = computer.has(&["Program Files", folder, "Name_1.0_x64__0"], "pwsh");
            let find = |path: &[&Path]| computer.find(Shell::Pwsh, path, true);
            assert_eq!(find(&[dir(&package)]), Found::OutOfReach, "{folder}");
            assert_eq!(computer.default(&[dir(&package)], true), Shell::Powershell);
            // By a way that does not have the name in it.
            let junction = computer.folder(&["Program Files", "Shell"]);
            link(&junction, dir(&package));
            assert_eq!(find(&[&junction]), Found::OutOfReach, "{folder}");
            // The search goes on, and who is not elevated has it as before.
            let installed = computer.has(&["Program Files", "Real"], "pwsh");
            let path = [dir(&package), dir(&installed)];
            assert_eq!(find(&path), Found::Shell(installed.clone()));
            let found = computer.find(Shell::Pwsh, &path, false);
            assert_eq!(found, Found::Shell(package.clone()));
        }
    }

    #[test]
    fn the_folders_of_packages_are_told_by_their_names() {
        let programs = [PathBuf::from("/Programs")];
        let out = |path: &str| out_of_reach(Path::new(path), &programs);
        for path in [
            "/Programs/WindowsApps/a/pwsh",
            "/Programs/WINDOWSAPPS/a/pwsh",
            "/Programs/WindowsApps::$INDEX_ALLOCATION/a/pwsh",
            "/Programs/modifiablewindowsapps/a/pwsh",
            "/Programs",
            "/programs/a/pwsh",
        ] {
            assert!(out(path), "{path}");
        }
        assert!(!out("/Programs/a/pwsh"));
        assert!(!out("/Programs/a/WindowsApps/pwsh"));
    }

    /// Should the system name one program folder below another, the outer one still
    /// says what the inner one is.
    #[test]
    fn every_program_folder_that_a_path_is_under_is_looked_at() {
        let [inner, outer] = ["/Programs/WindowsApps", "/Programs"].map(PathBuf::from);
        let package = Path::new("/Programs/WindowsApps/a/pwsh");
        for programs in [[inner.clone(), outer.clone()], [outer, inner]] {
            assert!(out_of_reach(package, &programs), "{programs:?}");
            assert!(!out_of_reach(Path::new("/Programs/a/pwsh"), &programs));
        }
    }

    /// Directly below a program folder that is, and by the whole name.
    #[test]
    fn a_folder_called_like_that_of_packages_elsewhere_counts() {
        let computer = Computer::new();
        for folder in [
            &["Program Files", "Shell", "WindowsApps"][..],
            &["Program Files", "WindowsApps2"],
        ] {
            let installed = computer.has(folder, "pwsh");
            let found = computer.find(Shell::Pwsh, &[dir(&installed)], true);
            assert_eq!(found, Found::Shell(installed.clone()));
        }
    }

    /// Names that Windows takes for the folder of packages and that are not its name.
    #[cfg(windows)]
    #[test]
    fn another_spelling_of_the_folder_of_packages_does_not_count() {
        let computer = Computer::new();
        let package = computer.has(&["Program Files", "WindowsApps", "Package"], "pwsh");
        let programs = computer.folder(&["Program Files"]);
        let script = computer.folder(&["short.cmd"]);
        fs::write(&script, "@for %%f in (\"%~1\") do @echo %%~snxf\r\n").unwrap();
        let short = std::process::Command::new(&script)
            .arg(programs.join("WindowsApps"))
            .output()
            .unwrap();
        let short = String::from_utf8(short.stdout).unwrap().trim().to_owned();
        assert!(!short.is_empty());
        // The same as the long one where the volume has no short names.
        for (name, is_it) in [
            (short.as_str(), true),
            ("WINDOWSAPPS", true),
            ("WindowsApps.", true),
            ("WindowsApps ", false),
            ("WindowsApps::$INDEX_ALLOCATION", false),
        ] {
            let folder = programs.join(name).join("Package");
            let found = computer.find(Shell::Pwsh, &[&folder], true);
            assert!(!matches!(found, Found::Shell(_)), "{name:?}: {found:?}");
            if is_it {
                assert_eq!(found, Found::OutOfReach, "{name:?}");
            }
        }
        let verbatim = dir(&package).canonicalize().unwrap();
        let found = computer.find(Shell::Pwsh, &[&verbatim], true);
        assert_eq!(found, Found::OutOfReach);
    }

    /// As the alias of a package can be: a file that is there and leads nowhere that
    /// the system would name.
    #[test]
    fn a_shell_that_cannot_be_resolved_is_out_of_reach() {
        let computer = Computer::new();
        for (shell, name) in [
            (Shell::Pwsh, "pwsh"),
            (Shell::Bash, "bash"),
            (Shell::Sh, "sh"),
        ] {
            let alias = computer.has(&["Program Files", "Alias"], name);
            let path = OsString::from(dir(&alias));
            let found = |elevated| {
                let fails = |_: &Path| Err(io::ErrorKind::PermissionDenied.into());
                search(shell, Some(&path), &computer.places, elevated, fails)
            };
            assert_eq!(found(true), Found::OutOfReach, "{shell}");
            let before = if shell == Shell::Pwsh {
                Found::Shell(alias.clone())
            } else {
                Found::Missing
            };
            assert_eq!(found(false), before, "{shell}");
        }
    }

    #[test]
    fn why_there_are_no_program_folders_is_in_the_diagnostic_log() {
        let captured = crate::host::tests::Captured::default();
        let folders = tracing::subscriber::with_default(captured.clone(), || {
            known_programs(Err(io::Error::other("the cause")))
        });
        assert!(folders.is_empty());
        let said = captured.text();
        assert!(said.contains("the cause"), "{said}");
    }

    #[test]
    fn the_windows_directory_is_no_root() {
        let computer = Computer::new();
        let planted = computer.has(&["Windows", "Temp"], "pwsh");
        let found = computer.find(Shell::Pwsh, &[dir(&planted)], true);
        assert_eq!(found, Found::OutOfReach);
    }

    #[test]
    fn a_junction_out_of_the_program_folders_does_not_count() {
        let computer = Computer::new();
        let planted = computer.has(&["user", "bin"], "pwsh");
        let junction = computer.folder(&["Program Files", "Shell"]);
        link(&junction, dir(&planted));
        let found = computer.find(Shell::Pwsh, &[&junction], true);
        assert_eq!(found, Found::OutOfReach);
    }

    #[test]
    fn the_path_that_was_checked_is_the_path_that_runs() {
        let computer = Computer::new();
        let installed = computer.has(&["Program Files", "Shell"], "pwsh");
        let junction = computer.folder(&["user", "junction"]);
        link(&junction, dir(&installed));
        let found = computer.find(Shell::Pwsh, &[&junction], true);
        assert_eq!(found, Found::Shell(installed));
        // As before for a host that is not elevated.
        let on_path = junction.join(format!("pwsh{EXE_SUFFIX}"));
        let found = computer.find(Shell::Pwsh, &[&junction], false);
        assert_eq!(found, Found::Shell(on_path));
    }

    /// Whoever makes the link chooses the program, and it gets the arguments of a
    /// shell.
    #[test]
    fn a_link_to_another_program_does_not_count() {
        let computer = Computer::new();
        let other = computer.has(&["Program Files", "Other"], "other");
        let linked = computer.folder(&["user", &format!("pwsh{EXE_SUFFIX}")]);
        #[cfg(unix)]
        link(&linked, &other);
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_file(&other, &linked) {
            // Without the privilege to make links; CI has it.
            assert!(std::env::var_os("CI").is_none(), "{error}");
            return;
        }
        let found = computer.find(Shell::Pwsh, &[dir(&linked)], true);
        assert_eq!(found, Found::OutOfReach);
    }

    #[test]
    fn an_elevated_host_without_such_a_pwsh_defaults_to_powershell() {
        let computer = Computer::new();
        let planted = computer.has(&["user", "bin"], "pwsh");
        assert_eq!(computer.default(&[dir(&planted)], true), Shell::Powershell);
        assert_eq!(computer.default(&[], true), Shell::Powershell);
        let installed = computer.has(&["Program Files", "Shell"], "pwsh");
        let path = [dir(&planted), dir(&installed)];
        assert_eq!(computer.default(&path, true), Shell::Pwsh);
    }

    #[test]
    fn a_host_that_is_not_elevated_finds_what_it_found_before() {
        let computer = Computer::new();
        let own = computer.has(&["user", "bin"], "pwsh");
        assert_eq!(computer.default(&[dir(&own)], false), Shell::Pwsh);
        assert_eq!(computer.default(&[], false), Shell::Powershell);
        let bash = computer.has(&["user", "bin"], "bash");
        let found = computer.find(Shell::Bash, &[dir(&bash)], false);
        assert_eq!(found, Found::Shell(bash));
        assert_eq!(computer.find(Shell::Sh, &[], false), Found::Missing);
    }

    #[test]
    fn the_shells_of_the_system_are_taken_from_its_directory_only() {
        let computer = Computer::new();
        let system = &computer.places.system;
        let powershell = system.join("WindowsPowerShell").join("v1.0");
        for (shell, file) in [
            (Shell::Cmd, system.join("cmd.exe")),
            (Shell::Powershell, powershell.join("powershell.exe")),
        ] {
            let name = file.file_name().unwrap();
            let bin = computer.folder(&["user", "bin"]);
            fs::create_dir_all(&bin).unwrap();
            fs::write(bin.join(name), "").unwrap();
            for elevated in [false, true] {
                let found = computer.find(shell, &[&bin], elevated);
                assert_eq!(found, Found::Missing, "{shell}");
            }
            fs::create_dir_all(dir(&file)).unwrap();
            fs::write(&file, "").unwrap();
            for elevated in [false, true] {
                let found = computer.find(shell, &[&bin], elevated);
                assert_eq!(found, Found::Shell(file.clone()), "{shell}");
            }
        }
    }

    #[test]
    fn the_bash_of_the_system_directory_is_skipped() {
        let computer = Computer::new();
        for (shell, name) in [(Shell::Bash, "bash"), (Shell::Sh, "sh")] {
            let of_linux = computer.has(&["Windows", "System32"], name);
            let other = computer.has(&["Program Files", "Git"], name);
            for elevated in [false, true] {
                let only = computer.find(shell, &[dir(&of_linux)], elevated);
                assert_eq!(only, Found::Missing);
                let both = [dir(&of_linux), dir(&other)];
                let found = computer.find(shell, &both, elevated);
                assert_eq!(found, Found::Shell(other.clone()));
            }
        }
    }
}
