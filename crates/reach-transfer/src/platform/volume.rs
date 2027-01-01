//! Which volumes of Windows keep a folder from programs of a lower integrity level,
//! as plain data. The calls are in `windows/places.rs`; this is tested on every
//! system.

/// `DRIVE_FIXED`. What `GetDriveTypeW` gives is a plain number, and the name for this
/// one is behind a feature of `windows-sys` that nothing else here needs.
const DRIVE_FIXED: u32 = 3;

/// Whether labels, and what is held, count there: on a drive that Windows reports as
/// fixed, and with NTFS. `drive` is what `GetDriveTypeW` says of the drive with a
/// letter that the folder is on, if it is on one. A USB hard disk is reported as fixed
/// too (general knowledge, not tried), so this is not the same as built in.
///
/// A share is another computer's: whoever runs that can answer whatever they like.
/// Of any other file system it is not known here that it enforces labels, ReFS
/// included, so none is taken.
pub(super) fn keeps_lower_levels_out(drive: Option<u32>, file_system: &str) -> bool {
    drive == Some(DRIVE_FIXED) && file_system == "NTFS"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_fixed_drive_with_ntfs_keeps_lower_levels_out() {
        assert!(keeps_lower_levels_out(Some(DRIVE_FIXED), "NTFS"));
        // On no drive with a letter: a share, or a volume without one.
        assert!(!keeps_lower_levels_out(None, "NTFS"));
        // Unknown, no such root, removable, a share with a letter, CD, RAM disk.
        for drive in [0, 1, 2, 4, 5, 6] {
            assert!(!keeps_lower_levels_out(Some(drive), "NTFS"), "{drive}");
        }
        for file_system in ["", "ReFS", "FAT32", "exFAT", "NTFS2", "ntfs"] {
            let taken = keeps_lower_levels_out(Some(DRIVE_FIXED), file_system);
            assert!(!taken, "{file_system}");
        }
    }
}
