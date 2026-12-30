//! The app without its window. So far: its sentences in English and German, and
//! the values the program itself puts into them. No window toolkit.
#![forbid(unsafe_code)]

mod text;
mod value;

pub use text::{Language, Text};
pub use value::{Filled, Value, fill};
