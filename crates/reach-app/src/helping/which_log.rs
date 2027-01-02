//! Which log on the disk is that of a session.
//!
//! The work view shows what is in it, so a log that someone else put there must not be
//! taken for it. A name and a time say nothing: any program of this user can give a file
//! both. What counts is what the session process itself reported, and what stands in the
//! first record of the log. If more than one log fits, if there are too many to look at, or
//! if one that can be the right one cannot be opened or does not show what it is, there is
//! none: a work view without rows misleads nobody.
//!
//! This is against mistakes and late files. A program of the same user can still have a log
//! of its own shown, for a whole session: threat 16 in the threat model says how.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use reach_audit::{FollowError, Following, Record, Side};

use super::helpers::{FoundLog, Wanted};
use super::{FIRST_LINE_READ, LOG_READ_AT_ONCE, LOGS_LOOKED_AT};

/// How the name of every log of the helper's side ends.
const HELPERS: &str = "-helper.jsonl";

/// The first record is looked for in steps of this many bytes: it takes one, and there can
/// be [`LOGS_LOOKED_AT`] logs.
const FIRST_LINE_STEP: usize = 4 * 1024;

/// Whether a log is the one that is wanted.
enum Fit {
    Yes,
    /// It is that of another session.
    No,
    /// It can be the one and does not show it, so that no other may be taken for it.
    InDoubt,
}

/// A log that was found, and is held open: another file that gets its name changes nothing.
pub struct LogFile {
    path: PathBuf,
    following: Following,
    /// What was read while it was looked at.
    early: Vec<(u64, Record)>,
}

impl LogFile {
    /// Nothing is checked yet but what [`Following::open`] does.
    fn open(path: PathBuf) -> Option<Self> {
        Some(Self {
            following: Following::open(&path).ok()?,
            path,
            early: Vec::new(),
        })
    }

    /// The first record, if its line ends within [`FIRST_LINE_READ`] bytes.
    fn first(&mut self) -> Option<&Record> {
        let mut left = FIRST_LINE_READ;
        while self.early.is_empty() && left > 0 {
            let step = left.min(FIRST_LINE_STEP);
            left = left.saturating_sub(step);
            match self.following.read_more(step, &mut self.early) {
                Ok(false) => {}
                // An error comes back at the next reading, after the records before it.
                Ok(true) | Err(_) => break,
            }
        }
        self.early.first().map(|(_, record)| record)
    }

    fn fits(&mut self, wanted: &Wanted) -> Fit {
        let Some(first) = self.first() else {
            return Fit::InDoubt;
        };
        let opening = match first {
            Record::SessionOpened {
                side: Side::Helper,
                session_id,
                host_key,
                verification_code,
                ..
            } => Some((session_id, host_key, verification_code.as_bytes())),
            _ => None,
        };
        match wanted {
            // It has the name of this session's log. With another opening it is that log
            // all the same, altered, or a file that was put there.
            Wanted::OfThisRun {
                session_id,
                host_key,
                code,
                ..
            } => match opening {
                Some(its) if its == (session_id, host_key, &code[..]) => Fit::Yes,
                _ => Fit::InDoubt,
            },
            Wanted::Other { code } => match opening {
                // One that is closed is not of a session that runs, unless somebody else
                // closed it.
                Some((.., its_code)) if its_code == code => match self.following.ends_closed() {
                    Ok(false) => Fit::Yes,
                    Ok(true) | Err(_) => Fit::InDoubt,
                },
                _ => Fit::No,
            },
        }
    }

    /// As [`Helpers::read_log`](super::Helpers::read_log).
    pub(crate) fn read(&mut self, out: &mut Vec<(u64, Record)>) -> Result<bool, FollowError> {
        let at_most = if self.early.is_empty() {
            LOG_READ_AT_ONCE
        } else {
            LOG_READ_AT_ONCE.saturating_sub(FIRST_LINE_READ)
        };
        out.append(&mut self.early);
        self.following.read_more(at_most, out)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

/// The names in `directory` of the logs of the helper's side, of the session whose ID
/// begins with `id8` if that is given, and every other that a file system may take for such
/// a name: under one of those the writer of a log still finds it. At most one more than [`LOGS_LOOKED_AT`], which
/// says that there are too many. None of a directory that is not there yet.
///
/// # Errors
///
/// The directory cannot be read to its end. What is missing then could pass for new later.
pub(crate) fn names(directory: &Path, id8: Option<&str>) -> io::Result<Vec<OsString>> {
    let end = match id8 {
        Some(id8) => format!("-{id8}{HELPERS}"),
        None => HELPERS.to_owned(),
    };
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    entries
        .map(|entry| Ok(entry?.file_name()))
        .filter(|name| name.as_ref().map_or(true, |name| can_end_with(name, &end)))
        .take(LOGS_LOOKED_AT.saturating_add(1))
        .collect()
}

/// Whether a file system can take `name` for one that ends with `end`, which is ASCII. Some
/// make no difference between letters of either case, and each has rules of its own for which
/// other characters are the same; so a name with any of those counts.
fn can_end_with(name: &OsStr, end: &str) -> bool {
    let name = name.as_encoded_bytes();
    let its_end = name.len().checked_sub(end.len());
    !name.is_ascii()
        || its_end
            .and_then(|start| name.get(start..))
            .is_some_and(|its_end| its_end.eq_ignore_ascii_case(end.as_bytes()))
}

/// The first characters of a session ID, as the name of its log has them.
fn id8(session_id: &str) -> Option<&str> {
    session_id.get(..8)
}

/// Looks once in `directory` for the log that is wanted.
pub(crate) fn find(directory: &Path, wanted: &Wanted) -> FoundLog<LogFile> {
    let (names, there_before) = match wanted {
        Wanted::OfThisRun {
            session_id,
            there_before,
            ..
        } => {
            let Some(id8) = id8(session_id) else {
                return FoundLog::None;
            };
            (names(directory, Some(id8)), &there_before[..])
        }
        Wanted::Other { .. } => (names(directory, None), &[][..]),
    };
    let Ok(names) = names else {
        return FoundLog::None;
    };
    // Of a longer list the rest is missing, and which that is nobody knows.
    if names.len() > LOGS_LOOKED_AT || there_before.len() > LOGS_LOOKED_AT {
        return FoundLog::None;
    }
    let mut found = None;
    for name in names {
        // A name from before the code can have been given up since and be the real log's
        // now, whatever stands in it.
        if there_before.contains(&name) {
            return FoundLog::None;
        }
        // The real log can be kept from being read while its writer goes on.
        let Some(mut log) = LogFile::open(directory.join(name)) else {
            return FoundLog::None;
        };
        match log.fits(wanted) {
            Fit::Yes if found.replace(log).is_some() => return FoundLog::Several,
            Fit::Yes | Fit::No => {}
            Fit::InDoubt => return FoundLog::None,
        }
    }
    found.map_or(FoundLog::None, FoundLog::One)
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use reach_audit::AuditWriter;
    use tempfile::TempDir;

    use super::*;

    const ID: &str = "3fa9c1d2000102030405060708090a0b";
    /// Of another session with the same 8 characters.
    const TWIN: &str = "3fa9c1d2ffffffffffffffffffffffff";
    const KEY: &str = "a made-up fingerprint";
    const CODE: [u8; 6] = *b"483921";
    const NAME: &str = "20270102T101112Z-3fa9c1d2-helper.jsonl";
    const LATER: &str = "20270102T101113Z-3fa9c1d2-helper.jsonl";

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

    fn write(directory: &Path, name: &str, records: &[Record]) -> PathBuf {
        let path = directory.join(name);
        let mut writer = AuditWriter::create(&path).unwrap();
        for (time, record) in (0..).zip(records) {
            writer.append(time, record).unwrap();
        }
        path
    }

    fn of_this_run(there_before: Vec<OsString>) -> Wanted {
        Wanted::OfThisRun {
            session_id: ID.into(),
            host_key: KEY.into(),
            code: CODE,
            there_before,
        }
    }

    const OTHER: Wanted = Wanted::Other { code: CODE };

    /// What could not be listed may hold one that would pass for new afterwards.
    #[test]
    fn a_directory_that_cannot_be_read_is_not_an_empty_one() {
        let (_temp, directory) = logs();
        assert!(names(&directory, None).unwrap().is_empty());
        assert!(names(&directory.join("x"), None).unwrap().is_empty());
        let file = write(&directory, "file", &[ours()]);
        // What Windows says of it was not seen.
        if cfg!(unix) {
            assert!(names(&file, None).is_err());
        }
        assert_eq!(both(&file), [Err("none"), Err("none")]);
    }

    /// The name of the one that was found.
    fn found(directory: &Path, wanted: &Wanted) -> Result<String, &'static str> {
        match find(directory, wanted) {
            FoundLog::One(log) => {
                let name = log.path().strip_prefix(directory).unwrap();
                Ok(name.to_str().unwrap().to_owned())
            }
            FoundLog::None => Err("none"),
            FoundLog::Several => Err("several"),
        }
    }

    /// What either look finds.
    fn both(directory: &Path) -> [Result<String, &'static str>; 2] {
        [of_this_run(Vec::new()), OTHER].map(|wanted| found(directory, &wanted))
    }

    #[test]
    fn the_log_of_a_session_is_found_and_read_from_its_beginning() {
        let (_temp, directory) = logs();
        assert_eq!(both(&directory), [Err("none"), Err("none")]);
        let records = [ours(), info(1), info(2)];
        write(&directory, NAME, &records);
        for wanted in [of_this_run(Vec::new()), OTHER] {
            let FoundLog::One(mut log) = find(&directory, &wanted) else {
                panic!("it is there");
            };
            let mut out = Vec::new();
            while !log.read(&mut out).unwrap() {}
            let read: Vec<_> = out.iter().map(|(_, record)| record.clone()).collect();
            assert_eq!(read, records);
            assert!(log.read(&mut out).unwrap());
            assert_eq!(out.len(), 3, "told twice");
        }
    }

    /// The first 8 characters of the ID are in the invite, which others may have seen, and
    /// a program of this user can have put a log there long before. While anything stands
    /// under such a name nobody knows what it is, so then no later one is taken either.
    #[test]
    fn a_log_that_was_there_before_the_code_is_not_this_sessions() {
        let (_temp, directory) = logs();
        write(&directory, NAME, &[ours()]);
        let before = names(&directory, Some("3fa9c1d2")).unwrap();
        assert_eq!(before, [NAME]);
        assert_eq!(found(&directory, &of_this_run(before.clone())), Err("none"));
        write(&directory, LATER, &[ours()]);
        assert_eq!(found(&directory, &of_this_run(before.clone())), Err("none"));
        fs::remove_file(directory.join(NAME)).unwrap();
        assert_eq!(
            found(&directory, &of_this_run(before)),
            Ok(LATER.to_owned())
        );
    }

    /// A writer of the real log under `name`, which has its first record.
    fn real(directory: &Path, name: &str) -> AuditWriter {
        let mut writer = AuditWriter::create(&directory.join(name)).unwrap();
        writer.append(0, &ours()).unwrap();
        writer
    }

    /// The names of the seconds to come are made, noted and removed, and the real log gets
    /// one of them. What it holds then does not matter: it is not passed over.
    #[test]
    fn a_log_that_got_a_name_noted_before_it_is_not_passed_over_for_a_planted_one() {
        for altered in [false, true] {
            let (_temp, directory) = logs();
            fs::write(directory.join(NAME), "").unwrap();
            let before = names(&directory, Some("3fa9c1d2")).unwrap();
            fs::remove_file(directory.join(NAME)).unwrap();
            let mut writer = real(&directory, NAME);
            write(&directory, LATER, &[ours()]);
            if altered && !other_code(&directory.join(NAME)) {
                continue;
            }
            assert_eq!(found(&directory, &of_this_run(before)), Err("none"));
            writer.append(1, &info(1)).expect("it notices nothing");
        }
    }

    /// Gives the code in a log that is being written another digit, in place. False where
    /// the writer keeps everybody from it, which is Windows.
    fn other_code(log: &Path) -> bool {
        let good = fs::read_to_string(log).unwrap();
        let other = good.replace("483921", "483922");
        assert_eq!(other.len(), good.len());
        let opened = fs::OpenOptions::new().write(true).open(log);
        if cfg!(windows) {
            assert!(opened.is_err());
            return false;
        }
        opened.unwrap().write_all(other.as_bytes()).unwrap();
        true
    }

    /// The writer compares only the length and the file. For a session that was found
    /// running such a log looks like that of another one, and the planted one is taken:
    /// threat 16 says so.
    #[test]
    fn a_real_log_altered_in_place_leaves_a_session_of_this_run_without_one() {
        let (_temp, directory) = logs();
        let mut writer = real(&directory, NAME);
        write(&directory, LATER, &[ours()]);
        if !other_code(&directory.join(NAME)) {
            return;
        }
        assert_eq!(both(&directory), [Err("none"), Ok(LATER.to_owned())]);
        writer.append(1, &info(1)).expect("it notices nothing");
    }

    #[cfg(unix)]
    #[test]
    fn a_real_log_that_may_not_be_opened_is_not_passed_over_for_a_planted_one() {
        use std::os::unix::fs::PermissionsExt as _;
        let (_temp, directory) = logs();
        let mut writer = real(&directory, NAME);
        write(&directory, LATER, &[ours()]);
        let path = directory.join(NAME);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(&path).is_ok() {
            eprintln!("skipped: root opens it all the same");
            return;
        }
        assert_eq!(both(&directory), [Err("none"), Err("none")]);
        writer.append(1, &info(1)).expect("it notices nothing");
    }

    /// Whoever opens a file there can keep others from reading it.
    #[cfg(windows)]
    #[test]
    fn a_real_log_that_is_held_from_readers_is_not_passed_over_for_a_planted_one() {
        use std::os::windows::fs::OpenOptionsExt as _;
        /// `FILE_SHARE_WRITE`: what the writer has to be allowed, and nothing else.
        const SHARE_WRITE: u32 = 2;
        let (_temp, directory) = logs();
        let mut writer = real(&directory, NAME);
        write(&directory, LATER, &[ours()]);
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_WRITE)
            .open(directory.join(NAME))
            .unwrap();
        assert!(fs::File::open(directory.join(NAME)).is_err());
        assert_eq!(both(&directory), [Err("none"), Err("none")]);
        writer.append(1, &info(1)).expect("it notices nothing");
        drop(held);
        assert_eq!(both(&directory), [Err("several"), Err("several")]);
    }

    /// On Unix anyone who may write a log can add this to the real one.
    #[test]
    fn a_real_log_with_a_closing_record_added_is_not_passed_over_for_a_planted_one() {
        let (_temp, directory) = logs();
        write(&directory, NAME, &[ours(), closed()]);
        write(&directory, LATER, &[ours()]);
        assert_eq!(both(&directory), [Err("several"), Err("none")]);
    }

    /// A file with a good name is nothing by that, and a newer one not better than an older
    /// one. What has no first record could be the log that is looked for, damaged: then
    /// none is taken.
    #[test]
    fn a_name_and_a_time_alone_make_no_match() {
        for planted in ["planted\n", "", "{"] {
            let (_temp, directory) = logs();
            fs::write(directory.join(LATER), planted).unwrap();
            assert_eq!(both(&directory), [Err("none"), Err("none")]);
            write(&directory, NAME, &[ours()]);
            assert_eq!(both(&directory), [Err("none"), Err("none")]);
        }
    }

    /// And neither is a good log without the name.
    #[test]
    fn a_log_named_otherwise_is_not_looked_at() {
        let (_temp, directory) = logs();
        for name in [
            "20270102T101112Z-3fa9c1d2-host.jsonl",
            "20270102T101112Z-3fa9c1d2-helper.jsonl.bak",
            "helper.jsonl",
        ] {
            write(&directory, name, &[ours()]);
        }
        assert_eq!(both(&directory), [Err("none"), Err("none")]);
        // By the ID where that is known.
        let other = "20270102T101112Z-00000000-helper.jsonl";
        write(&directory, other, &[ours()]);
        assert_eq!(both(&directory), [Err("none"), Ok(other.to_owned())]);
    }

    /// A file system can take two names for one: that of macOS usually does so for letters of
    /// either case and for some others. The writer of a log asks it for the name that it gave,
    /// and finds the log under each of these. They are looked at as names, so that it does
    /// not matter what the file system of this test does.
    #[test]
    fn a_name_that_can_stand_for_that_of_a_log_is_one() {
        let (_temp, directory) = logs();
        for (name, this_run, other) in [
            (NAME, true, true),
            ("20270102T101112Z-3fa9c1d2-HELPER.jsonl", true, true),
            ("20270102T101112Z-3fa9c1d2-helper.JsonL", true, true),
            ("20270102t101112z-3FA9C1D2-helper.jsonl", true, true),
            // U+017F is an `s`, U+212A a `k`, and a letter can have its mark apart.
            ("20270102T101112Z-3fa9c1d2-helper.j\u{17f}onl", true, true),
            ("\u{212a}", true, true),
            ("e\u{301}", true, true),
            ("20270102T101112Z-00000000-HELPER.jsonl", false, true),
            ("20270102T101112Z-3fa9c1d2-HOST.jsonl", false, false),
            ("20270102T101112Z-3fa9c1d2-helper.jsonl.bak", false, false),
            ("-helper.jsonl", false, true),
            ("x", false, false),
        ] {
            let path = directory.join(name);
            fs::write(&path, "").unwrap();
            let listed = [Some("3fa9c1d2"), None].map(|id8| names(&directory, id8).unwrap().len());
            let told = [usize::from(this_run), usize::from(other)];
            assert_eq!(listed, told, "{name}");
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn a_real_log_renamed_to_a_name_that_can_stand_for_its_own_is_not_passed_over() {
        for renamed in [
            "20270102T101112Z-3fa9c1d2-HELPER.jsonl",
            "20270102T101112Z-3FA9C1D2-helper.jsonl",
            "20270102T101112Z-3fa9c1d2-helper.j\u{17f}onl",
        ] {
            let (_temp, directory) = logs();
            write(&directory, renamed, &[ours()]);
            write(&directory, LATER, &[ours()]);
            assert_eq!(
                both(&directory),
                [Err("several"), Err("several")],
                "{renamed}"
            );
        }
    }

    /// Nothing says which of them the session process wrote.
    #[test]
    fn two_new_matches_show_none() {
        let (_temp, directory) = logs();
        write(&directory, NAME, &[ours()]);
        write(&directory, LATER, &[ours(), info(1)]);
        assert_eq!(both(&directory), [Err("several"), Err("several")]);
    }

    #[test]
    fn a_log_of_the_hosts_side_or_with_another_code_or_key_does_not_match() {
        for (what, record, other) in [
            ("side", opening(Side::Host, ID, KEY, "483921"), false),
            ("code", opening(Side::Helper, ID, KEY, "483922"), false),
            ("no code", opening(Side::Helper, ID, KEY, ""), false),
            // Of a session of another run the app knows neither.
            ("key", opening(Side::Helper, ID, "another", "483921"), true),
            ("session", opening(Side::Helper, TWIN, KEY, "483921"), true),
        ] {
            let (_temp, directory) = logs();
            write(&directory, NAME, &[record]);
            let other = other.then(|| NAME.to_owned()).ok_or("none");
            assert_eq!(both(&directory), [Err("none"), other], "{what}");
        }
    }

    /// Two sessions whose IDs begin alike are one chance in four thousand million. So a log
    /// with the 8 characters of this one and another opening is rather its own, altered.
    #[test]
    fn a_log_with_the_name_of_this_session_and_another_opening_leaves_none() {
        let (_temp, directory) = logs();
        let twin = opening(Side::Helper, TWIN, KEY, "483922");
        write(&directory, NAME, &[twin]);
        write(&directory, LATER, &[ours()]);
        // Of a session of another run nothing says what its log is called.
        assert_eq!(both(&directory), [Err("none"), Ok(LATER.to_owned())]);
    }

    /// The opening that comes later counts for nothing, and neither do lines that are none.
    #[test]
    fn a_log_that_does_not_begin_with_an_opening_does_not_match() {
        let (_temp, directory) = logs();
        write(&directory, NAME, &[info(1), ours()]);
        let good = fs::read(write(&directory, "good", &[ours()])).unwrap();
        fs::write(directory.join(LATER), [b"\n", &good[..]].concat()).unwrap();
        assert_eq!(both(&directory), [Err("none"), Err("none")]);
    }

    /// A session can end at once after its approval, so that of this run may be closed.
    #[test]
    fn for_another_session_a_closed_log_does_not_match() {
        let (_temp, directory) = logs();
        write(&directory, NAME, &[ours(), closed()]);
        assert_eq!(both(&directory), [Ok(NAME.to_owned()), Err("none")]);
    }

    /// That a log is not closed, which one can have from a process that was killed, or is,
    /// which anyone can write, vouches for none: beside the real one there is then none.
    #[test]
    fn a_closing_record_vouches_for_no_log() {
        for (planted, told) in [
            (&[ours(), closed()][..], [Err("several"), Err("none")]),
            (&[ours()][..], [Err("several"), Err("several")]),
        ] {
            let (_temp, directory) = logs();
            write(&directory, NAME, &[ours()]);
            write(&directory, LATER, planted);
            assert_eq!(both(&directory), told);
        }
        // And it makes up for nothing that does not fit.
        let (_temp, directory) = logs();
        let twin = opening(Side::Helper, TWIN, KEY, "483922");
        write(&directory, NAME, &[twin, closed()]);
        assert_eq!(both(&directory), [Err("none"), Err("none")]);
    }

    #[test]
    fn a_log_that_is_replaced_after_it_was_found_stays_the_one_that_is_read() {
        let (_temp, directory) = logs();
        let path = write(&directory, NAME, &[ours(), info(1)]);
        let planted = write(&directory, "planted", &[ours(), info(7), info(8)]);
        let FoundLog::One(mut log) = find(&directory, &of_this_run(Vec::new())) else {
            panic!("it is there");
        };
        let replaced = fs::rename(planted, &path);
        // Windows may not allow it, which is as good.
        if cfg!(unix) {
            replaced.unwrap();
        }
        let mut out = Vec::new();
        assert!(log.read(&mut out).unwrap());
        assert_eq!(out, [(0, ours()), (1, info(1))]);
    }

    #[test]
    fn a_link_or_a_directory_is_no_log() {
        let (temp, directory) = logs();
        fs::create_dir(directory.join(NAME)).unwrap();
        let elsewhere = temp.path().join("elsewhere");
        reach_audit::prepare_directory(&elsewhere).unwrap();
        let target = write(&elsewhere, "log", &[ours()]);
        let link = directory.join(LATER);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        // It takes a right there that not every account has.
        #[cfg(windows)]
        if std::os::windows::fs::symlink_file(&target, &link).is_err() {
            eprintln!("only the directory: this account may not make a link");
        }
        let named = names(&directory, None).unwrap();
        assert_eq!(named.len(), 1 + usize::from(link.exists()));
        assert_eq!(both(&directory), [Err("none"), Err("none")]);
    }

    /// Nobody writes to it, and it must not be waited for.
    #[cfg(unix)]
    #[test]
    fn a_pipe_that_is_named_like_a_log_is_not_waited_for() {
        let (_temp, directory) = logs();
        let made = std::process::Command::new("mkfifo")
            .arg(directory.join(NAME))
            .status();
        assert!(made.unwrap().success());
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || tell.send(both(&directory)));
        let patience = std::time::Duration::from_secs(60);
        let found = told.recv_timeout(patience).expect("it waits");
        assert_eq!(found, [Err("none"), Err("none")]);
    }

    #[test]
    fn more_logs_than_the_bound_show_none() {
        let (_temp, directory) = logs();
        let other = opening(Side::Helper, TWIN, KEY, "483922");
        let other = fs::read(write(&directory, "other", &[other])).unwrap();
        write(&directory, NAME, &[ours()]);
        for number in 1..LOGS_LOOKED_AT {
            let name = format!("{number}-00000000-helper.jsonl");
            fs::write(directory.join(name), &other).unwrap();
        }
        // What is no log of this side counts for nothing.
        fs::write(directory.join("x-3fa9c1d2-host.jsonl"), "").unwrap();
        assert_eq!(found(&directory, &OTHER), Ok(NAME.to_owned()));
        fs::write(directory.join("x-00000000-helper.jsonl"), &other).unwrap();
        assert_eq!(found(&directory, &OTHER), Err("none"));
    }

    /// A list of what was there before that was cut lacks some of it.
    #[test]
    fn with_too_many_logs_before_it_none_is_this_sessions() {
        let (_temp, directory) = logs();
        write(&directory, NAME, &[ours()]);
        let mut before = vec![OsString::from("x"); LOGS_LOOKED_AT];
        let wanted = of_this_run(before.clone());
        assert_eq!(found(&directory, &wanted), Ok(NAME.to_owned()));
        before.push("x".into());
        assert_eq!(found(&directory, &of_this_run(before)), Err("none"));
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
        let shortest = write(&directory, "x", &[labelled(String::new())]);
        let shortest = usize::try_from(shortest.metadata().unwrap().len()).unwrap();
        labelled("x".repeat(length - shortest))
    }

    #[test]
    fn a_first_line_longer_than_its_bound_does_not_match_and_is_not_read_to_its_end() {
        let (_temp, directory) = logs();
        let path = write(&directory, NAME, &[opening_of(FIRST_LINE_READ)]);
        let ours = || Ok(NAME.to_owned());
        assert_eq!(both(&directory), [ours(), ours()]);
        fs::remove_file(&path).unwrap();

        let over = 1000;
        write(&directory, NAME, &[opening_of(FIRST_LINE_READ + over)]);
        assert_eq!(both(&directory), [Err("none"), Err("none")]);
        // What is left of the line says how much of it was read.
        let mut log = LogFile::open(path).unwrap();
        assert!(log.first().is_none());
        let mut out = Vec::new();
        assert!(!log.following.read_more(over - 1, &mut out).unwrap());
        assert!(out.is_empty());
        assert!(log.following.read_more(1, &mut out).unwrap());
        assert_eq!(out.len(), 1);
    }

    /// What came before the damage is told, then the error.
    #[test]
    fn damage_behind_the_first_line_shows_when_the_log_is_read() {
        let (_temp, directory) = logs();
        let path = write(&directory, NAME, &[ours()]);
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(b"damaged\n").unwrap();
        let FoundLog::One(mut log) = find(&directory, &of_this_run(Vec::new())) else {
            panic!("it begins well");
        };
        let mut out = Vec::new();
        assert!(log.read(&mut out).is_err());
        assert_eq!(out, [(0, ours())]);
        assert!(log.read(&mut out).is_err());
        assert_eq!(out.len(), 1);
    }
}
