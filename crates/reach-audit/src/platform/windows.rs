use std::fs::OpenOptions;

/// Nothing to set: a new file inherits the access list of its directory.
pub(crate) fn owner_only(_options: &mut OpenOptions) {}
