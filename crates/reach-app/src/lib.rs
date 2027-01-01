//! The app without its window: its screens as state, its sentences in English
//! and German, and the values the program itself puts into them. No window
//! toolkit. The model, [`App`], does no I/O and has no clock: whoever calls passes
//! the time in. That is the [`Driver`], which holds the model against a host of
//! the host core. What a person set is kept by the [`Store`], which is on the disk
//! and has no part in either: whoever has the window carries it between them.
#![forbid(unsafe_code)]

mod driver;
mod ended;
mod frame;
mod model;
mod platform;
mod screen;
pub mod search_path;
mod settings;
mod text;
mod value;
mod view;
mod watch;

pub use driver::{Driver, Events, Hosts, RealHosts, TICK};
pub use frame::{FRAME_ROWS, Frame};
pub use model::{
    Action, App, CLOSE_TIMEOUT, COPIED_FOR, Control, DISK_ANSWERS_WITHIN, Effect, Elevation,
    KEYS_AFTER, Offer, Removed, Report, SetUp, SetupAtStart, ShowsFolder, Start,
};
pub use platform::folder_of;
/// The type and none of its constructors: a window that depends on this crate
/// can draw such a text and cannot make one.
pub use reach_text::Shown;
pub use screen::{
    ApprovalScreen, CommandLine, EndedScreen, InviteScreen, InviteState, LiveScreen, Note, Problem,
    Relay, Screen, SearchPath, SettingsFile, SettingsScreen, SetupScreen, Source, StartScreen,
    Summary, relay_of, title,
};
pub use settings::{Beside, Found, MAX_SETTING_FILE_LEN, Store, Unusable};
pub use text::{Language, Text};
pub use value::{Filled, Value, fill};
pub use view::{
    ENDED_TOLD, ENTRY_COST, LONG_COMMAND, MAX_ROW_CHARS, Margin, NewestOutput, OUTPUT_IS_NEW,
    OUTPUT_IS_TOLD, OUTPUT_KEPT_PER_BYTE, OUTPUT_SHOWN, ROW_COST, Row, RowId, RowText,
    VIEW_KEPT_BYTES, View,
};
pub use watch::{Presence, TICK_GAP, VIEW_DEADLINE};
