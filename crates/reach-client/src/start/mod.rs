//! Starting a session process that stays when the program that started it goes.

mod platform;

pub use platform::{Detached, spawn_detached};

/// Which variables of this program's environment a process started by
/// [`spawn_detached`] does not get. On Windows, where the system takes no notice
/// of it, the case of letters makes no difference.
#[derive(Clone, Copy, Debug)]
pub enum Withheld<'a> {
    /// The one of this name.
    Name(&'a str),
    /// Every one whose name begins with this.
    Prefix(&'a str),
}
