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
mod helping;
mod model;
mod platform;
mod screen;
pub mod search_path;
mod settings;
mod text;
mod value;
mod view;
mod watch;

pub use driver::{Driver, Events, Hosts, NoHosts, RealHosts, TICK};
pub use frame::{FRAME_ROWS, Frame};
pub use helping::{
    EndFailed, HelperOrder, HelperReport, Helpers, Listed, LogAnswer, LogFound, NamedLog,
    NoHelpers, NoSentence, RealHelpers, SessionName, SessionState, StartFailed, Waited, Wanted,
    Why, sentence_runtime_dir,
};
pub use model::{
    Action, App, CLOSE_TIMEOUT, COPIED_FOR, Control, DISK_ANSWERS_WITHIN, Effect, Elevation,
    KEYS_AFTER, Offer, Removed, Report, SetUp, SetupAtStart, Shipped, ShowsFolder, Start,
};
pub use platform::folder_of;
/// What came of asking a relay, as [`HelperReport::Checked`] has it.
pub use reach_client::Checked;
/// Why a helper's session ended, as [`Why`] has it.
pub use reach_client::Ended;
/// The type and none of its constructors: a window that depends on this crate
/// can draw such a text and cannot make one.
pub use reach_text::Shown;
pub use screen::{
    ApprovalScreen, CameFrom, CodeScreen, CommandLine, ConnectingScreen, EndedScreen, GiveHelp,
    HelperEndedScreen, HelperRelayScreen, InviteScreen, InviteState, LeaveRunningScreen,
    LiveScreen, LogShown, Note, PrepareScreen, Problem, Relay, RelayAtStart, RelayEntry, Screen,
    SearchPath, SessionEndingScreen, SessionRow, SettingsFile, SettingsScreen, SetupScreen, Source,
    StartScreen, Summary, WorkCounts, WorkScreen, relay_of, title,
};
pub use settings::{Beside, Found, MAX_SETTING_FILE_LEN, Store, Unusable};
pub use text::{Language, Text};
pub use value::{Filled, Value, fill};
#[doc(hidden)]
pub use view::work_view_keeps;
pub use view::{
    ENDED_TOLD, ENTRY_COST, LONG_COMMAND, MAX_ROW_CHARS, Margin, NewestOutput, OUTPUT_IS_NEW,
    OUTPUT_IS_TOLD, OUTPUT_KEPT_PER_BYTE, OUTPUT_SHOWN, ROW_COST, Row, RowId, RowText,
    VIEW_KEPT_BYTES, View,
};
pub use watch::{Presence, TICK_GAP, VIEW_DEADLINE};

/// The address of the project's own relay, which the app suggests to a helper. It is
/// used only if the helper takes it: nothing connects to it unasked.
pub const PROJECT_RELAY: &str = "wss://relay.reachshell.dev";

/// What a helper is called who never said so, `<user>@<machine>`, as in a terminal. For
/// whoever makes a [`Start`]: the model asks the system for nothing.
#[must_use]
pub fn default_label() -> String {
    reach_client::default_label()
}

#[cfg(test)]
mod tests {
    use reach_proto::ids::RelayUrl;

    #[test]
    fn the_projects_relay_is_an_address_the_app_takes() {
        assert_eq!(crate::PROJECT_RELAY, "wss://relay.reachshell.dev");
        let relay = RelayUrl::parse(crate::PROJECT_RELAY).unwrap();
        assert_eq!(relay.authority(), "relay.reachshell.dev");
    }
}
