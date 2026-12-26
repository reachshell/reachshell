use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;

/// A file created with these options is readable and writable by its owner only.
pub(crate) fn owner_only(options: &mut OpenOptions) {
    options.mode(0o600);
}
