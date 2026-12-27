use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

/// A file created with these options is readable and writable by its owner only.
pub(crate) fn restrict(options: &mut OpenOptions) {
    options.mode(0o600);
}

/// Fails unless `path` still names the open `file`. Nothing keeps a Unix file
/// in its place: it can be removed or replaced while it is open, and what is
/// appended to it then is never found. A link at `path` is another file.
pub(crate) fn still_named(file: &File, path: &Path) -> io::Result<()> {
    let open = file.metadata()?;
    let named = fs::symlink_metadata(path)?;
    if open.dev() == named.dev() && open.ino() == named.ino() {
        Ok(())
    } else {
        Err(io::Error::other(
            "another file has the name of the audit log",
        ))
    }
}
