//! What the helper gives their agent, so that it can use the session.

use std::path::{Path, is_separator};

use reach_text::shown_line;

use super::SessionName;
use crate::value::fill_with;
use crate::{Language, Text};

/// No sentence can be made: a path has a character that does not fit in one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoSentence;

/// What a shell acts on in a quoted text, refused on every system, since each of these
/// shells is there for more than one. An interactive bash or zsh puts an earlier
/// command in for `!`, `cmd` a variable for a name between two `%`, and PowerShell
/// takes the typographic quotes for the plain ones.
const ACTED_ON: [char; 13] = [
    '"', '\'', '`', '$', '!', '%', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}', '\u{201c}',
    '\u{201d}', '\u{201e}',
];

/// What the helper gives their agent: which session there is, with which program to
/// use it, and that what comes back is data. `program` is the path of the
/// command-line program. `runtime_dir`, where the sockets are, is there on macOS and
/// Linux only and adds the sentence for an agent that looks elsewhere.
///
/// # Errors
///
/// One of the paths does not [fit](fits_a_sentence).
pub(crate) fn agent_sentence(
    language: Language,
    name: SessionName,
    program: &Path,
    runtime_dir: Option<&Path>,
) -> Result<String, NoSentence> {
    let program = fitting(program)?;
    let mut sentence = fill_with(Text::ForAgent.in_language(language), |place| match place {
        "name" => Some(name.as_str().to_owned()),
        "program" => Some(program.to_owned()),
        _ => None,
    });
    if let Some(directory) = runtime_dir {
        let directory = fitting(directory)?;
        sentence.push(' ');
        let second = Text::ForAgentRuntimeDir.in_language(language);
        sentence.push_str(&fill_with(second, |place| {
            (place == "directory").then(|| directory.to_owned())
        }));
    }
    Ok(sentence)
}

/// Whether a path can stand in a sentence for an agent, which will put it into a
/// shell. Whoever packed an archive chose the name of the folder in it. So it is
/// UTF-8, whole, has nothing that a shell acts on in a quoted text, and nothing that a
/// screen would show otherwise, such as a line end.
pub(crate) fn fits_a_sentence(path: &Path) -> bool {
    fitting(path).is_ok()
}

fn fitting(path: &Path) -> Result<&str, NoSentence> {
    // A shell looks for a bare name in `PATH`, and for any other that is not whole
    // from wherever it is. An empty path is not whole either.
    if !path.is_absolute() {
        return Err(NoSentence);
    }
    // Where a backslash stands between folders it is no more than itself to the
    // shells of that system, but for two of them in Git Bash, which makes them one.
    // Two begin the path of a share, and one a path on this computer.
    let refused = |c: char| ACTED_ON.contains(&c) || (c == '\\' && !is_separator(c));
    path.to_str()
        .filter(|path| !path.contains(refused) && !path.starts_with(r"\\"))
        .filter(|path| shown_line(path).as_str() == *path)
        .ok_or(NoSentence)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRAM: &str = if cfg!(windows) {
        r"C:\Programs\reachshell\reachshell.exe"
    } else {
        "/Applications/reachshell.app/Contents/MacOS/reachshell"
    };
    const DIRECTORY: &str = if cfg!(windows) {
        r"C:\run\reachshell"
    } else {
        "/run/user/1000/reachshell"
    };

    fn name() -> SessionName {
        SessionName::parse("host-3fa9").unwrap()
    }

    fn sentence(language: Language, runtime_dir: Option<&str>) -> String {
        let (program, runtime_dir) = (Path::new(PROGRAM), runtime_dir.map(Path::new));
        agent_sentence(language, name(), program, runtime_dir).unwrap()
    }

    fn row(text: Text, language: Language) -> String {
        text.in_language(language)
            .replace("{name}", "host-3fa9")
            .replace("{program}", PROGRAM)
            .replace("{directory}", DIRECTORY)
    }

    #[test]
    fn the_sentence_names_the_program_and_the_session() {
        for language in [Language::En, Language::De] {
            let sentence = sentence(language, None);
            assert_eq!(sentence, row(Text::ForAgent, language));
            assert!(sentence.contains(&format!("\"{PROGRAM}\"")), "{sentence}");
            let command = "`exec --session host-3fa9 --stdin`";
            assert!(sentence.contains(command), "{sentence}");
            assert!(!sentence.contains(['{', '}', '\n']), "{sentence}");
        }
    }

    #[test]
    fn the_second_sentence_is_there_with_a_runtime_directory_and_not_without() {
        for language in [Language::En, Language::De] {
            let first = row(Text::ForAgent, language);
            let second = row(Text::ForAgentRuntimeDir, language);
            let both = sentence(language, Some(DIRECTORY));
            assert_eq!(both, format!("{first} {second}"));
            assert!(both.contains(&format!("\"{DIRECTORY}\"")), "{both}");
            assert!(!sentence(language, None).contains("REACHSHELL_RUNTIME_DIR"));
        }
    }

    #[track_caller]
    fn gives_no_sentence(path: &Path) {
        assert!(!fits_a_sentence(path), "{path:?}");
        let good = Path::new(PROGRAM);
        for language in [Language::En, Language::De] {
            let of_program = agent_sentence(language, name(), path, Some(good));
            assert_eq!(of_program, Err(NoSentence), "{path:?}");
            let of_directory = agent_sentence(language, name(), good, Some(path));
            assert_eq!(of_directory, Err(NoSentence), "{path:?}");
        }
    }

    /// A whole path on this system with a folder of this name in it.
    fn in_folder(name: &str) -> String {
        if cfg!(windows) {
            format!(r"C:\{name}\reachshell.exe")
        } else {
            format!("/opt/{name}/reachshell")
        }
    }

    /// The same on every system: the person may paste into any shell there is for it.
    #[test]
    fn a_path_with_a_character_a_shell_acts_on_gives_no_sentence() {
        for c in "\"'`$!%‘’‚‛“”„\n\r\0\t\u{1b}\u{2028}\u{202e}\u{200b}".chars() {
            gives_no_sentence(Path::new(&in_folder(&format!("a{c}b"))));
        }
        #[cfg(unix)]
        gives_no_sentence(Path::new(&in_folder(r"a\b")));
    }

    /// A shell would look for it in `PATH`, or from wherever it is.
    #[test]
    fn a_path_that_is_empty_or_not_whole_gives_no_sentence() {
        for path in [
            "",
            "reachshell",
            "./reachshell",
            "../a/reachshell",
            "a/reachshell",
        ] {
            gives_no_sentence(Path::new(path));
        }
        // Without a drive, without a folder, and from the folder of a drive.
        #[cfg(windows)]
        for path in [
            r"\a\reachshell.exe",
            r"a\reachshell.exe",
            "C:reachshell.exe",
        ] {
            gives_no_sentence(Path::new(path));
        }
    }

    /// Git Bash makes one backslash of the two, and so another path.
    #[cfg(windows)]
    #[test]
    fn a_windows_path_that_begins_with_two_backslashes_gives_no_sentence() {
        for path in [r"\\server\share\reachshell.exe", r"\\?\C:\a\reachshell.exe"] {
            assert!(Path::new(path).is_absolute(), "{path}");
            gives_no_sentence(Path::new(path));
        }
    }

    #[test]
    fn a_path_that_is_not_utf_8_gives_no_sentence() {
        #[cfg(unix)]
        let name = {
            use std::os::unix::ffi::OsStringExt as _;
            std::ffi::OsString::from_vec(b"/opt/a\xffb/reachshell".to_vec())
        };
        #[cfg(windows)]
        let name = {
            use std::os::windows::ffi::OsStringExt as _;
            std::ffi::OsString::from_wide(&[0x43, 0x3a, 0x5c, 0xd800, 0x62])
        };
        gives_no_sentence(Path::new(&name));
    }

    #[test]
    fn an_ordinary_path_fits() {
        for folder in ["reachshell", "jörg/my tools (new) & more; 2", "王小明"] {
            let path = in_folder(folder);
            assert!(fits_a_sentence(Path::new(&path)), "{path}");
        }
    }

    /// A folder can be called like a place in the sentence.
    #[test]
    fn what_was_put_in_is_not_filled_in_again() {
        let odd = in_folder("{name}{directory}{program}");
        let odd = Path::new(&odd);
        let sentence = agent_sentence(Language::En, name(), odd, Some(odd)).unwrap();
        let quoted = format!("\"{}\"", odd.display());
        assert_eq!(sentence.matches(&quoted).count(), 2, "{sentence}");
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_path_with_backslashes_gives_a_sentence() {
        let program = r"C:\Users\Anna B\reachshell\reachshell.exe";
        let made = agent_sentence(Language::En, name(), Path::new(program), None).unwrap();
        assert!(made.contains(&format!("\"{program}\"")), "{made}");
    }
}
