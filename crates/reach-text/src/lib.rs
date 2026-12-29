//! The rules for untrusted text: what a helper or a command wrote is shown to
//! the person who decides about it, so it must not be able to steer a screen or
//! to look like something the program says. Terminal mode shows it under these
//! rules; the app's window will show it under the same ones.
//!
//! Pure: no I/O, no clock.
#![forbid(unsafe_code)]

mod chars;
mod size;
mod utf8;

pub use chars::{Marks, REPLACEMENT, combining, escape_json, in_line, odd_space, printable};
pub use size::readable_size;
pub use utf8::Utf8;
