//! What differs between operating systems.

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
