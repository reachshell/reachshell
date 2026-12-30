use std::path::Path;
use std::process::ExitCode;

use data_encoding::HEXLOWER;
use reach_audit::{Difference, Note, Record, Side, Verified};
use reach_term::in_line;

use crate::output;

/// Exit 0 for a chain that holds, closed or not; 1 otherwise.
pub(crate) fn verify(file: &Path) -> ExitCode {
    match reach_audit::verify(file) {
        Ok(log) => {
            output::say(format_args!("records: {}", log.records.len()));
            output::say(format_args!(
                "final hash: {}",
                HEXLOWER.encode(&log.last_hash)
            ));
            if log.closed {
                output::say("closed: yes");
            } else {
                output::say("closed: NO");
                output::complain(
                    "WARNING: the log is not closed; the session is still running, did not end \
                     cleanly, or the log may have been cut off",
                );
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            output::complain(with_cause(&error));
            ExitCode::from(1)
        }
    }
}

/// What `audit compare` exits with if there is nothing to compare.
const NOT_COMPARED: u8 = 2;

/// Exit 0 if the logs agree, 1 with a line for each difference, and 2 if they
/// cannot be compared.
///
/// A log may come from the other side. Only its numbers are shown, never a text
/// from it.
pub(crate) fn compare(mine: &Path, theirs: &Path) -> ExitCode {
    let (Some(mine), Some(theirs)) = (usable(mine), usable(theirs)) else {
        return ExitCode::from(NOT_COMPARED);
    };
    let found = match reach_audit::compare(&mine, &theirs) {
        Ok(found) => found,
        Err(error) => {
            output::complain(error);
            return ExitCode::from(NOT_COMPARED);
        }
    };
    let agree = found.differences.is_empty();
    if agree {
        // The helper's log has all there is: what only the host has is a
        // difference.
        let (commands, transfers) = [&mine, &theirs]
            .into_iter()
            .map(counts)
            .max()
            .unwrap_or_default();
        output::say(format_args!(
            "the logs agree ({commands} commands, {transfers} transfers)"
        ));
    }
    for difference in &found.differences {
        output::say(format_args!("difference: {}", difference_line(difference)));
    }
    for note in &found.notes {
        output::say(format_args!("note: {}", note_line(note)));
    }
    if agree {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// The log in `file`, or a line that names the file and says what is wrong.
fn usable(file: &Path) -> Option<Verified> {
    let wrong = match reach_audit::verify(file) {
        Ok(log) => match reach_audit::check_opening(&log) {
            Ok(()) => return Some(log),
            Err(error) => error.to_string(),
        },
        Err(error) => with_cause(&error),
    };
    let file = in_line(&file.to_string_lossy());
    output::complain(format_args!("{file}: {wrong}"));
    None
}

fn with_cause(error: &dyn std::error::Error) -> String {
    error
        .source()
        .map_or_else(|| error.to_string(), |cause| format!("{error}: {cause}"))
}

/// How many commands and transfers a log has.
fn counts(log: &Verified) -> (usize, usize) {
    let count = |is: fn(&Record) -> bool| log.records.iter().filter(|(_, r)| is(r)).count();
    (
        count(|record| matches!(record, Record::CommandStarted { .. })),
        count(|record| matches!(record, Record::TransferStarted { .. })),
    )
}

fn whose(side: &Side) -> &'static str {
    match side {
        Side::Host => "the host's log",
        Side::Helper => "the helper's log",
    }
}

fn difference_line(difference: &Difference) -> String {
    match difference {
        Difference::Keys => "the logs name different keys".to_owned(),
        Difference::VerificationCode => "the logs have different verification codes".to_owned(),
        Difference::Relay => "the logs name different relays".to_owned(),
        Difference::OnlyOn { side, seq } => {
            format!(
                "{} has a record of number {seq} that the other has not",
                whose(side)
            )
        }
        Difference::AfterClosed { side } => {
            format!("{} goes on after the end of the session", whose(side))
        }
        Difference::Text { seq } => format!("command {seq} has another text in the other log"),
        Difference::Shell { seq } => {
            format!("command {seq} ran in another shell than the helper named")
        }
        Difference::Exit { seq } => format!("command {seq} did not end the same in both logs"),
        Difference::Output { seq, stderr } => {
            let stream = if *stderr { "error" } else { "output" };
            format!("command {seq} has another standard {stream} in the other log")
        }
        Difference::Path { seq } => format!("transfer {seq} has another path in the other log"),
        Difference::Direction { seq } => {
            format!("transfer {seq} goes to the host in one log and from it in the other")
        }
        Difference::Force { seq } => {
            format!("transfer {seq} was allowed to replace a file in only one of the logs")
        }
        Difference::Content { seq } => {
            format!("transfer {seq} has another size or hash in the other log")
        }
        Difference::Kind { seq } => {
            format!("number {seq} is not the same thing, or did not end the same, in both logs")
        }
    }
}

fn note_line(note: &Note) -> String {
    match note {
        Note::NotClosed { side } => format!(
            "{} is not closed; the session is still running, did not end cleanly, or the log may \
             have been cut off",
            whose(side)
        ),
        Note::RefusedBeforeText { seq } => format!(
            "number {seq} is only in the helper's log; it did not reach the host, was refused, or \
             the host's log leaves it out"
        ),
        Note::CutShort { seq } => format!(
            "number {seq} failed or was cut short, or a log does not have its end; what the logs \
             have of its output or content may differ in length"
        ),
        Note::NotKept { seq } => {
            format!(
                "transfer {seq}: by its log the host sent the whole file; the helper did not keep it"
            )
        }
        Note::EndUnseen { seq } => {
            format!(
                "transfer {seq}: by its log the host has the whole file; the helper did not learn that"
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use reach_audit::AuditWriter;

    use super::*;

    #[test]
    fn commands_and_transfers_are_counted_apart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        let mut writer = AuditWriter::create(&path).unwrap();
        for seq in 1..=2 {
            let command = Record::CommandStarted {
                seq,
                shell: "sh".into(),
                text: "id".into(),
                text_sha256: "t".into(),
            };
            writer.append(1, &command).unwrap();
        }
        writer.append(1, &Record::InfoSent { seq: 3 }).unwrap();
        assert_eq!(counts(&reach_audit::verify(&path).unwrap()), (2, 0));
    }
}
