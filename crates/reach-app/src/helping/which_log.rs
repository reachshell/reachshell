//! Which log on the disk is that of a session.
//!
//! The work view shows what is in it, so a log that someone else put there must not be
//! taken for it. The session process says which one is its own: where it created it, how many
//! records it has written there, and the hash of the line of the last one. That file and no
//! other is opened, wherever it lies. It is taken only if its chain verifies up to that
//! record and has that hash there, so that it is all that the process wrote until then, and
//! if it begins with the opening of this session. Nothing is searched for, and nothing of a
//! log is shown before that is known. In any other case there is no log: a work view without
//! rows misleads nobody.
//!
//! It is read on in the same way: the process is asked again each time, and nothing behind
//! the record that it names is given out, whoever wrote it.
//!
//! This is against mistakes and against files that come from elsewhere. A program of the same
//! user can still have a log of its own shown: threat 16 in the threat model says how.

use std::path::{Path, PathBuf};

use reach_audit::{FollowError, Following, Record, Side};

use super::helpers::{NamedLog, Wanted};
use super::{FIRST_LINE_READ, LOG_LOOKED_AT};

/// The log of a session, held open: another file that gets its name changes nothing.
pub struct LogFile {
    path: PathBuf,
    following: Following,
}

impl LogFile {
    /// The log that a session process named, if it is the wanted one.
    pub(crate) fn open(named: &NamedLog, wanted: &Wanted) -> Option<Self> {
        // Another directory than that of the process would make another file of it.
        if !named.path.is_absolute() {
            return None;
        }
        let mut log = Self {
            following: Following::open(&named.path).ok()?,
            path: named.path.clone(),
        };
        let first = log.following.first_record(FIRST_LINE_READ).ok()??;
        if !opens(&first, wanted) {
            return None;
        }
        // False if it is too long.
        let is_known = log.check(named).ok()?;
        is_known.then_some(log)
    }

    /// Whether the file is as it was named. False if more has to be read to know it.
    fn check(&mut self, named: &NamedLog) -> Result<bool, FollowError> {
        // More than can be counted are not there.
        let records = usize::try_from(named.records.get()).unwrap_or(usize::MAX);
        self.following
            .check_to(records, &named.last_line, LOG_LOOKED_AT)
    }

    /// As [`Helpers::read_log`](super::Helpers::read_log).
    pub(crate) fn read(
        &mut self,
        named: &NamedLog,
        out: &mut Vec<(u64, Record)>,
    ) -> Result<bool, FollowError> {
        // A process has one log, and makes it once.
        if named.path != self.path {
            return Err(FollowError::NotAsNamed);
        }
        let before = out.len();
        let is_last = self.following.read_checked(out)?;
        if !is_last || out.len() > before {
            return Ok(false);
        }
        if !self.check(named)? {
            return Ok(false);
        }
        self.following.read_checked(out)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

/// Whether this is the opening of the wanted session, of the helper's side.
fn opens(first: &Record, wanted: &Wanted) -> bool {
    let Record::SessionOpened {
        side: Side::Helper,
        session_id: its_id,
        host_key: its_key,
        verification_code: its_code,
        ..
    } = first
    else {
        return false;
    };
    match wanted {
        Wanted::OfThisRun {
            session_id,
            host_key,
            code,
        } => its_id == session_id && its_key == host_key && its_code.as_bytes() == code,
        Wanted::Other { code } => its_code.as_bytes() == code,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write as _;

    use reach_audit::{AuditError, AuditWriter};
    use tempfile::TempDir;

    use super::*;

    const ID: &str = "3fa9c1d2000102030405060708090a0b";
    const KEY: &str = "a made-up fingerprint";
    const CODE: [u8; 6] = *b"483921";
    const NAME: &str = "20270102T101112Z-3fa9c1d2-helper.jsonl";

    fn opening(side: Side, id: &str, key: &str, code: &str) -> Record {
        Record::SessionOpened {
            side,
            session_id: id.into(),
            host_key: key.into(),
            device_key: "device".into(),
            helper_label: "Dana".into(),
            verification_code: code.into(),
            relay: "wss://relay.example".into(),
            elevated: None,
            version: "0.1.0".into(),
        }
    }

    /// As the session process writes it.
    fn ours() -> Record {
        opening(Side::Helper, ID, KEY, "483921")
    }

    fn info(seq: u64) -> Record {
        Record::InfoSent { seq }
    }

    fn closed() -> Record {
        Record::SessionClosed { reason: "r".into() }
    }

    /// An empty directory of logs, in one that is removed.
    fn logs() -> (TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("audit");
        reach_audit::prepare_directory(&directory).unwrap();
        (temp, directory)
    }

    /// A log as a session process writes it, its writer, and how that names it. The times
    /// count from `time`.
    fn log_from(time: u64, path: &Path, records: &[Record]) -> (AuditWriter, NamedLog) {
        let mut writer = AuditWriter::create(path).unwrap();
        for (time, record) in (time..).zip(records) {
            writer.append(time, record).unwrap();
        }
        let named = now(&writer, path);
        (writer, named)
    }

    /// How a session process names its log now.
    fn now(writer: &AuditWriter, path: &Path) -> NamedLog {
        let (records, hash) = writer.so_far();
        NamedLog {
            path: path.to_owned(),
            records: records.try_into().unwrap(),
            last_line: hash.iter().map(|byte| format!("{byte:02x}")).collect(),
            closed: false,
        }
    }

    /// What is read of it with this answer, each record once.
    fn read(log: &mut LogFile, named: &NamedLog) -> Result<Vec<(u64, Record)>, FollowError> {
        let mut out = Vec::new();
        while !log.read(named, &mut out)? {}
        Ok(out)
    }

    fn log(path: &Path, records: &[Record]) -> (AuditWriter, NamedLog) {
        log_from(0, path, records)
    }

    fn of_this_run() -> Wanted {
        Wanted::OfThisRun {
            session_id: ID.into(),
            host_key: KEY.into(),
            code: CODE,
        }
    }

    const OTHER: Wanted = Wanted::Other { code: CODE };

    /// What a session of this run and one that was found running read of it. None where
    /// there is no log.
    fn both(named: &NamedLog) -> [Option<Vec<Record>>; 2] {
        [of_this_run(), OTHER].map(|wanted| {
            let mut log = LogFile::open(named, &wanted)?;
            assert_eq!(log.path(), named.path);
            let out = read(&mut log, named).unwrap();
            Some(out.into_iter().map(|(_, record)| record).collect())
        })
    }

    fn shown(records: &[Record]) -> [Option<Vec<Record>>; 2] {
        [Some(records.to_vec()), Some(records.to_vec())]
    }

    #[test]
    fn the_log_that_its_process_names_is_read_from_its_beginning() {
        let (_temp, directory) = logs();
        let records = [ours(), info(1), info(2)];
        let (_writer, named) = log(&directory.join(NAME), &records);
        assert_eq!(both(&named), shown(&records));
        let mut log = LogFile::open(&named, &OTHER).unwrap();
        assert_eq!(read(&mut log, &named).unwrap().len(), 3);
        assert!(read(&mut log, &named).unwrap().is_empty(), "told twice");
    }

    /// It is the path that counts, not what the file is called or which directory it is in;
    /// a second log that fits, a newer one and a closed one beside it count for nothing.
    #[test]
    fn a_planted_log_beside_or_elsewhere_is_not_looked_at() {
        let (temp, directory) = logs();
        let elsewhere = temp.path().join("elsewhere");
        reach_audit::prepare_directory(&elsewhere).unwrap();
        let records = [ours(), info(1)];
        for (place, name) in [(&elsewhere, NAME), (&directory, "any name")] {
            let (_writer, named) = log(&place.join(name), &records);
            let later = format!("20270102T101113Z-3fa9c1d2-{}-helper.jsonl", name.len());
            log(&directory.join(later), &[ours(), info(7)]);
            assert_eq!(both(&named), shown(&records));
        }
    }

    /// The process that wrote it still names it, and nobody looks for another one.
    #[test]
    fn a_log_that_is_gone_leaves_none_whatever_is_beside_it() {
        let (_temp, directory) = logs();
        log(&directory.join("planted-helper.jsonl"), &[ours()]);
        let (writer, named) = log(&directory.join(NAME), &[ours()]);
        drop(writer);
        fs::remove_file(&named.path).unwrap();
        assert_eq!(both(&named), [None, None]);
    }

    /// The opening fits in all that the app knows, and was not written by that process.
    #[test]
    fn a_log_put_in_the_place_of_the_real_one_before_the_look_is_none() {
        let (_temp, directory) = logs();
        let (writer, named) = log(&directory.join(NAME), &[ours()]);
        // On Windows it cannot be replaced before.
        drop(writer);
        let planted = directory.join("planted");
        log_from(1, &planted, &[ours(), info(7)]);
        fs::rename(&planted, &named.path).unwrap();
        assert_eq!(both(&named), [None, None]);
    }

    /// In the same length, which the writer of the log does not notice.
    #[test]
    fn a_log_whose_first_line_was_altered_is_none() {
        let (_temp, directory) = logs();
        let (writer, named) = log(&directory.join(NAME), &[ours()]);
        drop(writer);
        let good = fs::read_to_string(&named.path).unwrap();
        // The app knows neither the label nor the time, so all that it knows still fits.
        for (was, is) in [("Dana", "Dora"), ("\"time\":0", "\"time\":1")] {
            let other = good.replace(was, is);
            assert_ne!(other, good);
            fs::write(&named.path, other).unwrap();
            reach_audit::verify(&named.path).unwrap();
            assert_eq!(both(&named), [None, None], "{is}");
        }
    }

    /// Its first line is the real one, and all lines verify.
    #[test]
    fn a_log_that_begins_as_the_real_one_and_goes_on_otherwise_is_none() {
        let (_temp, directory) = logs();
        for planted in [
            &[ours(), info(7)][..],
            &[ours(), info(7), info(2)],
            &[ours(), info(1), info(7), info(3)],
        ] {
            let path = directory.join(format!("{planted:?}").len().to_string());
            let (writer, named) = log(&path, &[ours(), info(1), info(2)]);
            drop(writer);
            let other = directory.join("planted");
            log(&other, planted);
            fs::rename(&other, &named.path).unwrap();
            reach_audit::verify(&named.path).unwrap();
            assert_eq!(both(&named), [None, None], "{planted:?}");
        }
    }

    /// The writer does not notice it, and the last line is as it was named.
    #[test]
    fn a_log_with_a_line_altered_in_the_same_length_is_none() {
        let (_temp, directory) = logs();
        let (writer, named) = log(&directory.join(NAME), &[ours(), info(1), info(2), info(3)]);
        drop(writer);
        let good = fs::read_to_string(&named.path).unwrap();
        assert_eq!(both(&named), shown(&[ours(), info(1), info(2), info(3)]));
        for (was, is) in [
            ("Dana", "Dora"),
            ("\"seq\":1", "\"seq\":7"),
            ("\"seq\":2", "\"seq\":7"),
            ("\"seq\":3", "\"seq\":7"),
        ] {
            let other = good.replace(was, is);
            assert_eq!(other.len(), good.len());
            assert_ne!(other, good);
            fs::write(&named.path, other).unwrap();
            assert_eq!(both(&named), [None, None], "{was}");
        }
    }

    /// Cut, or from before: what is there is good, and less than the process has written.
    #[test]
    fn a_log_with_fewer_records_than_named_is_none() {
        let (_temp, directory) = logs();
        let records = [ours(), info(1), info(2)];
        let (writer, named) = log(&directory.join(NAME), &records);
        drop(writer);
        let good = fs::read(&named.path).unwrap();
        // Without the end of its last line, too, that line is not there.
        fs::write(&named.path, &good[..good.len() - 1]).unwrap();
        assert_eq!(both(&named), [None, None]);
        let (_writer, shorter) = log(&directory.join("shorter"), &records[..2]);
        fs::copy(&shorter.path, &named.path).unwrap();
        assert_eq!(both(&named), [None, None]);
        // Nor does the hash of its own last line help it.
        let more = NamedLog {
            records: 3.try_into().unwrap(),
            ..shorter
        };
        assert_eq!(both(&more), [None, None]);
    }

    /// Between the answer and the look, and after it.
    #[test]
    fn what_is_added_waits_until_the_process_names_it() {
        let (_temp, directory) = logs();
        let path = directory.join(NAME);
        let (mut writer, named) = log(&path, &[ours(), info(1)]);
        writer.append(2, &info(2)).unwrap();
        let mut found = LogFile::open(&named, &OTHER).unwrap();
        writer.append(3, &info(3)).unwrap();
        let first = read(&mut found, &named).unwrap();
        assert_eq!(first, [(0, ours()), (1, info(1))]);
        assert!(read(&mut found, &named).unwrap().is_empty());
        let named = now(&writer, &path);
        let rest = read(&mut found, &named).unwrap();
        assert_eq!(rest, [(2, info(2)), (3, info(3))]);
    }

    /// Whoever has the whole real log can add to a copy of it, or to the file itself on
    /// Unix. The process did not write that, so it does not name it.
    #[test]
    fn rows_added_behind_the_named_record_are_not_shown_before_or_after_the_look() {
        let (_temp, directory) = logs();
        let (writer, named) = log(&directory.join(NAME), &[ours(), info(1)]);
        drop(writer);
        // The same log, which goes on with rows of their own.
        let planted = directory.join("planted");
        log(&planted, &[ours(), info(1), info(7), info(8)]);
        let planted = fs::read_to_string(&planted).unwrap();
        let planted: Vec<_> = planted.split_inclusive('\n').collect();
        fs::write(&named.path, planted[..3].concat()).unwrap();
        assert_eq!(both(&named), shown(&[ours(), info(1)]));

        let mut found = LogFile::open(&named, &OTHER).unwrap();
        assert_eq!(read(&mut found, &named).unwrap().len(), 2);
        fs::write(&named.path, planted.concat()).unwrap();
        assert!(read(&mut found, &named).unwrap().is_empty());
        // The process goes on, in the log that it wrote, which this one is not.
        let real = directory.join("real");
        let (_writer, later) = log(&real, &[ours(), info(1), info(2)]);
        let later = NamedLog {
            path: named.path.clone(),
            ..later
        };
        assert!(matches!(
            read(&mut found, &later),
            Err(FollowError::NotAsNamed)
        ));
        assert!(read(&mut found, &named).is_err(), "it is read on");
    }

    /// Nothing of an honest process looks like this.
    #[test]
    fn a_log_that_is_named_with_less_another_hash_or_another_path_is_read_no_more() {
        let (_temp, directory) = logs();
        let (_writer, named) = log(&directory.join(NAME), &[ours(), info(1), info(2)]);
        let (_shorter, less) = log(&directory.join("x"), &[ours(), info(1)]);
        let others = [
            NamedLog {
                path: named.path.clone(),
                ..less.clone()
            },
            NamedLog {
                last_line: less.last_line.clone(),
                ..named.clone()
            },
            NamedLog {
                path: less.path.clone(),
                ..named.clone()
            },
        ];
        for other in others {
            let mut found = LogFile::open(&named, &OTHER).unwrap();
            assert_eq!(read(&mut found, &named).unwrap().len(), 3);
            let refused = read(&mut found, &other);
            assert!(matches!(refused, Err(FollowError::NotAsNamed)), "{other:?}");
        }
    }

    /// A record whose line is `length` long with its end, as the second of a log.
    fn long(length: usize) -> Record {
        let (_temp, directory) = logs();
        let opening = log(&directory.join("x"), &[ours()]).1.path;
        let none = Record::SessionClosed {
            reason: String::new(),
        };
        let with = log(&directory.join("y"), &[ours(), none]).1.path;
        let shortest = with.metadata().unwrap().len() - opening.metadata().unwrap().len();
        Record::SessionClosed {
            reason: "x".repeat(length - usize::try_from(shortest).unwrap()),
        }
    }

    /// A log of a session that is found running.
    #[test]
    fn a_log_longer_than_the_bound_is_not_taken_and_one_of_just_that_length_is() {
        let (_temp, directory) = logs();
        let first = log(&directory.join("x"), &[ours()]).1.path;
        let first = usize::try_from(first.metadata().unwrap().len()).unwrap();
        let bound = usize::try_from(LOG_LOOKED_AT).unwrap();
        // So that the last one ends at the bound.
        let part = bound / 8;
        for (over, taken) in [(0, true), (1, false)] {
            let mut records = vec![ours()];
            for _ in 1..bound / part {
                records.push(long(part));
            }
            records.push(long(part - first + over));
            let (_writer, named) = log(&directory.join(format!("{over}")), &records);
            let found = LogFile::open(&named, &OTHER);
            assert_eq!(found.is_some(), taken, "{over}");
            let Some(mut found) = found else {
                continue;
            };
            // None of it was kept: it is read again, in pieces.
            let (mut told, mut ended) = (Vec::new(), false);
            while !ended {
                let mut out = Vec::new();
                ended = found.read(&named, &mut out).unwrap();
                assert!(out.len() <= 3, "{}", out.len());
                told.extend(out.into_iter().map(|(_, record)| record));
            }
            assert!(told == records);
        }
    }

    /// The host decides how long a log gets. Who looked at it in time does not lose it,
    /// however much came since, also at once.
    #[test]
    fn a_log_that_was_looked_at_early_is_read_on_however_long_it_gets() {
        let (_temp, directory) = logs();
        let path = directory.join(NAME);
        let (mut writer, named) = log(&path, &[ours()]);
        let mut found = LogFile::open(&named, &OTHER).unwrap();
        let part = usize::try_from(LOG_LOOKED_AT / 8).unwrap();
        for time in 1..=18 {
            writer.append(time, &long(part)).unwrap();
        }
        let named = now(&writer, &path);
        assert!(LogFile::open(&named, &OTHER).is_none());
        let (mut told, mut ended) = (0, false);
        while !ended {
            let mut out = Vec::new();
            ended = found.read(&named, &mut out).unwrap();
            assert!(out.len() <= 3, "{}", out.len());
            told += out.len();
        }
        assert_eq!(told, 19);
    }

    /// A good log, named with its records and the hash of the last by whoever answers for the session.
    #[test]
    fn a_log_of_another_session_or_of_the_hosts_side_is_none() {
        let twin = "3fa9c1d2ffffffffffffffffffffffff";
        for (what, record, other) in [
            ("side", opening(Side::Host, ID, KEY, "483921"), false),
            ("code", opening(Side::Helper, ID, KEY, "483922"), false),
            ("no code", opening(Side::Helper, ID, KEY, ""), false),
            // Of a session of another run the app knows neither.
            ("key", opening(Side::Helper, ID, "another", "483921"), true),
            ("session", opening(Side::Helper, twin, KEY, "483921"), true),
        ] {
            let (_temp, directory) = logs();
            let (_writer, named) = log(&directory.join(NAME), std::slice::from_ref(&record));
            assert_eq!(both(&named), [None, other.then(|| vec![record])], "{what}");
        }
    }

    /// The opening that comes later counts for nothing, and neither do lines that are none.
    #[test]
    fn a_log_that_does_not_begin_with_an_opening_is_none() {
        let (_temp, directory) = logs();
        let (_writer, named) = log(&directory.join(NAME), &[info(1), ours()]);
        assert_eq!(both(&named), [None, None]);

        let (_writer, good) = log(&directory.join("good"), &[ours()]);
        let bytes = fs::read(&good.path).unwrap();
        let path = directory.join("bad");
        for content in [&b""[..], b"{", b"planted\n", &[b"\n", &bytes[..]].concat()] {
            fs::write(&path, content).unwrap();
            let named = NamedLog {
                path: path.clone(),
                ..good.clone()
            };
            assert_eq!(both(&named), [None, None]);
        }
    }

    /// A session can end at once after its approval. Who else can add that line has the
    /// whole log in hand.
    #[test]
    fn a_log_that_is_closed_is_taken_as_well() {
        let (_temp, directory) = logs();
        let (_writer, named) = log(&directory.join(NAME), &[ours(), closed()]);
        assert_eq!(both(&named), shown(&[ours(), closed()]));
    }

    /// The path of another file, in the directory of the app.
    #[test]
    fn a_path_that_is_not_absolute_names_no_log() {
        let here = tempfile::tempdir_in(".").unwrap();
        let (_writer, mut named) = log(&here.path().join(NAME), &[ours()]);
        named.path = Path::new(here.path().file_name().unwrap()).join(NAME);
        assert!(fs::metadata(&named.path).is_ok());
        assert_eq!(both(&named), [None, None]);
        named.path = std::path::absolute(&named.path).unwrap();
        assert_eq!(both(&named), shown(&[ours()]));
        for path in ["", "."] {
            named.path = path.into();
            assert_eq!(both(&named), [None, None]);
        }
    }

    #[test]
    fn a_path_longer_than_the_system_takes_names_no_log() {
        let (_temp, directory) = logs();
        let (_writer, mut named) = log(&directory.join(NAME), &[ours()]);
        named.path = directory.join("a".repeat(1 << 16));
        assert_eq!(both(&named), [None, None]);
    }

    #[test]
    fn a_link_to_a_log_or_a_directory_is_none() {
        let (_temp, directory) = logs();
        let (_writer, mut named) = log(&directory.join(NAME), &[ours()]);
        let link = directory.join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&named.path, &link).unwrap();
        // It takes a right there that not every account has.
        #[cfg(windows)]
        if std::os::windows::fs::symlink_file(&named.path, &link).is_err() {
            eprintln!("only the directory: this account may not make a link");
        }
        for path in [link, directory.clone()] {
            named.path = path;
            assert_eq!(both(&named), [None, None]);
        }
    }

    /// Nobody writes to it, and it must not be waited for.
    #[cfg(unix)]
    #[test]
    fn a_pipe_is_not_waited_for() {
        let (_temp, directory) = logs();
        let path = directory.join(NAME);
        let made = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(made.unwrap().success());
        let named = NamedLog {
            path,
            records: 1.try_into().unwrap(),
            last_line: "0".repeat(64),
            closed: false,
        };
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || tell.send(both(&named)));
        let patience = std::time::Duration::from_secs(60);
        assert_eq!(told.recv_timeout(patience).expect("it waits"), [None, None]);
    }

    #[cfg(unix)]
    #[test]
    fn a_log_that_may_not_be_opened_is_none() {
        use std::os::unix::fs::PermissionsExt as _;
        let (_temp, directory) = logs();
        let (_writer, named) = log(&directory.join(NAME), &[ours()]);
        fs::set_permissions(&named.path, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(&named.path).is_ok() {
            eprintln!("skipped: root opens it all the same");
            return;
        }
        assert_eq!(both(&named), [None, None]);
    }

    /// Whoever opens a file there can keep others from reading it.
    #[cfg(windows)]
    #[test]
    fn a_log_that_is_held_from_readers_is_none() {
        use std::os::windows::fs::OpenOptionsExt as _;
        /// `FILE_SHARE_WRITE`: what the writer has to be allowed, and nothing else.
        const SHARE_WRITE: u32 = 2;
        let (_temp, directory) = logs();
        let (_writer, named) = log(&directory.join(NAME), &[ours()]);
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_WRITE)
            .open(&named.path)
            .unwrap();
        assert_eq!(both(&named), [None, None]);
        drop(held);
        assert_eq!(both(&named), shown(&[ours()]));
    }

    #[test]
    fn a_log_that_is_replaced_after_the_look_stays_the_one_that_is_read() {
        let (_temp, directory) = logs();
        let path = directory.join(NAME);
        let (mut writer, named) = log(&path, &[ours(), info(1)]);
        let mut found = LogFile::open(&named, &of_this_run()).unwrap();
        writer.append(2, &info(2)).unwrap();
        let named = now(&writer, &path);
        let planted = directory.join("planted");
        log(&planted, &[ours(), info(7), info(8)]);
        let replaced = fs::rename(&planted, &named.path);
        // Windows does not allow it, which is as good.
        assert_eq!(replaced.is_ok(), cfg!(unix));
        let out = read(&mut found, &named).unwrap();
        assert_eq!(out, [(0, ours()), (1, info(1)), (2, info(2))]);
    }

    /// An opening whose line is `length` long with its end.
    fn opening_of(length: usize) -> Record {
        let labelled = |label: String| {
            let mut record = ours();
            if let Record::SessionOpened { helper_label, .. } = &mut record {
                *helper_label = label;
            }
            record
        };
        let (_temp, directory) = logs();
        let (_writer, shortest) = log(&directory.join("x"), &[labelled(String::new())]);
        let shortest = usize::try_from(shortest.path.metadata().unwrap().len()).unwrap();
        labelled("x".repeat(length - shortest))
    }

    /// Whoever names the log can name one whose first line has no end.
    #[test]
    fn no_more_than_the_bound_is_read_for_the_first_line() {
        let (_temp, directory) = logs();
        for (over, taken) in [(0, true), (1, false)] {
            let record = opening_of(FIRST_LINE_READ + over);
            let (_writer, named) = log(&directory.join(format!("{over}")), &[record]);
            assert_eq!(both(&named).map(|log| log.is_some()), [taken, taken]);
        }
    }

    /// What was named before the damage is told, then the error that says what it is.
    #[test]
    fn damage_behind_the_last_named_record_shows_once_more_is_named() {
        let (_temp, directory) = logs();
        let (writer, named) = log(&directory.join(NAME), &[ours()]);
        drop(writer);
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&named.path)
            .unwrap();
        file.write_all(b"damaged\n").unwrap();
        let mut log = LogFile::open(&named, &OTHER).unwrap();
        assert_eq!(read(&mut log, &named).unwrap(), [(0, ours())]);
        let more = NamedLog {
            records: 2.try_into().unwrap(),
            ..named
        };
        let error = read(&mut log, &more).unwrap_err();
        let malformed = FollowError::Audit(AuditError::Malformed { line: 2 });
        assert_eq!(error.to_string(), malformed.to_string());
        assert!(read(&mut log, &more).is_err());
    }
}
