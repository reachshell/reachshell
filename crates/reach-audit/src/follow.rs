//! Reading an audit log while it is written.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use data_encoding::HEXLOWER;

use crate::verify::line;
use crate::{AuditError, MAX_LINE_LEN, Record, platform};

/// How much is taken from the file in one step.
const READ_AT_ONCE: usize = 64 * 1024;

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
    /// The number of the line whose hash is kept, counted from 1.
    kept: usize,
    /// That hash, once the line was taken.
    hash_there: Option<[u8; 32]>,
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
            if number == self.kept {
                self.hash_there = Some(self.last_hash);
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
        // Lines are counted from 1.
        Self::open_to(path, 0)
    }

    /// [`open`](Self::open), and keeps the hash of the line with the number `line`, counted
    /// from 1, for [`hash_there`](Self::hash_there).
    ///
    /// # Errors
    ///
    /// As [`open`](Self::open).
    pub fn open_to(path: &Path, line: usize) -> io::Result<Self> {
        Ok(Self {
            file: platform::open_log(path)?,
            read: 0,
            follower: Follower {
                kept: line,
                ..Follower::new()
            },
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

    /// The SHA-256 of the line that [`open_to`](Self::open_to) was given, without its end,
    /// in lowercase hex, once all lines up to it were read and taken. It is what
    /// [`AuditWriter::append`](crate::AuditWriter::append) gave for it, and through the chain
    /// it stands for all those lines.
    #[must_use]
    pub fn hash_there(&self) -> Option<String> {
        self.follower.hash_there.map(|hash| HEXLOWER.encode(&hash))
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

    use sha2::{Digest, Sha256};

    use super::*;
    use crate::{Line, Side};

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

    /// In steps of any size, and whatever comes after it.
    #[test]
    fn the_hash_of_a_line_is_the_one_its_writer_gave() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let mut writer = crate::AuditWriter::create(&path).unwrap();
        let hashes: Vec<_> = timed(&[opened(), info(1), info(2)])
            .iter()
            .map(|(time, record)| HEXLOWER.encode(&writer.append(*time, record).unwrap()))
            .collect();
        for step in [1_usize, 300, 1 << 20] {
            for asked in 0..5_usize {
                let mut following = Following::open_to(&path, asked).unwrap();
                let mut out = Vec::new();
                let of_it = asked.checked_sub(1).and_then(|at| hashes.get(at)).cloned();
                loop {
                    let ended = following.read_more(step, &mut out).unwrap();
                    let told = of_it.clone().filter(|_| out.len() >= asked);
                    assert_eq!(following.hash_there(), told, "{asked} in {step}");
                    if ended {
                        break;
                    }
                }
            }
        }
        // A line that is not taken has none.
        let good = fs::read_to_string(&path).unwrap();
        fs::write(&path, good.replace("\"seq\":1", "\"seq\":7")).unwrap();
        let mut following = Following::open_to(&path, 3).unwrap();
        assert!(following.read_more(1 << 20, &mut Vec::new()).is_err());
        assert_eq!(following.hash_there(), None);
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
