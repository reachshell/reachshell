//! The app without its window: its screens as state, its sentences in English
//! and German, and the values the program itself puts into them. No window
//! toolkit, no I/O and no clock: whoever calls passes the time in.
#![forbid(unsafe_code)]

mod ended;
mod model;
mod screen;
mod text;
mod value;
mod view;
mod watch;

pub use model::{
    Action, App, CLOSE_TIMEOUT, COPIED_FOR, Control, Effect, KEYS_AFTER, Offer, Report,
    SetupAtStart, Start,
};
/// The type and none of its constructors: a window that depends on this crate
/// can draw such a text and cannot make one.
pub use reach_text::Shown;
pub use screen::{
    ApprovalScreen, EndedScreen, InviteScreen, InviteState, LiveScreen, Note, Relay, Screen,
    SetupScreen, Source, StartScreen, Summary, title,
};
pub use text::{Language, Text};
pub use value::{Filled, Value, fill};
pub use view::{
    ENTRY_COST, LONG_COMMAND, MAX_ROW_CHARS, Margin, OUTPUT_KEPT_PER_BYTE, OUTPUT_SHOWN, ROW_COST,
    Row, RowId, RowText, VIEW_KEPT_BYTES, View,
};
pub use watch::{Presence, TICK_GAP, VIEW_DEADLINE};
