//! Reading an audit log while it is written.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use data_encoding::HEXLOWER;

use crate::verify::line;
use crate::{AuditError, MAX_LINE_LEN, Record, platform};

/// How much is taken from the file in one step.
const READ_AT_ONCE: usize = 64 * 1024;
/// How much of a log that was checked is read at once at least, where there is as much.
/// With a line that began in it, it is twice that at most.
const PIECE: u64 = MAX_LINE_LEN as u64;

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
    /// It is not the log that its writer names, or not as that wrote it.
    #[error("the audit log is not as its writer says")]
    NotAsNamed,
}

/// Checks a log that arrives piece by piece, each line as [`verify`](crate::verify)
/// does, and gives a record only once its line is checked.
///
/// It proves what `verify` proves of the lines so far, and so nothing about the
/// last one. It differs from `verify` in three things: a last line without its end
/// is waited for, so is the first line of an empty log, and a second
/// [`Record::SessionOpened`] is an error.
#[derive(Clone, Default)]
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
        let taken = self.take(bytes, usize::MAX, &mut |record| out.push(record));
        if taken.is_err() {
            self.end();
        }
        taken.map(|_| ())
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

    /// Takes no line after the one with the number `last`. Gives how many of the bytes it
    /// took.
    fn take(
        &mut self,
        bytes: &[u8],
        last: usize,
        keep: &mut impl FnMut((u64, Record)),
    ) -> Result<usize, FollowError> {
        let mut taken: usize = 0;
        for piece in bytes.split_inclusive(|byte| *byte == b'\n') {
            if self.lines >= last {
                break;
            }
            taken = taken.saturating_add(piece.len());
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
            keep((time, record));
        }
        Ok(taken)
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
///
/// The writer says how far it has written and what the hash of that line is
/// ([`AuditWriter::so_far`](crate::AuditWriter::so_far)). Nothing is given out before the
/// file was found to have just that, however long it is, and nothing behind it:
/// [`check_to`](Self::check_to) goes ahead and keeps no record, and
/// [`read_checked`](Self::read_checked) reads the same again in pieces.
pub struct Following {
    file: File,
    /// How much of the file was read.
    read: u64,
    follower: Follower,
    /// What was checked beyond that.
    ahead: Ahead,
}

/// What [`Following::check_to`] has found behind what was read.
#[derive(Default)]
struct Ahead {
    /// None if nothing is being checked.
    follower: Option<Follower>,
    /// How much of the file that has read.
    read: u64,
    /// Where each piece ends.
    marks: VecDeque<Mark>,
    /// Whether the writer's word for it was found to be true.
    is_checked: bool,
}

/// The end of a line.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Mark {
    /// How much of the file there is up to it.
    end: u64,
    hash: [u8; 32],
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
            ahead: Ahead::default(),
        })
    }

    /// The first record, if its line is whole within `at_most` bytes. It can be asked for
    /// at any time, and changes nothing.
    ///
    /// # Errors
    ///
    /// If there is a line that is none, or the file cannot be read.
    pub fn first_record(&mut self, at_most: usize) -> Result<Option<Record>, FollowError> {
        self.file.seek(SeekFrom::Start(0)).map_err(AuditError::Io)?;
        let (mut follower, mut first) = (Follower::new(), None);
        let mut buffer = vec![0; at_most.min(READ_AT_ONCE)];
        let mut left = at_most;
        while first.is_none() && left > 0 {
            let bytes = read_some(&mut self.file, &mut buffer, left)?;
            if bytes.is_empty() {
                break;
            }
            left = left.saturating_sub(bytes.len());
            follower.take(bytes, 1, &mut |(_, record)| first = Some(record))?;
        }
        Ok(first)
    }

    /// Checks the lines from where the reading stands to the one with the number `line`,
    /// counted from 1, whose hash has to be `hash`: the SHA-256 of the line without its
    /// end, in lowercase hex, which through the chain stands for all lines before it. No
    /// more than about `at_most` bytes are read. False if that was not enough: the next
    /// call goes on from there, also to a line further on. True once it is done, and
    /// [`read_checked`](Self::read_checked) gives the records.
    ///
    /// # Errors
    ///
    /// At the first line that does not verify, and with [`FollowError::NotAsNamed`] if the
    /// file has fewer lines, if there is another hash, or if the reading is beyond that
    /// line already. Every later call fails too, and nothing of what was checked is given
    /// out.
    pub fn check_to(&mut self, line: usize, hash: &str, at_most: u64) -> Result<bool, FollowError> {
        self.follower.going_on()?;
        let checked = self.check(line, hash, at_most);
        if checked.is_err() {
            self.ends();
        }
        checked
    }

    fn check(&mut self, line: usize, hash: &str, at_most: u64) -> Result<bool, FollowError> {
        let ahead = &mut self.ahead;
        let follower = match &mut ahead.follower {
            // It can have got further than to this line, which is behind the reading.
            Some(follower) if follower.lines <= line => follower,
            other => {
                ahead.marks.clear();
                ahead.read = self.read;
                other.insert(self.follower.clone())
            }
        };
        ahead.is_checked = false;
        if follower.lines > line {
            return Err(FollowError::NotAsNamed);
        }
        self.file
            .seek(SeekFrom::Start(ahead.read))
            .map_err(AuditError::Io)?;
        let mut buffer = vec![0; READ_AT_ONCE];
        let mut left = at_most;
        while follower.lines < line {
            if left == 0 {
                return Ok(false);
            }
            let bytes = read_some(&mut self.file, &mut buffer, READ_AT_ONCE)?;
            if bytes.is_empty() {
                return Err(FollowError::NotAsNamed);
            }
            let taken = follower.take(bytes, line, &mut |_| ())? as u64;
            left = left.saturating_sub(taken);
            ahead.read = ahead.read.saturating_add(taken);
            let mark = Mark {
                end: ahead.read.saturating_sub(follower.unfinished.len() as u64),
                hash: follower.last_hash,
            };
            let before = ahead.marks.back().map_or(self.read, |mark| mark.end);
            let is_last = follower.lines == line;
            if mark.end.saturating_sub(before) >= PIECE || is_last {
                ahead.marks.push_back(mark);
            }
        }
        if HEXLOWER.encode(&follower.last_hash) != hash {
            return Err(FollowError::NotAsNamed);
        }
        ahead.is_checked = true;
        Ok(true)
    }

    /// Adds the next records of what was checked to `out`, in a piece of at most about
    /// twice [`MAX_LINE_LEN`] bytes. True if that was the last one. Nothing is added as long
    /// as [`check_to`](Self::check_to) has not said that it is done.
    ///
    /// # Errors
    ///
    /// If the file is not what it was when it was checked. Of that piece nothing is added,
    /// and every later call fails too.
    pub fn read_checked(&mut self, out: &mut Vec<(u64, Record)>) -> Result<bool, FollowError> {
        self.follower.going_on()?;
        if !self.ahead.is_checked {
            return Ok(true);
        }
        let Some(mark) = self.ahead.marks.pop_front() else {
            return Ok(true);
        };
        let mut piece = Vec::new();
        let read = self.read_piece(mark, &mut piece);
        if read.is_err() {
            self.ends();
        }
        read?;
        out.append(&mut piece);
        Ok(self.ahead.marks.is_empty())
    }

    fn read_piece(&mut self, mark: Mark, out: &mut Vec<(u64, Record)>) -> Result<(), FollowError> {
        self.file
            .seek(SeekFrom::Start(self.read))
            .map_err(AuditError::Io)?;
        let length = mark.end.saturating_sub(self.read);
        self.read_more(usize::try_from(length).unwrap_or(usize::MAX), out)?;
        // The hash stands for every line up to there.
        let there = Mark {
            end: self.read,
            hash: self.follower.last_hash,
        };
        if there == mark {
            Ok(())
        } else {
            Err(FollowError::NotAsNamed)
        }
    }

    /// Nothing is read from here on.
    fn ends(&mut self) {
        self.follower.end();
        self.ahead = Ahead::default();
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
    fn read_more(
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

    fn read_on(
        &mut self,
        at_most: usize,
        out: &mut Vec<(u64, Record)>,
    ) -> Result<bool, FollowError> {
        let mut buffer = vec![0; at_most.min(READ_AT_ONCE)];
        let mut left = at_most;
        while left > 0 {
            let bytes = read_some(&mut self.file, &mut buffer, left)?;
            if bytes.is_empty() {
                break;
            }
            self.read = self.read.saturating_add(bytes.len() as u64);
            left = left.saturating_sub(bytes.len());
            self.follower.push(bytes, out)?;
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

/// What a file gives next, `at_most` so many bytes. Empty at its end.
fn read_some<'a>(
    file: &mut File,
    buffer: &'a mut [u8],
    at_most: usize,
) -> Result<&'a [u8], FollowError> {
    let room = buffer.len().min(at_most);
    let (room, _) = buffer.split_at_mut(room);
    loop {
        match file.read(room) {
            Ok(count) => return Ok(room.get(..count).unwrap_or_default()),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(AuditError::Io(error).into()),
        }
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

    /// A log of these, its path, and what its writer said of each line.
    fn log(records: &[Record]) -> (tempfile::TempDir, std::path::PathBuf, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let mut writer = crate::AuditWriter::create(&path).unwrap();
        let hashes = timed(records)
            .iter()
            .map(|(time, record)| HEXLOWER.encode(&writer.append(*time, record).unwrap()))
            .collect();
        (dir, path, hashes)
    }

    const ALL: u64 = u64::MAX;

    /// What can be read now, and in how many pieces.
    fn read_all(following: &mut Following) -> (Vec<(u64, Record)>, usize) {
        let (mut out, mut pieces) = (Vec::new(), 1);
        while !following.read_checked(&mut out).unwrap() {
            pieces += 1;
        }
        (out, pieces)
    }

    /// Of what is behind it nothing is told before the writer has named that too.
    #[test]
    fn a_log_is_read_as_far_as_its_writer_names_it() {
        let records = [opened(), info(1), info(2), info(3)];
        let (_dir, path, hashes) = log(&records);
        let mut following = Following::open(&path).unwrap();
        assert!(read_all(&mut following).0.is_empty(), "nothing is checked");
        let timed = timed(&records);
        // Each at once, and the same one a second time.
        for (line, told) in [(1, 0..1), (3, 1..3), (3, 3..3), (4, 3..4)] {
            let hash = &hashes[line - 1];
            assert!(following.check_to(line, hash, ALL).unwrap());
            assert_eq!(read_all(&mut following).0, timed[told]);
        }
    }

    #[test]
    fn a_log_that_is_not_as_named_ends_for_good() {
        let records = [opened(), info(1), info(2)];
        let (_dir, path, hashes) = log(&records);
        for (line, hash) in [
            // Another hash there, that of another line, one that is not there, and one that
            // is behind the reading, also with the hash of where that stands.
            (1, hashes[1].clone()),
            (3, "0".repeat(64)),
            (3, hashes[1].clone()),
            (4, hashes[2].clone()),
            (1, hashes[0].clone()),
            (2, hashes[0].clone()),
        ] {
            let mut following = Following::open(&path).unwrap();
            following.check_to(2, &hashes[1], ALL).unwrap();
            read_all(&mut following);
            let error = following.check_to(line, &hash, ALL).unwrap_err();
            assert!(matches!(error, FollowError::NotAsNamed), "{line} {error:?}");
            let mut out = Vec::new();
            assert!(following.read_checked(&mut out).is_err());
            assert!(following.check_to(3, &hashes[2], ALL).is_err());
            assert!(out.is_empty());
        }
    }

    /// The first error says what is wrong, and nothing of that step is told.
    #[test]
    fn a_line_that_does_not_verify_ends_the_check() {
        let (_dir, path, hashes) = log(&[opened(), info(1), info(2), info(3)]);
        let good = fs::read_to_string(&path).unwrap();
        fs::write(&path, good.replace("\"seq\":1", "\"seq\":7")).unwrap();
        let mut following = Following::open(&path).unwrap();
        let error = following.check_to(4, &hashes[3], ALL).unwrap_err();
        let broken = matches!(
            error,
            FollowError::Audit(AuditError::BrokenChain { line: 3 })
        );
        assert!(broken, "{error:?}");
        assert!(following.read_checked(&mut Vec::new()).is_err());
    }

    /// In the same length, between the check and the reading.
    #[test]
    fn what_was_altered_after_the_check_is_not_told() {
        let (_dir, path, hashes) = log(&[opened(), info(1)]);
        let good = fs::read_to_string(&path).unwrap();
        for (was, is) in [("Dana", "Dora"), ("\"seq\":1", "\"seq\":7")] {
            fs::write(&path, &good).unwrap();
            let mut following = Following::open(&path).unwrap();
            assert!(following.check_to(2, &hashes[1], ALL).unwrap());
            fs::write(&path, good.replace(was, is)).unwrap();
            let mut out = Vec::new();
            assert!(following.read_checked(&mut out).is_err(), "{is}");
            assert!(out.is_empty(), "{is}");
            fs::write(&path, &good).unwrap();
            assert!(following.read_checked(&mut out).is_err(), "{is}");
        }
    }

    /// However long it is, no more than a piece of it is kept, and a check is begun and
    /// gone on with in steps.
    #[test]
    fn a_long_log_is_checked_in_steps_and_read_in_pieces() {
        let long = MAX_LINE_LEN / 2;
        let records: Vec<_> = std::iter::once(opened())
            .chain((0..7).map(|_| closed(&"x".repeat(long))))
            .collect();
        let (_dir, path, hashes) = log(&records);
        let mut following = Following::open(&path).unwrap();
        let step = MAX_LINE_LEN as u64;
        // What is known after a step is not told yet.
        let mut steps = 1;
        while !following.check_to(8, &hashes[7], step).unwrap() {
            assert!(read_all(&mut following).0.is_empty());
            steps += 1;
        }
        assert_eq!(steps, 4);
        let (out, pieces) = read_all(&mut following);
        assert!(out == timed(&records));
        assert_eq!(pieces, 4);
        // A check that goes on to a line further on than the one it was begun for.
        let mut following = Following::open(&path).unwrap();
        assert!(!following.check_to(5, &hashes[4], step).unwrap());
        assert!(following.check_to(8, &hashes[7], ALL).unwrap());
        assert!(read_all(&mut following).0 == timed(&records));
        // And one that is asked for less again.
        let mut following = Following::open(&path).unwrap();
        assert!(!following.check_to(8, &hashes[7], 3 * step).unwrap());
        assert!(following.check_to(2, &hashes[1], ALL).unwrap());
        assert!(read_all(&mut following).0 == timed(&records[..2]));
    }

    #[test]
    fn the_first_record_is_looked_for_within_its_bound_and_changes_nothing() {
        let (_dir, path, hashes) = log(&[opened(), info(1)]);
        let first = lines(&[opened()])[0].len();
        let mut following = Following::open(&path).unwrap();
        assert_eq!(following.first_record(first - 1).unwrap(), None);
        assert_eq!(following.first_record(first).unwrap(), Some(opened()));
        assert!(following.check_to(2, &hashes[1], ALL).unwrap());
        assert_eq!(following.first_record(first).unwrap(), Some(opened()));
        assert_eq!(read_all(&mut following).0, timed(&[opened(), info(1)]));
        fs::write(&path, "no line\n").unwrap();
        assert!(Following::open(&path).unwrap().first_record(99).is_err());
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
