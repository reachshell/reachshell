//! What differs between operating systems.

#[cfg(any(windows, test))]
use std::io;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{
    Listener, Place, create_private_dir, machine_name, open_own_file, open_to_others, user_name,
};

/// Whether a named pipe owned by `owner` was made by somebody the process of
/// `user` may trust: that user and nobody else. A session process names the user
/// as the owner of its pipe also where the system would make it the
/// Administrators group, so an elevated process needs no exception.
#[cfg(any(windows, test))]
fn pipe_owner_is_trusted(owner: &str, user: &str) -> bool {
    owner == user
}

/// `SYSTEM_MANDATORY_LABEL_NO_WRITE_UP`: who has a lower level may not write.
#[cfg(any(windows, test))]
const NO_WRITE_UP: u32 = 0x1;

/// The integrity label of a pipe.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Label {
    /// The last number of `S-1-16-…`: 8192 is Medium, 12288 High.
    level: u32,
    /// What it keeps from lower levels.
    mask: u32,
}

/// The security descriptor of the pipe of a session process that runs as `sid`
/// with the integrity level `level`.
///
/// The user owns it, also where the system would make the Administrators the
/// owner of what an elevated process creates. A protected list with one entry:
/// everything, for this user. The access list cannot tell the elevated programs
/// of a user from the others; the label does. It keeps lower levels from writing,
/// which every request needs, and not from reading: that would also keep them
/// from the owner and the label, by which a client learns why it was refused.
#[cfg(any(windows, test))]
fn pipe_descriptor(sid: &str, level: u32) -> String {
    format!("O:{sid}D:P(A;;GA;;;{sid})S:(ML;;NW;;;S-1-16-{level})")
}

/// `SYSTEM_MANDATORY_LABEL_ACE_TYPE`.
#[cfg(any(windows, test))]
const LABEL_ENTRY: u8 = 17;
/// `INHERIT_ONLY_ACE`: the entry is only handed down.
#[cfg(any(windows, test))]
const INHERIT_ONLY: u8 = 0x8;
/// `SID_REVISION`, the only one there is.
#[cfg(any(windows, test))]
const SID_REVISION: u8 = 1;
/// `SID_MAX_SUB_AUTHORITIES`.
#[cfg(any(windows, test))]
const SID_MAX_NUMBERS: u8 = 15;

/// What of `memory`, which begins at the address `start`, lies from the address
/// `at` on; `None` if `at` is outside.
#[cfg(any(windows, test))]
fn from_address(memory: &[u8], start: usize, at: usize) -> Option<&[u8]> {
    memory.get(at.checked_sub(start)?..)
}

/// The last number of the SID that `memory` begins with, which in one of an
/// integrity level is the level. Nothing outside `memory` belongs to it.
#[cfg(any(windows, test))]
fn last_number_of(memory: &[u8]) -> io::Result<u32> {
    let malformed = || io::Error::other("the SID of an integrity level is malformed");
    // The revision, how many numbers there are, and six bytes of authority.
    let (&[revision, count, ..], numbers) =
        memory.split_first_chunk::<8>().ok_or_else(malformed)?;
    if revision != SID_REVISION || count > SID_MAX_NUMBERS {
        return Err(malformed());
    }
    let (numbers, _) = numbers.as_chunks::<4>();
    let last = usize::from(count).checked_sub(1).ok_or_else(malformed)?;
    let last = numbers.get(last).ok_or_else(malformed)?;
    Ok(u32::from_le_bytes(*last))
}

/// The label in the entry of an access list that `rest` begins with; `rest` goes
/// on to the end of the list. `None` for an entry that is no label of the object
/// itself, and an error for one that does not hold what it says.
#[cfg(any(windows, test))]
fn label_in_entry(rest: &[u8]) -> io::Result<Option<Label>> {
    let malformed = || io::Error::other("an entry of the pipe's access list is malformed");
    let &[kind, flags, low, high] = rest.first_chunk::<4>().ok_or_else(malformed)?;
    // The size counts these four bytes too.
    let size = usize::from(u16::from_le_bytes([low, high]));
    let body = rest.get(4..size).ok_or_else(malformed)?;
    // An entry that is only handed down says nothing of the object itself.
    if kind != LABEL_ENTRY || flags & INHERIT_ONLY != 0 {
        return Ok(None);
    }
    let (mask, sid) = body.split_first_chunk::<4>().ok_or_else(malformed)?;
    Ok(Some(Label {
        level: last_number_of(sid)?,
        mask: u32::from_le_bytes(*mask),
    }))
}

/// The label of an object, of all those in its list that apply to it. Windows
/// gave back one at most when it was tried, the one it goes by. If it ever gives
/// back more, which of them counts is not for this program to guess.
#[cfg(any(windows, test))]
fn only_label(labels: &[Label]) -> Option<Label> {
    match labels {
        [only] => Some(*only),
        _ => None,
    }
}

/// Whether the label read back from a pipe keeps out every level below `own`,
/// and names no other level than that.
#[cfg(any(windows, test))]
fn label_is_own(label: Option<Label>, own: u32) -> bool {
    label.is_some_and(|label| label.level == own && label.mask & NO_WRITE_UP != 0)
}

/// Whether a pipe this process was refused is that of a session process of the
/// same `user` with a higher level than `own`. Without a label it is not.
#[cfg(any(windows, test))]
fn pipe_is_elevated(owner: &str, user: &str, label: Option<Label>, own: u32) -> bool {
    pipe_owner_is_trusted(owner, user) && label.is_some_and(|label| label.level > own)
}

#[cfg(windows)]
// The one module with `unsafe`: the owner and the label of a pipe, the integrity
// level of this process and the closing of a pipe have no safe route.
#[allow(unsafe_code)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{
    Listener, Place, create_private_dir, machine_name, open_own_file, open_to_others, user_name,
};

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "S-1-5-21-1-2-3-1001";
    const OTHER: &str = "S-1-5-21-1-2-3-1002";
    const ADMINISTRATORS: &str = "S-1-5-32-544";
    const MEDIUM: u32 = 8192;
    const HIGH: u32 = 12288;

    fn label(level: u32) -> Option<Label> {
        Some(Label {
            level,
            mask: NO_WRITE_UP,
        })
    }

    #[test]
    fn a_pipe_is_trusted_by_its_owner() {
        for (owner, trusted) in [
            (USER, true),
            (OTHER, false),
            // What an elevated process creates belongs to this group if nobody
            // says otherwise; a session process does.
            (ADMINISTRATORS, false),
            ("", false),
        ] {
            assert_eq!(pipe_owner_is_trusted(owner, USER), trusted, "{owner}");
        }
    }

    #[test]
    fn invariant_10_the_pipe_is_labelled_with_the_level_of_its_process() {
        assert_eq!(
            pipe_descriptor(USER, HIGH),
            "O:S-1-5-21-1-2-3-1001D:P(A;;GA;;;S-1-5-21-1-2-3-1001)S:(ML;;NW;;;S-1-16-12288)"
        );
        assert!(pipe_descriptor(USER, MEDIUM).ends_with("S:(ML;;NW;;;S-1-16-8192)"));
    }

    #[test]
    fn invariant_10_only_the_own_level_read_back_is_served() {
        for (label, served) in [
            (label(HIGH), true),
            (label(MEDIUM), false),
            (label(HIGH + 1), false),
            (None, false),
            // Keeps nobody from writing.
            (
                Some(Label {
                    level: HIGH,
                    mask: 0x2,
                }),
                false,
            ),
            // More than asked for.
            (
                Some(Label {
                    level: HIGH,
                    mask: 0x7,
                }),
                true,
            ),
        ] {
            assert_eq!(label_is_own(label, HIGH), served, "{label:?}");
        }
    }

    /// A SID with these numbers, of the authority of integrity levels.
    fn sid(numbers: &[u32]) -> Vec<u8> {
        let mut sid = vec![1, u8::try_from(numbers.len()).unwrap(), 0, 0, 0, 0, 0, 16];
        sid.extend(numbers.iter().flat_map(|number| number.to_le_bytes()));
        sid
    }

    /// An entry of an access list with the size that it has.
    fn entry(kind: u8, flags: u8, sid: &[u8]) -> Vec<u8> {
        let size = u16::try_from(8 + sid.len()).unwrap().to_le_bytes();
        let mut entry = vec![kind, flags, size[0], size[1]];
        entry.extend(NO_WRITE_UP.to_le_bytes());
        entry.extend(sid);
        entry
    }

    #[test]
    fn the_last_number_of_a_sid_is_read_from_inside_it() {
        assert_eq!(last_number_of(&sid(&[HIGH])).unwrap(), HIGH);
        assert_eq!(last_number_of(&sid(&[21, 7, 1001])).unwrap(), 1001);
        assert_eq!(last_number_of(&sid(&[1; 15])).unwrap(), 1);
        // What follows it is not a part of it.
        let mut longer = sid(&[HIGH]);
        longer.extend([0xff; 5]);
        assert_eq!(last_number_of(&longer).unwrap(), HIGH);
    }

    #[test]
    fn a_sid_that_does_not_hold_its_numbers_is_an_error() {
        let whole = sid(&[21, HIGH]);
        for length in 0..whole.len() {
            let cut = &whole[..length];
            assert!(last_number_of(cut).is_err(), "{length} bytes");
        }
        let mut other_revision = sid(&[HIGH]);
        other_revision[0] = 2;
        for (case, sid) in [
            ("no number", sid(&[])),
            ("more numbers than a SID may have", sid(&[HIGH; 16])),
            ("another revision", other_revision),
        ] {
            assert!(last_number_of(&sid).is_err(), "{case}");
        }
    }

    #[test]
    fn invariant_10_a_label_is_read_from_its_entry() {
        let high = entry(LABEL_ENTRY, 0, &sid(&[HIGH]));
        assert_eq!(label_in_entry(&high).unwrap(), label(HIGH));
        // The next entry of the list is not looked at.
        let mut two = high;
        two.extend(entry(LABEL_ENTRY, 0, &sid(&[MEDIUM])));
        assert_eq!(label_in_entry(&two).unwrap(), label(HIGH));
        // Handed down with the object, and to it.
        let kept = entry(LABEL_ENTRY, 0x3, &sid(&[HIGH]));
        assert_eq!(label_in_entry(&kept).unwrap(), label(HIGH));
        for (kind, flags) in [(LABEL_ENTRY, INHERIT_ONLY), (0, 0), (2, 0)] {
            let other = entry(kind, flags, &sid(&[HIGH]));
            assert_eq!(label_in_entry(&other).unwrap(), None, "{kind} {flags}");
        }
    }

    #[test]
    fn invariant_10_an_entry_that_does_not_hold_its_label_is_an_error() {
        let sized = |size: u16, mut entry: Vec<u8>| {
            entry[2..4].copy_from_slice(&size.to_le_bytes());
            // More of the list, where nothing of this entry may be read.
            entry.extend([1; 64]);
            entry
        };
        let high = || entry(LABEL_ENTRY, 0, &sid(&[HIGH]));
        // A label with the smallest SID has 20 bytes.
        assert_eq!(label_in_entry(&sized(20, high())).unwrap(), label(HIGH));
        for size in 0..20 {
            assert!(label_in_entry(&sized(size, high())).is_err(), "{size}");
        }
        // The SID says that it has two numbers, and the entry ends after one.
        let mut claims = high();
        claims[9] = 2;
        assert!(label_in_entry(&sized(20, claims)).is_err());
        // The entry says that it goes on after the end of the list.
        let mut over = high();
        over[2] = 24;
        assert!(label_in_entry(&over).is_err());
        // Nor is an entry of another kind passed over that has no end.
        assert!(label_in_entry(&sized(3, entry(0, 0, &sid(&[HIGH])))).is_err());
        assert!(label_in_entry(&[]).is_err());
    }

    #[test]
    fn an_address_outside_of_the_memory_leads_nowhere() {
        let memory = [1, 2, 3];
        assert_eq!(from_address(&memory, 100, 100), Some(&memory[..]));
        assert_eq!(from_address(&memory, 100, 102), Some(&[3][..]));
        for at in [0, 99, 104, usize::MAX] {
            assert_eq!(from_address(&memory, 100, at), None, "{at}");
        }
    }

    #[test]
    fn invariant_10_one_of_several_labels_is_not_taken_for_the_label() {
        let labels = |levels: &[u32]| levels.iter().map(|&level| label(level).unwrap()).collect();
        for (levels, only) in [
            (&[HIGH][..], label(HIGH)),
            (&[], None),
            (&[HIGH, MEDIUM], None),
            (&[MEDIUM, HIGH], None),
            // Nor when they agree: a session process writes one.
            (&[HIGH, HIGH], None),
        ] {
            let labels: Vec<Label> = labels(levels);
            assert_eq!(only_label(&labels), only, "{levels:?}");
        }
    }

    #[test]
    fn a_refusal_is_put_down_to_elevation_only_for_the_own_user() {
        for (owner, label, elevated) in [
            (USER, label(HIGH), true),
            (USER, label(MEDIUM), false),
            (USER, None, false),
            (OTHER, label(HIGH), false),
            (ADMINISTRATORS, label(HIGH), false),
        ] {
            assert_eq!(
                pipe_is_elevated(owner, USER, label, MEDIUM),
                elevated,
                "{owner} {label:?}"
            );
        }
    }
}
