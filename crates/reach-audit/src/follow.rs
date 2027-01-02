//! Reading an audit log while it is written.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use crate::verify::line;
use crate::{AuditError, Line, MAX_LINE_LEN, Record, platform};

/// How much is taken from the file in one step.
const READ_AT_ONCE: usize = 64 * 1024;

/// How much of the end of a file [`Following::ends_closed`] looks at. The record that
/// closes a log is far shorter.
const END_LOOKED_AT: u64 = 64 * 1024;

/// Why a log cannot be followed any further.
#[derive(Debug, thiserror::Error)]
pub enum FollowError {
    /// A line does not verify, or the file could not be read.
    #[error(transparent)]
    Audit(#[from] AuditError),
    /// The file is shorter than what was read of it. A writer only adds to it.
    #[error("the audit log became shorter")]
    Shrank,
    /// A session is opened once.
    #[error("audit log line {line} opens the session a second time")]
    OpenedTwice {
        /// Line number, counted from 1.
        line: usize,
    },
}

/// Checks a log that arrives piece by piece, each line as [`verify`](crate::verify)
/// does, and gives a record only once its line is checked.
///
/// It proves what `verify` proves of the lines so far, and so nothing about the
/// last one. It differs from `verify` in three things: a last line without its end
/// is waited for, so is the first line of an empty log, and a second
/// [`Record::SessionOpened`] is an error.
#[derive(Default)]
pub struct Follower {
    last_hash: [u8; 32],
    /// The whole lines that were taken.
    lines: usize,
    /// The start of the next line, at most [`MAX_LINE_LEN`] bytes.
    unfinished: Vec<u8>,
    opened: bool,
    closed: bool,
    failed: bool,
}

impl Follower {
    /// Before the first byte of a log.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes the next bytes of the log, cut anywhere, and adds the records whose
    /// lines they complete to `out`, each with its time in Unix milliseconds.
    ///
    /// # Errors
    ///
    /// At the first line that is not taken. The records before it are in `out`.
    /// Every later call fails too and adds nothing.
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<(u64, Record)>) -> Result<(), FollowError> {
        self.going_on()?;
        let taken = self.take(bytes, out);
        if taken.is_err() {
            self.end();
        }
        taken
    }

    /// How many whole lines were taken.
    #[must_use]
    pub fn lines(&self) -> usize {
        self.lines
    }

    /// Whether the last of them is [`Record::SessionClosed`].
    #[must_use]
    pub fn closed(&self) -> bool {
        self.closed
    }

    fn take(&mut self, bytes: &[u8], out: &mut Vec<(u64, Record)>) -> Result<(), FollowError> {
        for piece in bytes.split_inclusive(|byte| *byte == b'\n') {
            let number = self.lines.saturating_add(1);
            let (piece, whole) = match piece.strip_suffix(b"\n") {
                Some(piece) => (piece, true),
                None => (piece, false),
            };
            // Before anything is kept: a line need not have an end.
            if piece.len() > MAX_LINE_LEN.saturating_sub(self.unfinished.len()) {
                return Err(AuditError::Malformed { line: number }.into());
            }
            self.unfinished.extend_from_slice(piece);
            if !whole {
                break;
            }
            // Taken out, so that the memory of a long line is not held on to.
            let bytes = std::mem::take(&mut self.unfinished);
            let (time, record) = line(&bytes, number, &mut self.last_hash)?;
            if matches!(record, Record::SessionOpened { .. }) {
                if self.opened {
                    return Err(FollowError::OpenedTwice { line: number });
                }
                self.opened = true;
            }
            self.closed = matches!(record, Record::SessionClosed { .. });
            self.lines = number;
            out.push((time, record));
        }
        Ok(())
    }

    fn going_on(&self) -> Result<(), FollowError> {
        if self.failed {
            let ended = io::Error::other("an earlier error ended the reading of the audit log");
            return Err(AuditError::Io(ended).into());
        }
        Ok(())
    }

    /// Nothing is taken from here on.
    fn end(&mut self) {
        self.failed = true;
        self.unfinished = Vec::new();
    }
}

/// An audit log on the disk that is read while its writer adds to it.
///
/// It stays with the file it opened, also if another one gets the name. It never
/// writes to it and keeps nobody else from doing so.
pub struct Following {
    file: File,
    /// How much of the file was read.
    read: u64,
    follower: Follower,
}

impl Following {
    /// Opens the log at `path`. That has to be a regular file and no link to one; on
    /// Unix also one of the user this program runs as. Links in the directories
    /// above it are followed.
    ///
    /// # Errors
    ///
    /// Says what is wrong, without the path.
    pub fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: platform::open_log(path)?,
            read: 0,
            follower: Follower::new(),
        })
    }

    /// Reads on, by `at_most` bytes, and adds the records of the lines that are
    /// whole now to `out`. True if the end of the file was reached.
    ///
    /// # Errors
    ///
    /// As [`Follower::push`], and also if the file cannot be read or is shorter than
    /// what was read of it. Every later call fails too and adds nothing, whatever
    /// the error was. A file that was cut and has grown beyond that place again
    /// shows only by its chain.
    pub fn read_more(
        &mut self,
        at_most: usize,
        out: &mut Vec<(u64, Record)>,
    ) -> Result<bool, FollowError> {
        self.follower.going_on()?;
        let read = self.read_on(at_most, out);
        if read.is_err() {
            self.follower.end();
        }
        read
    }

    /// Whether the last whole line, as the file is now, is a
    /// [`Record::SessionClosed`]. It looks at no more than the last
    /// 64 KiB, in the file that is open, and changes nothing about
    /// where [`read_more`](Self::read_more) goes on. A last line without its end is
    /// passed over.
    ///
    /// It is for taking a log out of a choice, and never vouches for one: nothing
    /// is checked of the chain, and false is also the answer where the last whole
    /// line does not begin within those bytes or cannot be read.
    ///
    /// # Errors
    ///
    /// The file cannot be read. If the place to read on from is lost with that,
    /// every later call of [`read_more`](Self::read_more) fails.
    pub fn ends_closed(&mut self) -> io::Result<bool> {
        let told = self.look_at_the_end();
        // `read_more` takes what comes next in the file.
        if let Err(error) = self.file.seek(SeekFrom::Start(self.read)) {
            self.follower.end();
            return Err(error);
        }
        told
    }

    fn look_at_the_end(&mut self) -> io::Result<bool> {
        let length = self.file.metadata()?.len();
        let start = length.saturating_sub(END_LOOKED_AT);
        self.file.seek(SeekFrom::Start(start))?;
        let mut end = Vec::new();
        // The file may grow meanwhile.
        (&self.file).take(END_LOOKED_AT).read_to_end(&mut end)?;
        let mut lines = end.rsplit(|byte| *byte == b'\n');
        // What has no end yet, or nothing.
        lines.next();
        let Some(last) = lines.next() else {
            return Ok(false);
        };
        // The first piece begins a line only where the file begins.
        if lines.next().is_none() && start > 0 {
            return Ok(false);
        }
        let last = serde_json::from_slice::<Line<String, Record>>(last);
        Ok(last.is_ok_and(|line| matches!(line.record, Record::SessionClosed { .. })))
    }

    fn read_on(
        &mut self,
        at_most: usize,
        out: &mut Vec<(u64, Record)>,
    ) -> Result<bool, FollowError> {
        let mut buffer = vec![0; at_most.min(READ_AT_ONCE)];
        let mut left = at_most;
        while left > 0 {
            let room = buffer.len().min(left);
            let (room, _) = buffer.split_at_mut(room);
            let count = match self.file.read(room) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(AuditError::Io(error).into()),
            };
            self.read = self.read.saturating_add(count as u64);
            left = left.saturating_sub(count);
            self.follower.push(room.get(..count).unwrap_or(room), out)?;
        }
        // Behind the end of a file that was cut there is nothing to read, so this
        // finds it after the reading as well as before.
        let length = self.file.metadata().map_err(AuditError::Io)?.len();
        if length < self.read {
            return Err(FollowError::Shrank);
        }
        Ok(length == self.read)
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, OpenOptions};

    use data_encoding::HEXLOWER;
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::Side;

    fn opened() -> Record {
        Record::SessionOpened {
            side: Side::Helper,
            session_id: "00112233445566778899aabbccddeeff".into(),
            host_key: "host".into(),
            device_key: "device".into(),
            helper_label: "Dana".into(),
            verification_code: "123456".into(),
            relay: "wss://relay.example".into(),
            elevated: None,
            version: "0.1.0".into(),
        }
    }

    fn info(seq: u64) -> Record {
        Record::InfoSent { seq }
    }

    fn closed(reason: &str) -> Record {
        Record::SessionClosed {
            reason: reason.into(),
        }
    }

    /// The lines of a log as the writer makes them, each with its end. The times
    /// count from 0.
    fn lines(records: &[Record]) -> Vec<Vec<u8>> {
        let mut last = [0; 32];
        let written = (0..).zip(records).map(|(time, record)| {
            let prev = HEXLOWER.encode(&last);
            let mut line = serde_json::to_vec(&Line { prev, time, record }).unwrap();
            last = Sha256::digest(&line).into();
            line.push(b'\n');
            line
        });
        written.collect()
    }

    fn timed(records: &[Record]) -> Vec<(u64, Record)> {
        (0..).zip(records.iter().cloned()).collect()
    }

    /// Nothing that comes after an error is taken, however good it is.
    fn has_ended(follower: &mut Follower, good: &[u8]) {
        let mut out = Vec::new();
        for bytes in [good, b""] {
            assert!(follower.push(bytes, &mut out).is_err());
        }
        assert!(out.is_empty());
        assert!(follower.unfinished.is_empty());
    }

    #[test]
    fn a_last_line_without_its_end_waits() {
        let records = [opened(), closed("r")];
        let lines = lines(&records);
        let mut follower = Follower::new();
        let mut out = Vec::new();
        follower.push(b"", &mut out).unwrap();
        follower.push(&lines[0], &mut out).unwrap();
        let (start, end) = lines[1].split_at(20);
        follower.push(start, &mut out).unwrap();
        assert_eq!(out, timed(&records[..1]));
        assert_eq!((follower.lines(), follower.closed()), (1, false));
        // All of it but the newline is not the whole line either.
        let (end, newline) = end.split_at(end.len() - 1);
        follower.push(end, &mut out).unwrap();
        assert_eq!(out.len(), 1);
        follower.push(newline, &mut out).unwrap();
        assert_eq!(out, timed(&records));
        assert_eq!((follower.lines(), follower.closed()), (2, true));
    }

    #[test]
    fn closed_is_said_of_the_last_line_only() {
        let log = lines(&[opened(), closed("r"), info(1)]).concat();
        let mut follower = Follower::new();
        follower.push(&log, &mut Vec::new()).unwrap();
        assert_eq!((follower.lines(), follower.closed()), (3, false));
    }

    #[test]
    fn a_broken_chain_ends_reading_for_good() {
        let records = [opened(), info(1), info(2), info(3)];
        let lines = lines(&records);
        let mut follower = Follower::new();
        let mut out = Vec::new();
        let missing = [&lines[0][..], &lines[1], &lines[3]].concat();
        let error = follower.push(&missing, &mut out).unwrap_err();
        assert!(
            matches!(
                error,
                FollowError::Audit(AuditError::BrokenChain { line: 3 })
            ),
            "{error:?}"
        );
        assert_eq!(out, timed(&records[..2]));
        assert_eq!(follower.lines(), 2);
        has_ended(&mut follower, &lines[2]);
    }

    #[test]
    fn a_line_that_is_too_long_is_malformed_before_it_is_kept() {
        let long = vec![b'x'; MAX_LINE_LEN + 2];
        // At once, and in pieces of which the last one goes over the limit.
        for piece in [long.len(), MAX_LINE_LEN / 2] {
            let mut follower = Follower::new();
            let mut out = Vec::new();
            let mut ended = None;
            for bytes in long.chunks(piece) {
                ended = follower.push(bytes, &mut out).err();
                assert!(follower.unfinished.len() <= MAX_LINE_LEN + 1);
            }
            assert!(
                matches!(
                    ended,
                    Some(FollowError::Audit(AuditError::Malformed { line: 1 }))
                ),
                "{ended:?}"
            );
            has_ended(&mut follower, &lines(&[opened()])[0]);
        }
    }

    /// The limit lies where the writer and `verify` have it.
    #[test]
    fn a_line_of_exactly_the_longest_length_is_read() {
        let overhead = lines(&[closed("")])[0].len() - 1;
        for (over, read) in [(0, true), (1, false)] {
            let reason = "x".repeat(MAX_LINE_LEN - overhead + over);
            let line = lines(&[closed(&reason)]).concat();
            assert_eq!(line.len(), MAX_LINE_LEN + 1 + over);
            for piece in [line.len(), MAX_LINE_LEN] {
                let mut follower = Follower::new();
                let mut out = Vec::new();
                let all = line
                    .chunks(piece)
                    .try_for_each(|bytes| follower.push(bytes, &mut out));
                assert_eq!(all.is_ok(), read, "{over}, in pieces of {piece}");
                assert_eq!(out.len(), usize::from(read));
            }
        }
    }

    /// `verify` takes such a log: a session process never writes one.
    #[test]
    fn a_second_opening_is_an_error() {
        let records = [opened(), info(1), opened(), info(2)];
        let lines = lines(&records);
        crate::verify_reader(&lines.concat()[..]).unwrap();
        let mut follower = Follower::new();
        let mut out = Vec::new();
        let error = follower
            .push(&lines[..3].concat(), &mut out)
            .expect_err("a second opening");
        assert!(
            matches!(error, FollowError::OpenedTwice { line: 3 }),
            "{error:?}"
        );
        assert_eq!(out, timed(&records[..2]));
        assert_eq!(follower.lines(), 2);
        has_ended(&mut follower, &lines[3]);
    }

    #[test]
    fn a_file_that_shrank_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let records = [opened(), info(1)];
        let log = lines(&records).concat();
        fs::write(&path, &log).unwrap();
        let mut following = Following::open(&path).unwrap();
        let mut out = Vec::new();
        assert!(following.read_more(log.len() + 1, &mut out).unwrap());
        assert_eq!(out, timed(&records));
        out.clear();

        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(log.len() as u64 - 1).unwrap();
        let error = following.read_more(1, &mut out).unwrap_err();
        assert!(matches!(error, FollowError::Shrank), "{error:?}");
        // Nor once it is as long as before, and longer.
        let longer = lines(&[opened(), info(1), info(2)]).concat();
        fs::write(&path, longer).unwrap();
        assert!(following.read_more(1 << 20, &mut out).is_err());
        assert!(out.is_empty());
    }

    #[test]
    fn it_reads_no_more_than_it_is_told_and_says_when_it_is_at_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let records = [opened(), closed(&"x".repeat(3 * READ_AT_ONCE))];
        let lines = lines(&records);
        fs::write(&path, lines.concat()).unwrap();
        let mut following = Following::open(&path).unwrap();
        let mut out = Vec::new();
        assert!(!following.read_more(0, &mut out).unwrap());
        assert!(!following.read_more(lines[0].len() - 1, &mut out).unwrap());
        assert!(out.is_empty());
        assert!(!following.read_more(1, &mut out).unwrap());
        assert_eq!(out.len(), 1);
        assert!(!following.read_more(lines[1].len() - 1, &mut out).unwrap());
        assert_eq!(out.len(), 1);
        assert!(following.read_more(1, &mut out).unwrap());
        assert_eq!(out, timed(&records));
        // It stays there, and goes on when there is more.
        assert!(following.read_more(1 << 20, &mut out).unwrap());
        assert_eq!(out.len(), 2);
    }

    /// A log of these bytes, opened.
    fn following(log: &[u8]) -> (tempfile::TempDir, std::path::PathBuf, Following) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        fs::write(&path, log).unwrap();
        let following = Following::open(&path).unwrap();
        (dir, path, following)
    }

    fn ends_closed(log: &[u8]) -> bool {
        following(log).2.ends_closed().unwrap()
    }

    #[test]
    fn a_short_log_ends_closed_if_its_last_whole_line_says_so() {
        let open = lines(&[opened(), info(1)]).concat();
        let shut = lines(&[opened(), info(1), closed("r")]).concat();
        assert!(!ends_closed(b""));
        assert!(!ends_closed(b"\n"));
        assert!(!ends_closed(&open));
        assert!(ends_closed(&shut));
        // The file begins with the line.
        assert!(ends_closed(&lines(&[closed("r")]).concat()));
        // Not the last one.
        assert!(!ends_closed(
            &lines(&[opened(), closed("r"), info(1)]).concat()
        ));
        // What only speaks of it is none.
        let spoken = lines(&[opened(), closed("r")]).concat();
        let spoken = String::from_utf8(spoken).unwrap();
        let other = spoken.replace("session_closed", "closed");
        assert_ne!(other, spoken);
        assert!(!ends_closed(other.as_bytes()));
    }

    #[test]
    fn a_long_log_ends_closed_if_its_last_whole_line_says_so() {
        let long = closed(&"x".repeat(3 * READ_AT_ONCE));
        for (last, told) in [(info(1), false), (closed("r"), true)] {
            let log = lines(&[opened(), long.clone(), last]).concat();
            assert!(log.len() as u64 > 2 * END_LOOKED_AT);
            assert_eq!(ends_closed(&log), told);
        }
    }

    #[test]
    fn a_last_line_cut_while_it_is_written_is_passed_over() {
        let log = lines(&[opened(), info(1), closed("r")]);
        for cut in [1, log[2].len() - 1] {
            let unfinished = [&log[0][..], &log[1], &log[2][..cut]].concat();
            assert!(!ends_closed(&unfinished), "{cut}");
        }
        // And what stands before it counts.
        let more = lines(&[opened(), closed("r"), info(1)]);
        let unfinished = [&more[0][..], &more[1], &more[2][..9]].concat();
        assert!(ends_closed(&unfinished));
    }

    /// The bound holds for the line with its end.
    #[test]
    fn a_last_line_that_begins_before_the_last_64_kib_says_nothing() {
        let overhead = lines(&[opened(), closed("")])[1].len();
        let most = usize::try_from(END_LOOKED_AT).unwrap();
        for (over, told) in [(0, false), (1, true)] {
            // The end of the line before has to be seen too.
            let reason = "x".repeat(most - overhead - over);
            let log = lines(&[opened(), closed(&reason)]);
            assert_eq!(log[1].len(), most - over);
            assert_eq!(ends_closed(&log.concat()), told, "{over}");
        }
        let long = closed(&"x".repeat(3 * most));
        assert!(!ends_closed(&lines(&[opened(), long]).concat()));
    }

    #[test]
    fn a_look_at_the_end_does_not_change_where_reading_goes_on() {
        let records = [opened(), info(1), closed("r")];
        let all = lines(&records);
        let (_dir, _, mut following) = following(&all.concat());
        let mut out = Vec::new();
        assert!(following.ends_closed().unwrap());
        assert!(!following.read_more(all[0].len() + 5, &mut out).unwrap());
        assert!(following.ends_closed().unwrap());
        assert!(following.read_more(1 << 20, &mut out).unwrap());
        assert!(following.ends_closed().unwrap());
        assert_eq!(out, timed(&records));
    }

    /// The look is at what is there, and that the file shrank is still found.
    #[test]
    fn a_look_at_the_end_of_a_file_that_shrank_hides_nothing() {
        let records = [opened(), closed("r"), info(1)];
        let all = lines(&records);
        let (_dir, path, mut following) = following(&all.concat());
        let mut out = Vec::new();
        assert!(following.read_more(1 << 20, &mut out).unwrap());
        assert!(!following.ends_closed().unwrap());
        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len((all[0].len() + all[1].len()) as u64).unwrap();
        assert!(following.ends_closed().unwrap());
        file.set_len(0).unwrap();
        assert!(!following.ends_closed().unwrap());
        out.clear();
        let error = following.read_more(1, &mut out).unwrap_err();
        assert!(matches!(error, FollowError::Shrank), "{error:?}");
        assert!(out.is_empty());
    }

    /// It is the file that is open, not the one that has the name.
    #[cfg(unix)]
    #[test]
    fn a_look_at_the_end_stays_with_the_file_that_was_opened() {
        let (dir, path, mut following) = following(&lines(&[opened()]).concat());
        let other = dir.path().join("other");
        fs::write(&other, lines(&[opened(), closed("r")]).concat()).unwrap();
        fs::rename(&other, &path).unwrap();
        assert!(!following.ends_closed().unwrap());
        assert!(Following::open(&path).unwrap().ends_closed().unwrap());
    }

    #[test]
    fn a_log_that_grows_is_read_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let mut writer = crate::AuditWriter::create(&path).unwrap();
        let mut following = Following::open(&path).unwrap();
        let mut out = Vec::new();
        assert!(following.read_more(1 << 20, &mut out).unwrap());
        for (time, record) in timed(&[opened(), info(1), closed("r")]) {
            out.clear();
            writer.append(time, &record).unwrap();
            assert!(following.read_more(1 << 20, &mut out).unwrap());
            assert_eq!(out, [(time, record)]);
        }
    }

    #[test]
    fn a_link_is_not_followed_and_a_directory_is_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        fs::write(&path, "").unwrap();
        Following::open(&path).unwrap();
        assert!(Following::open(dir.path()).is_err());
        let link = dir.path().join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&path, &link).unwrap();
        // It takes a right there that not every account has.
        #[cfg(windows)]
        if std::os::windows::fs::symlink_file(&path, &link).is_err() {
            eprintln!("skipped: this account may not make a link");
            return;
        }
        fs::read(&link).unwrap();
        assert!(Following::open(&link).is_err());
    }

    /// Each has to permit what the other does with the file.
    #[cfg(windows)]
    #[test]
    fn the_log_can_be_followed_while_its_writer_has_it_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let mut writer = crate::AuditWriter::create(&path).unwrap();
        writer.append(0, &opened()).unwrap();
        let mut following = Following::open(&path).unwrap();
        writer.append(1, &info(1)).unwrap();
        let mut out = Vec::new();
        assert!(following.read_more(1 << 20, &mut out).unwrap());
        assert_eq!(out, timed(&[opened(), info(1)]));
    }
}
