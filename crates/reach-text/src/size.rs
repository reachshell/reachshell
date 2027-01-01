//! Sizes as a person reads them.

/// A size in the largest unit it reaches, the decimal cut off: rounded up it
/// could read as 1024 of a unit. The form of every size this program shows.
#[must_use]
pub fn readable_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;
    let (unit, name) = match bytes {
        0..KIB => return format!("{bytes} B"),
        KIB..MIB => (KIB, "KiB"),
        _ => (MIB, "MiB"),
    };
    format!("{}.{} {name}", bytes / unit, bytes % unit * 10 / unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_is_cut_off_and_not_rounded() {
        for (bytes, shown) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.0 KiB"),
            (1024 * 1024 - 1, "1023.9 KiB"),
            (1024 * 1024, "1.0 MiB"),
            (3 * 1024 * 1024 / 2, "1.5 MiB"),
        ] {
            assert_eq!(readable_size(bytes), shown, "{bytes}");
        }
    }
}
