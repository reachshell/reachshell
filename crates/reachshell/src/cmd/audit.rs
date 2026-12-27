use std::path::Path;
use std::process::ExitCode;

use data_encoding::HEXLOWER;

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
            let cause = std::error::Error::source(&error)
                .map_or_else(String::new, |cause| format!(": {cause}"));
            output::complain(format_args!("{error}{cause}"));
            ExitCode::from(1)
        }
    }
}
