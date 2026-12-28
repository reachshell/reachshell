//! How a Windows session process is started: outside the job of its caller
//! where that job permits it. Only the decision; it is compiled for the tests of
//! every system.

use std::io;

/// Process creation flags of the Windows API.
const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// What `CreateProcessW` says when the job of the caller does not let a process
/// leave it.
const ACCESS_DENIED: i32 = 5;

/// Starts a process through `spawn`, which takes the creation flags: without a
/// console, in a process group of its own and outside the caller's job. A job
/// that does not permit that makes the creation fail; the process is then
/// started inside it, so that nothing is worse than without the attempt.
pub(super) fn breaking_away<T>(mut spawn: impl FnMut(u32) -> io::Result<T>) -> io::Result<T> {
    const DETACHED: u32 = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    match spawn(DETACHED | CREATE_BREAKAWAY_FROM_JOB) {
        Err(error) if error.raw_os_error() == Some(ACCESS_DENIED) => spawn(DETACHED),
        spawned => spawned,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a caller of `spawn` was asked for, and what it got back.
    fn attempts(mut answers: Vec<io::Result<()>>) -> (Vec<u32>, io::Result<()>) {
        let mut asked = Vec::new();
        let answered = breaking_away(|flags| {
            asked.push(flags);
            answers.remove(0)
        });
        (asked, answered)
    }

    /// No console, a group of its own and out of the caller's job.
    #[test]
    fn the_first_attempt_asks_to_leave_the_job() {
        let (asked, answered) = attempts(vec![Ok(())]);
        assert!(answered.is_ok());
        assert_eq!(asked, [0x0100_0208]);
    }

    /// A job that does not let its processes go: as before, inside it.
    #[test]
    fn a_job_that_forbids_leaving_gets_a_process_inside_it() {
        let denied = io::Error::from_raw_os_error(ACCESS_DENIED);
        let (asked, answered) = attempts(vec![Err(denied), Ok(())]);
        assert!(answered.is_ok());
        assert_eq!(asked, [0x0100_0208, 0x0000_0208]);
    }

    #[test]
    fn any_other_failure_is_not_tried_again_and_a_second_one_is_told() {
        let (asked, answered) = attempts(vec![Err(io::Error::from_raw_os_error(2))]);
        assert_eq!(asked.len(), 1);
        assert_eq!(answered.unwrap_err().raw_os_error(), Some(2));

        let denied = || Err(io::Error::from_raw_os_error(ACCESS_DENIED));
        let (asked, answered) = attempts(vec![denied(), denied()]);
        assert_eq!(asked.len(), 2);
        assert_eq!(answered.unwrap_err().raw_os_error(), Some(ACCESS_DENIED));
    }
}
