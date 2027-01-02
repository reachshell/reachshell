use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::OwnedHandle;
use std::path::Path;

use super::{command_line, handle_list};
use crate::start::Withheld;

/// A process started by [`spawn_detached`].
#[derive(Debug)]
pub struct Detached {
    process: OwnedHandle,
    /// Its standard input.
    pub input: Option<tokio::fs::File>,
    /// Its standard output.
    pub output: Option<tokio::fs::File>,
}

impl Detached {
    /// Ends it. One that has ended already is no failure.
    ///
    /// # Errors
    ///
    /// What the system says if it cannot be ended.
    pub fn kill(&mut self) -> io::Result<()> {
        super::handle_list::terminate(&self.process)
    }

    /// Lets it live, or end, without this. The system keeps nothing of it for its
    /// parent but the handle, which is closed.
    pub(crate) fn let_go(self) {
        drop(self);
    }
}

/// Starts a process that stays when its caller goes: no console, a process
/// group of its own and, where the caller's job permits it, outside that job.
/// Without the last, the end of a login over OpenSSH ends it. It is given a
/// pipe to write to and one to read from, no standard error, and no other
/// handle. `withheld` says which variables of the environment it does not get, and
/// `given` what is added after that, so that one that is given arrives whatever is
/// withheld. It starts in `directory`, or in that of its caller.
///
/// # Errors
///
/// What the system says if it cannot be started; also for a NUL character in what
/// it is given.
pub fn spawn_detached(
    program: &Path,
    arguments: &[OsString],
    withheld: Withheld<'_>,
    given: &[(OsString, OsString)],
    directory: Option<&Path>,
) -> io::Result<Detached> {
    let wide = |text: &OsStr| text.encode_wide().collect::<Vec<u16>>();
    let mut words = vec![wide(program.as_os_str())];
    words.extend(arguments.iter().map(|argument| wide(argument)));
    let line = command_line::command_line(&words)?;
    let environment = command_line::environment(
        std::env::vars_os().map(|(name, value)| (wide(&name), wide(&value))),
        withheld,
        given.iter().map(|(name, value)| (wide(name), wide(value))),
    )?;
    let mut program = wide(program.as_os_str());
    program.push(0);
    let directory = directory
        .map(|directory| command_line::path(wide(directory.as_os_str())))
        .transpose()?;

    let (input_read, input_write) = io::pipe()?;
    let (output_read, output_write) = io::pipe()?;
    let [input_read, output_write] = [OwnedHandle::from(input_read), output_write.into()];
    let nothing = OwnedHandle::from(File::options().write(true).open("NUL")?);
    let standard = [&input_read, &output_write, &nothing];
    let process = super::breakaway::breaking_away(|flags| {
        handle_list::create_process(
            &program,
            &line,
            &environment,
            directory.as_deref(),
            standard,
            flags,
        )
    })?;
    let file = |end: OwnedHandle| tokio::fs::File::from_std(File::from(end));
    Ok(Detached {
        process,
        input: Some(file(input_write.into())),
        output: Some(file(output_read.into())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::start::platform::what_it_gets::what_it_gets;

    #[tokio::test]
    async fn a_prefix_takes_every_variable_that_begins_with_it() {
        let from = tempfile::tempdir().unwrap();
        let withheld = Withheld::Prefix("REACHSHELL_");
        let variables = [
            "REACHSHELL_A",
            "REACHSHELL_RELAY_TOKEN",
            "reachshell_b",
            "TEST_REACHSHELL_C",
        ];
        let got = what_it_gets(withheld, &variables, from.path(), None).await;
        for name in ["REACHSHELL_A", "REACHSHELL_RELAY_TOKEN", "REACHSHELL_B"] {
            assert!(!got.variable(name), "{name}");
        }
        assert!(got.variable("TEST_REACHSHELL_C"));
        assert!(got.variable("PATH"));
    }

    #[tokio::test]
    async fn a_name_takes_that_variable_alone() {
        let from = tempfile::tempdir().unwrap();
        let withheld = Withheld::Name("REACHSHELL_RELAY_TOKEN");
        let variables = [
            "Reachshell_Relay_Token",
            "REACHSHELL_RELAY_TOKEN_2",
            "REACHSHELL_A",
        ];
        let got = what_it_gets(withheld, &variables, from.path(), None).await;
        assert!(!got.variable("REACHSHELL_RELAY_TOKEN"));
        for name in ["REACHSHELL_RELAY_TOKEN_2", "REACHSHELL_A", "PATH"] {
            assert!(got.variable(name), "{name}");
        }
    }

    #[tokio::test]
    async fn the_child_starts_in_the_directory_it_is_given() {
        let (from, given) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let withheld = Withheld::Prefix("REACHSHELL_");
        for (directory, expected) in [(Some(given.path()), &given), (None, &from)] {
            let got = what_it_gets(withheld, &[], from.path(), directory).await;
            assert_eq!(
                got.directory.canonicalize().unwrap(),
                expected.path().canonicalize().unwrap()
            );
        }
    }
}
