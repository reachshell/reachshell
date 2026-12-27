use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

/// `FILE_SHARE_READ` of the Windows API: others may open the file to read it,
/// and for nothing else.
const SHARE_READ: u32 = 0x0000_0001;

/// A new file inherits the access list of its directory, which is not set here.
/// While it is open nobody can remove it, rename it or open it to write; the
/// standard library would allow all three.
pub(crate) fn restrict(options: &mut OpenOptions) {
    options.share_mode(SHARE_READ);
}

/// The name cannot be taken from an open log: see [`restrict`].
pub(crate) fn still_named(_file: &File, _path: &Path) -> io::Result<()> {
    Ok(())
}
