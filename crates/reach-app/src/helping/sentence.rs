//! What the helper gives their agent, so that it can use the session.

use std::path::Path;

use reach_text::shown_line;

use super::SessionName;
use crate::value::fill_with;
use crate::{Language, Text, platform};

/// No sentence can be made: a path has a character that does not fit in one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoSentence;

/// What a shell of any system acts on in a quoted text.
const ACTED_ON: [char; 4] = ['"', '\'', '`', '$'];

/// What the helper gives their agent: which session there is, with which program to
/// use it, and that what comes back is data. `program` is the whole path of the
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
/// UTF-8, has nothing that a shell acts on in a quoted text, and nothing that a
/// screen would show otherwise, such as a line end.
pub(crate) fn fits_a_sentence(path: &Path) -> bool {
    fitting(path).is_ok()
}

fn fitting(path: &Path) -> Result<&str, NoSentence> {
    let acted_on =
        |c: char| ACTED_ON.contains(&c) || platform::ALSO_ACTED_ON_BY_A_SHELL.contains(&c);
    path.to_str()
        .filter(|path| !path.contains(acted_on) && shown_line(path).as_str() == *path)
        .ok_or(NoSentence)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRAM: &str = "/Applications/reachshell.app/Contents/MacOS/reachshell";
    const DIRECTORY: &str = "/run/user/1000/reachshell";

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

    #[test]
    fn a_path_with_a_character_a_shell_acts_on_gives_no_sentence() {
        for c in [
            '"', '\'', '`', '$', '\n', '\r', '\0', '\t', '\u{1b}', '\u{2028}', '\u{202e}',
            '\u{200b}',
        ] {
            gives_no_sentence(Path::new(&format!("/opt/a{c}b/reachshell")));
        }
        #[cfg(unix)]
        for c in ['\\', '!'] {
            gives_no_sentence(Path::new(&format!("/opt/a{c}b/reachshell")));
        }
        // PowerShell ends a quoted text at each of these too, and `cmd` puts a
        // variable in for a name between two of the first.
        #[cfg(windows)]
        for c in "%‘’‚‛“”„".chars() {
            gives_no_sentence(Path::new(&format!(r"C:\a{c}b\reachshell.exe")));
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
        for path in [
            PROGRAM,
            "/home/jörg/my tools (new) & more; 2/reachshell",
            "/opt/王小明/reachshell",
        ] {
            assert!(fits_a_sentence(Path::new(path)), "{path}");
        }
    }

    /// A folder can be called like a place in the sentence.
    #[test]
    fn what_was_put_in_is_not_filled_in_again() {
        let odd = Path::new("/opt/{name}{directory}{program}/reachshell");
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
