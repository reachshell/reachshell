//! The command line and the environment of a process, in the form in which
//! Windows takes them. Built here because the process is started by hand, to
//! name the handles it gets.

use std::io;

use crate::start::Withheld;

const QUOTE: u16 = b'"' as u16;
const BACKSLASH: u16 = b'\\' as u16;
const SPACE: u16 = b' ' as u16;

fn without_nul(text: &[u16]) -> io::Result<&[u16]> {
    if text.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a NUL character in an argument or a variable",
        ));
    }
    Ok(text)
}

/// The program and its arguments, quoted so that the C runtime, and so the
/// standard library, reads back exactly these. Ends in NUL.
pub(crate) fn command_line(words: &[Vec<u16>]) -> io::Result<Vec<u16>> {
    let mut line = Vec::new();
    for word in words {
        if !line.is_empty() {
            line.push(SPACE);
        }
        line.push(QUOTE);
        // Backslashes count only before a quote, where each is doubled.
        let mut backslashes = 0;
        for &unit in without_nul(word)? {
            if unit == BACKSLASH {
                backslashes += 1;
            } else {
                if unit == QUOTE {
                    line.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
                }
                backslashes = 0;
            }
            line.push(unit);
        }
        line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
        line.push(QUOTE);
    }
    line.push(0);
    Ok(line)
}

/// A path, with the NUL that ends it.
pub(crate) fn path(mut path: Vec<u16>) -> io::Result<Vec<u16>> {
    without_nul(&path)?;
    path.push(0);
    Ok(path)
}

/// The environment block of `variables` without what is `withheld`, in whatever
/// case that is written, and with what is `given`, each in the place of a variable
/// of the same name.
pub(crate) fn environment(
    variables: impl IntoIterator<Item = (Vec<u16>, Vec<u16>)>,
    withheld: Withheld<'_>,
    given: impl IntoIterator<Item = (Vec<u16>, Vec<u16>)>,
) -> io::Result<Vec<u16>> {
    let upper = |name: &[u16]| String::from_utf16_lossy(name).to_uppercase();
    let is_withheld = |name: &[u16]| match withheld {
        Withheld::Name(withheld) => upper(name) == withheld.to_uppercase(),
        Withheld::Prefix(prefix) => upper(name).starts_with(&prefix.to_uppercase()),
    };
    let given: Vec<_> = given.into_iter().collect();
    let is_given = |name: &[u16]| given.iter().any(|(given, _)| upper(given) == upper(name));
    let mut kept: Vec<_> = variables
        .into_iter()
        .filter(|(name, _)| !is_withheld(name) && !is_given(name))
        .collect();
    kept.extend(given.iter().cloned());
    // The order in which the system keeps them.
    kept.sort_by_cached_key(|(name, _)| upper(name));
    let mut block = Vec::new();
    for (name, value) in &kept {
        block.extend_from_slice(without_nul(name)?);
        block.push(u16::from(b'='));
        block.extend_from_slice(without_nul(value)?);
        block.push(0);
    }
    // One NUL ends the block, and an empty block is two.
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    fn line(words: &[&str]) -> String {
        let words: Vec<_> = words.iter().map(|word| wide(word)).collect();
        let mut line = command_line(&words).unwrap();
        assert_eq!(line.pop(), Some(0));
        String::from_utf16(&line).unwrap()
    }

    #[test]
    fn arguments_are_quoted_by_the_rules_of_the_c_runtime() {
        for (word, quoted) in [
            ("plain", r#""plain""#),
            ("", r#""""#),
            ("two words", r#""two words""#),
            (r#"a"b"#, r#""a\"b""#),
            (r"C:\a\b", r#""C:\a\b""#),
            (r"ends\", r#""ends\\""#),
            (r#"a\"b"#, r#""a\\\"b""#),
            (r#"--label=x" --name=y"#, r#""--label=x\" --name=y""#),
        ] {
            assert_eq!(line(&[word]), quoted, "{word}");
        }
        assert_eq!(line(&["a", "b c"]), r#""a" "b c""#);
    }

    /// What the program started by [`arguments_are_read_back_as_they_were`]
    /// prints, one line for each argument after `--`, as code units.
    #[cfg(windows)]
    const PRINTED: &str = "argument:";

    #[cfg(windows)]
    fn units(word: &str) -> String {
        word.encode_utf16()
            .map(|unit| format!("{unit:04x}"))
            .collect()
    }

    /// Not a test of its own: the other end of the one below.
    #[cfg(windows)]
    #[test]
    fn prints_its_arguments() {
        for argument in std::env::args().skip_while(|word| word != "--").skip(1) {
            println!("{PRINTED}{}", units(&argument));
        }
    }

    /// The line is given to a new program as it is, and that program says what
    /// it read.
    #[cfg(windows)]
    #[test]
    fn arguments_are_read_back_as_they_were() {
        use std::os::windows::process::CommandExt as _;

        let words = [
            "plain",
            "",
            "two words",
            "a\"b",
            r"C:\a\b",
            "ends\\",
            r#"a\"b"#,
            r#"--label=x" --name=y"#,
            "two\\\\",
            "tab\tand\nline",
            "%PATH% ^& | > <",
            "Grüße 世界",
        ];
        let wide: Vec<_> = words.iter().map(|word| wide(word)).collect();
        let mut line = command_line(&wide).unwrap();
        assert_eq!(line.pop(), Some(0));
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "start::platform::command_line::tests::prints_its_arguments",
                "--nocapture",
                "--",
            ])
            .raw_arg(String::from_utf16(&line).unwrap())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let read: Vec<_> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| line.split_once(PRINTED))
            .map(|(_, units)| units.to_owned())
            .collect();
        assert_eq!(read, words.map(units));
    }

    #[test]
    fn a_nul_character_is_refused() {
        assert!(command_line(&[wide("a\0b")]).is_err());
        assert!(environment([(wide("A"), wide("\0B=c"))], Withheld::Name("T"), []).is_err());
        assert!(path(wide("a\0b")).is_err());
    }

    #[test]
    fn the_environment_is_passed_on_without_the_withheld_variable() {
        let block = environment(
            [
                (wide("b"), wide("2")),
                (wide("Reachshell_Relay_Token"), wide("secret")),
                (wide("A"), wide("1")),
            ],
            Withheld::Name("REACHSHELL_RELAY_TOKEN"),
            [],
        );
        assert_eq!(block.unwrap(), wide("A=1\0b=2\0\0"));
        assert_eq!(
            environment([], Withheld::Name("T"), []).unwrap(),
            wide("\0\0")
        );
    }

    #[test]
    fn the_environment_is_passed_on_without_what_begins_with_the_prefix() {
        let named = |name: &str| (wide(name), wide("1"));
        let variables = [
            "REACHSHELL_A",
            "reachshell_b",
            "REACHSHELL",
            "A_REACHSHELL_",
        ];
        let block = environment(variables.map(named), Withheld::Prefix("REACHSHELL_"), []);
        assert_eq!(block.unwrap(), wide("A_REACHSHELL_=1\0REACHSHELL=1\0\0"));
    }

    /// Two of one name would leave it to the program which of them it takes.
    #[test]
    fn what_is_given_arrives_once_whatever_is_withheld() {
        let pair = |name: &str, value: &str| (wide(name), wide(value));
        let block = environment(
            [pair("reachshell_a", "1"), pair("b", "1"), pair("c", "1")],
            Withheld::Prefix("REACHSHELL_"),
            [pair("REACHSHELL_A", "2"), pair("B", "2")],
        );
        assert_eq!(block.unwrap(), wide("B=2\0c=1\0REACHSHELL_A=2\0\0"));
    }

    #[test]
    fn a_path_is_ended_by_nul() {
        assert_eq!(path(wide("C:\\a b")).unwrap(), wide("C:\\a b\0"));
    }
}
