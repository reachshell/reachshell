//! What the program itself puts into a sentence.

use std::time::Duration;

use reach_proto::exec::Shell;
use reach_text::readable_size;

use crate::{Language, SessionName, Text};

/// What the program itself puts into a sentence. A closed set, and nothing from
/// outside fits in it but the checked name of a session: a path, a label, a hash, a verification code or a relay's
/// host and port is shown beside a sentence, never in it.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// How many there are: `3`.
    Count(u64),
    /// The number of a command or a transfer: `4`.
    Number(u64),
    /// The exit code of a command.
    Code(i64),
    /// Minutes and seconds, with the hours before them if there are any: `9:42`,
    /// `1:04:12`.
    Clock(Duration),
    /// Seconds to the tenth, the rest cut off: `0.4 s`, in German `0,4 s`.
    Seconds(Duration),
    /// Bytes, as [`readable_size`] puts them: `2.1 MiB`, in German `2,1 MiB`.
    Size(u64),
    /// The shell of a command: `powershell`.
    Shell(Shell),
    /// The name of a session, whose characters are checked: `joerg-m-3fa9`.
    Session(SessionName),
}

impl Value {
    fn in_language(&self, language: Language) -> String {
        match self {
            Self::Count(n) | Self::Number(n) => n.to_string(),
            Self::Code(code) => code.to_string(),
            Self::Clock(time) => clock(time.as_secs()),
            Self::Seconds(time) => {
                let tenths = time.subsec_millis() / 100;
                decimal(format!("{}.{tenths} s", time.as_secs()), language)
            }
            Self::Size(bytes) => decimal(readable_size(*bytes), language),
            Self::Shell(shell) => shell.to_string(),
            Self::Session(name) => name.as_str().to_owned(),
        }
    }
}

fn clock(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// A number written with a point, with the decimal sign of the language.
fn decimal(number: String, language: Language) -> String {
    match language {
        Language::En => number,
        Language::De => number.replace('.', ","),
    }
}

/// A sentence and what goes into it, each value under the name it has there.
pub type Filled = (Text, Vec<(&'static str, Value)>);

/// The sentence in a language, with every `{name}` replaced by the value of that
/// name. A name without a value stays as it is, for a test or a person to see. A
/// value whose name the sentence does not have is left out without a word: a test
/// of whoever makes a [`Filled`] has to look for each of its values in the result.
#[must_use]
pub fn fill(filled: &Filled, language: Language) -> String {
    let (text, values) = filled;
    fill_with(text.in_language(language), |name| {
        let (_, value) = values.iter().find(|(known, _)| *known == name)?;
        Some(value.in_language(language))
    })
}

/// The same with the words for each name from `words`. What was put in is not looked
/// at again, so a `{name}` in it stays one.
pub(crate) fn fill_with(sentence: &str, words: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = sentence;
    while let Some((before, name, after)) = next_name(rest) {
        out.push_str(before);
        match words(name) {
            Some(words) => out.push_str(&words),
            None => out.extend(["{", name, "}"]),
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// The first `{name}` of a sentence, with what stands before and after it.
fn next_name(sentence: &str) -> Option<(&str, &str, &str)> {
    let (before, rest) = sentence.split_once('{')?;
    let (name, after) = rest.split_once('}')?;
    Some((before, name, after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_have_the_form_of_their_language() {
        let seconds = Duration::from_secs;
        for (value, english, german) in [
            (Value::Count(3), "3", "3"),
            (Value::Number(4), "4", "4"),
            (Value::Code(-1), "-1", "-1"),
            (Value::Clock(seconds(582)), "9:42", "9:42"),
            (Value::Clock(seconds(5)), "0:05", "0:05"),
            (Value::Clock(seconds(3599)), "59:59", "59:59"),
            (Value::Clock(seconds(3852)), "1:04:12", "1:04:12"),
            (Value::Seconds(Duration::from_millis(400)), "0.4 s", "0,4 s"),
            (
                Value::Seconds(Duration::from_millis(12_990)),
                "12.9 s",
                "12,9 s",
            ),
            (Value::Size(2_202_010), "2.1 MiB", "2,1 MiB"),
            (Value::Size(17), "17 B", "17 B"),
            (Value::Shell(Shell::Powershell), "powershell", "powershell"),
            (
                Value::Session(SessionName::parse("joerg-m-3fa9").unwrap()),
                "joerg-m-3fa9",
                "joerg-m-3fa9",
            ),
        ] {
            assert_eq!(value.in_language(Language::En), english, "{value:?}");
            assert_eq!(value.in_language(Language::De), german, "{value:?}");
        }
    }

    #[test]
    fn values_go_in_by_name_and_not_by_order() {
        let filled = (
            Text::CommandEnded,
            vec![
                ("time", Value::Seconds(Duration::from_millis(400))),
                ("code", Value::Code(1)),
            ],
        );
        assert_eq!(fill(&filled, Language::En), "ended with code 1 · 0.4 s");
        assert_eq!(fill(&filled, Language::De), "beendet mit Code 1 · 0,4 s");
    }

    #[test]
    fn the_bar_of_the_work_view_names_the_session() {
        let name = SessionName::parse("host-3fa9").unwrap();
        let filled = (Text::ConnectedSession, vec![("name", Value::Session(name))]);
        let english = "Connected · session host-3fa9";
        assert_eq!(fill(&filled, Language::En), english);
        assert_eq!(fill(&filled, Language::De), "Verbunden · Sitzung host-3fa9");
    }

    #[test]
    fn every_sentence_can_be_filled_in() {
        for &text in Text::ALL {
            for language in [Language::En, Language::De] {
                let mut values = Vec::new();
                let mut rest = text.in_language(language);
                while let Some((_, name, after)) = next_name(rest) {
                    values.push((name, Value::Count(7)));
                    rest = after;
                }
                let filled = fill(&(text, values), language);
                assert!(!filled.contains(['{', '}']), "{text:?}: {filled}");
            }
        }
    }

    #[test]
    fn a_name_without_a_value_stays_visible() {
        let filled = (Text::CommandEnded, vec![("code", Value::Code(0))]);
        assert_eq!(fill(&filled, Language::En), "ended with code 0 · {time}");
    }
}
