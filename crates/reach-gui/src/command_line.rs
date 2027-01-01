//! "Set up command line": the `reachshell` that came with the app, put where the
//! person's terminal finds it, and taken away again. Nothing here asks the person.
//! That is done, with the paths, before any of it is called.

use std::fs::File;
use std::io::{self, BufRead as _, BufReader};
use std::path::Path;

use reach_app::Removed;

use crate::platform;

/// Copies the program to its place. It is written beside that under another name and
/// renamed onto it when it is whole: so what was there is there until then, and a link
/// is replaced and not followed.
///
/// Only the content goes with it: not the mark of a download, nor rights or owner.
pub(crate) fn set_up(shipped: &Path, target: &Path) -> io::Result<()> {
    let mut from = program_at(shipped)?;
    if is_itself(shipped, target) {
        return Ok(());
    }
    let folder = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
    platform::create_private_dir(folder)?;
    // A new file, for this user alone, and gone again if anything fails.
    let mut copy = tempfile::Builder::new()
        .prefix(".reachshell-")
        .tempfile_in(folder)?;
    io::copy(&mut from, &mut copy)?;
    platform::make_program(copy.as_file())?;
    copy.as_file().sync_all()?;
    copy.persist(target)?;
    Ok(())
}

/// Removes what is at the target, if it is the program that came with the app or the
/// person has said so of whatever it is. Never more than one file: of a link, the link.
pub(crate) fn remove(shipped: &Path, target: &Path, although_other: bool) -> io::Result<Removed> {
    let there = match target.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Removed::Gone),
        there => there?,
    };
    if is_itself(shipped, target) {
        // There is no second one to go on with.
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if !although_other && !(there.is_file() && is_same(shipped, target)?) {
        return Ok(Removed::OtherContent);
    }
    std::fs::remove_file(target)?;
    Ok(Removed::Gone)
}

/// A regular file, or a link to one: how the app was installed is not its concern.
fn program_at(path: &Path) -> io::Result<File> {
    // Before it is opened, which would wait for the other end of a pipe.
    if !path.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    File::open(path)
}

/// Whether the two are one name in one folder: the app was unpacked there.
fn is_itself(shipped: &Path, target: &Path) -> bool {
    let place = |path: &Path| {
        let folder = path.parent()?.canonicalize().ok()?;
        Some(folder.join(path.file_name()?))
    };
    place(shipped).is_some_and(|one| place(target) == Some(one))
}

/// Whether the two files have the same content.
fn is_same(one: &Path, other: &Path) -> io::Result<bool> {
    let (one, other) = (program_at(one)?, program_at(other)?);
    if one.metadata()?.len() != other.metadata()?.len() {
        return Ok(false);
    }
    let (mut one, mut other) = (BufReader::new(one), BufReader::new(other));
    loop {
        let (left, right) = (one.fill_buf()?, other.fill_buf()?);
        let length = left.len().min(right.len());
        if length == 0 {
            return Ok(left.is_empty() && right.is_empty());
        }
        if left.get(..length) != right.get(..length) {
            return Ok(false);
        }
        one.consume(length);
        other.consume(length);
    }
}
