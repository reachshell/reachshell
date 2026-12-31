//! The app without its window: its screens as state, its sentences in English
//! and German, and the values the program itself puts into them. No window
//! toolkit. The model, [`App`], does no I/O and has no clock: whoever calls passes
//! the time in. That is the [`Driver`], which holds the model against a host of
//! the host core.
#![forbid(unsafe_code)]

mod driver;
mod ended;
mod frame;
mod model;
mod screen;
mod text;
mod value;
mod view;
mod watch;

pub use driver::{Driver, Events, Hosts, RealHosts, TICK};
pub use frame::{FRAME_ROWS, Frame};
pub use model::{
    Action, App, CLOSE_TIMEOUT, COPIED_FOR, Control, Effect, KEYS_AFTER, Offer, Report,
    SetupAtStart, ShowsFolder, Start,
};
/// The type and none of its constructors: a window that depends on this crate
/// can draw such a text and cannot make one.
pub use reach_text::Shown;
pub use screen::{
    ApprovalScreen, EndedScreen, InviteScreen, InviteState, LiveScreen, Note, Relay, Screen,
    SetupScreen, Source, StartScreen, Summary, relay_of, title,
};
pub use text::{Language, Text};
pub use value::{Filled, Value, fill};
pub use view::{
    ENDED_TOLD, ENTRY_COST, LONG_COMMAND, MAX_ROW_CHARS, Margin, NewestOutput, OUTPUT_IS_NEW,
    OUTPUT_IS_TOLD, OUTPUT_KEPT_PER_BYTE, OUTPUT_SHOWN, ROW_COST, Row, RowId, RowText,
    VIEW_KEPT_BYTES, View,
};
pub use watch::{Presence, TICK_GAP, VIEW_DEADLINE};
