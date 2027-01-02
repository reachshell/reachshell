//! The app as a state machine: what happened goes in, what the window shows and
//! what has to be done outside comes out.
//!
//! It decides when a host is started, when the approval is answered and which
//! controls there are. It carries the window's side of invariant 5: a host is
//! started only by a control of a screen that is shown, and as long as one runs
//! that was not told to disconnect, the screen has an enabled way out.

mod helper_relay;
mod prepare;
mod work;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reach_host::{ConnectorError, Decision, HostError, HostEvent, Trouble};
use reach_proto::code::VerificationCode;
use reach_proto::ids::AccessToken;
use reach_proto::limits::{APPROVAL_TIMEOUT, EVENT_SEND_TIMEOUT};
use reach_proto::setup::RelaySetup;
use reach_text::{Shown, shown_label, shown_line, shown_name};
use zeroize::Zeroizing;

use crate::ended::{Did, Heard, Session};
use crate::helping::{
    END_ANSWERS_WITHIN, EndFailed, HelperOrder, HelperReport, Helping, SessionName, SessionState,
    StartFailed, own_label,
};
use crate::screen::{
    ApprovalScreen, CommandLine, EndedScreen, GiveHelp, InviteScreen, InviteState, LiveScreen,
    Note, Problem, Relay, RelayAtStart, Screen, SearchPath, SettingsScreen, SetupScreen, Source,
    StartScreen,
};
use crate::settings::sentence;
use crate::view::{RowId, Side, View};
use crate::watch::{Presence, Watch, says_what_happens};
use crate::{Language, Text};
use helper_relay::Open;

/// How long the code boxes take no keys after a request appeared, unless the
/// person clicks in the window: digits and an Enter meant for another program
/// must not land in them. Counted here from when the request came. The window counts the
/// same time again for "Allow", from the first frame that shows the screen, and that
/// one is later and decides.
pub const KEYS_AFTER: Duration = Duration::from_secs(1);

/// How long the button says that the invite was copied.
pub const COPIED_FOR: Duration = Duration::from_secs(2);

/// How long a host that was told to disconnect is waited for, before
/// [`Report::HostClosed`] says that it did not close in time. Terminal mode has
/// the same limit.
pub const CLOSE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long the screen waits for the disk to answer. After that a person can leave
/// it. What the disk was asked for stays asked: no host starts, and nothing else is
/// asked of it but the language, until it answers.
pub const DISK_ANSWERS_WITHIN: Duration = Duration::from_secs(10);

/// Digits of a verification code.
const CODE_DIGITS: usize = 6;

/// What the app knows of its setup text when it starts.
#[derive(Clone, Debug)]
pub enum SetupAtStart {
    /// It names this relay.
    Ready(Relay),
    /// There is none.
    Missing,
    /// There is one, and it cannot be used.
    Problem(Problem),
}

/// Whether the app can show a folder in the file manager.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShowsFolder {
    /// It can.
    Yes,
    /// There is no program for it.
    NoProgram,
    /// It runs elevated on Windows and starts no file manager. The live view and the
    /// end say so, and where the folder is; the settings name it in any case.
    Elevated,
}

/// The command-line program that comes with the app, which every session process is.
#[derive(Clone, Debug)]
pub enum Shipped {
    /// It is here.
    At(PathBuf),
    /// It is not beside the app.
    Missing,
    /// macOS runs the app from a place that it makes for it and takes away again.
    Translocated,
}

/// What the app is started with.
pub struct Start {
    /// The language of its sentences.
    pub language: Language,
    /// Its setup text.
    pub setup: SetupAtStart,
    /// What there is to say of the file beside the program.
    pub beside: Vec<Problem>,
    /// Whether it runs with administrator rights.
    pub elevated: bool,
    /// Whether it can be restarted with them: on Windows only.
    pub can_elevate: bool,
    /// Whether it can show the folder of the audit logs.
    pub shows_folder: ShowsFolder,
    /// Where the audit logs are.
    pub log_folder: PathBuf,
    /// Whether the command-line program can be set up: `NotShipped`, `Elevated` or
    /// `Offered`. Of an app that runs elevated it counts as `Elevated` in any case.
    pub command_line: CommandLine,
    /// How a terminal finds it then.
    pub search_path: SearchPath,
    /// Its version.
    pub version: &'static str,
    /// Whether the window can tell a system that does not ask it to draw from a
    /// window that hangs. If not, a session is not ended for want of a frame.
    pub watch_frames: bool,
    /// What the helper called themselves last, as it was kept.
    pub helper_name: Option<String>,
    /// The program that a session is started with.
    pub program: Shipped,
    /// Where the sessions of this user are, if the system says so.
    pub runtime_dir: Option<PathBuf>,
    /// What the helper is called who never said so.
    pub default_label: String,
}

/// A control the window draws. The window draws exactly the offered ones, each
/// enabled or not as said.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Control {
    /// Starts a host, from Start. Without a relay it leads to Setup.
    GetHelp,
    /// Starts another one, from the end screen.
    NewInvite,
    /// Gives up a host that has no session, or the start of a helper's. In the settings it
    /// leaves a panel that asks, and has nothing done.
    Cancel,
    /// Copies the invite.
    CopyInvite,
    /// The boxes for the verification code.
    CodeBoxes,
    /// Answers the request with the typed code.
    Allow,
    /// Refuses the request.
    Deny,
    /// Ends the session. Beside the verification code it is called "Cancel".
    Disconnect,
    /// Goes back to the end of the live view. Offered just while something is
    /// kept that the view does not show, since it stands still.
    NewActivity,
    /// Closes the window.
    Close,
    /// Copies the path of the folder of the audit logs. Offered where that is on the
    /// screen, and only if what is drawn there is the path and nothing in its place.
    CopyPath,
    /// Shows the folder of the audit logs.
    ShowLogFolder,
    /// Changes the language.
    LanguageSwitch,
    /// The field for a setup text.
    SetupField,
    /// Fills it from the clipboard. The window does that by itself.
    PasteFromClipboard,
    /// Takes what is in the field.
    Continue,
    /// Starts the app again with administrator rights, in the place of this one.
    /// Offered on Start only, where no host can be lost by it, and only if it can be
    /// done and the app does not have them.
    RestartElevated,
    /// Opens the settings.
    Settings,
    /// Leaves them, or a setup that would replace one.
    Back,
    /// Asks for another setup text.
    ReplaceSetup,
    /// Removes the stored setup text. Not offered if the file beside the program is
    /// in force: that one is not the app's.
    ForgetSetup,
    /// Shows what setting up the command line will do, and does nothing yet.
    SetUpCommandLine,
    /// Does it.
    ConfirmSetUp,
    /// Removes what was set up. If the file there is not the one that came with the app,
    /// it stays and is asked about.
    RemoveCommandLine,
    /// Removes it all the same.
    ConfirmRemove,
    /// Copies the line that the person adds to a file of their shell.
    CopyLine,
    /// The other side: an agent of this person helps somebody else.
    GiveHelp,
    /// Shows this session, from Start.
    ShowSession(SessionName),
    /// Ends it. Like every "Disconnect" it asks nothing.
    EndSession(SessionName),
    /// From the end of a host to Start. It is there on every such screen, and enabled
    /// once that host is closed.
    BackToStart,
    /// The field for the address of the helper's relay.
    RelayAddress,
    /// The field for its access token, which shows dots.
    TokenField,
    /// Fills that one from the clipboard. The window does it by itself.
    PasteToken,
    /// Opens Setup for a helper who has a setup text.
    UseSetupText,
    /// Asks a relay again that could not be asked.
    TryAgain,
    /// Stores it without that. Offered only if nothing answered there.
    StoreAnyway,
    /// From Prepare to the helper's relay.
    ChangeRelay,
    /// Copies the setup text of the relay in use, for the other person.
    CopySetupText,
    /// The field for who is helped.
    PersonField,
    /// The field for the invite, which shows dots.
    InviteField,
    /// The field for the helper's own name.
    OwnNameField,
    /// Starts a session with the invite in its field.
    Connect,
    /// Puts dots in the place of the verification code.
    HideCode,
    /// Shows it again.
    ShowCode,
    /// Copies the sentence that the helper gives their agent.
    CopyAgentSentence,
    /// Gets ready for another session, from the end of one.
    NewSession,
    /// Ends the sessions that the question at closing names, and closes the window when
    /// they have ended.
    EndAndClose,
    /// Closes it and leaves them running.
    LetGoOnAndClose,
}

/// A control, and whether it can be used now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Offer {
    /// Which.
    pub control: Control,
    /// Whether it does anything. One that does not is drawn disabled.
    pub enabled: bool,
}

/// What a person does.
///
/// Pressing an offered control gives the action of the same name;
/// [`Control::CodeBoxes`] gives `Digit`, `EraseDigit` and `PasteCode`,
/// [`Control::LanguageSwitch`] gives `SetLanguage`, [`Control::NewActivity`]
/// gives `FollowEnd`, [`Control::Continue`] gives `PasteSetup`, [`Control::Settings`]
/// gives `OpenSettings` and [`Control::Back`] gives `LeaveSettings`. At the helper's relay
/// [`Control::Continue`] gives `ContinueRelay`. What is done
/// in the [field](Control::SetupField) for a setup text or [that](Control::TokenField)
/// for an access token, a paste by a button ([here](Control::PasteFromClipboard) and
/// [there](Control::PasteToken)) included, is no action before "Continue", but for
/// what `RelayAddressIs` says of the second. The [field](Control::InviteField) for an
/// invite gives none either, before "Connect"; [`Control::HideCode`] and
/// [`Control::ShowCode`] give `HideCode`. `ClickInWindow`, `CloseWindow`,
/// `Scrolled` and `Window` come from the window itself and are never offered; so
/// does `FollowEnd` too, from the other ways to the end.
///
/// `Debug` leaves out what was typed or pasted.
#[derive(Clone, PartialEq)]
pub enum Action {
    /// "Get help".
    GetHelp,
    /// "New invite".
    NewInvite,
    /// "Cancel".
    Cancel,
    /// "Copy invite".
    CopyInvite,
    /// A digit for the next code box, 0 to 9.
    Digit(u8),
    /// Takes the last digit back.
    EraseDigit,
    /// A text pasted into the code boxes.
    PasteCode(String),
    /// A click anywhere in the window.
    ClickInWindow,
    /// "Allow connection", or Enter.
    Allow,
    /// "Deny".
    Deny,
    /// "Disconnect".
    Disconnect,
    /// The live view was scrolled.
    Scrolled {
        /// Whether the last row it shows is in sight now. The view follows its
        /// end again if nothing is hidden behind that row; if something is, this
        /// is a scroll like any other, and shows it.
        at_end: bool,
        /// The first row in sight, by the [`Row::id`](crate::Row::id) it was
        /// drawn with, so that it is the row the person saw whatever came
        /// since. None if there is none.
        top: Option<RowId>,
    },
    /// To the end of the live view, whatever that is by now: "New activity below",
    /// the End key, or the handle of the bar at the bottom. Taken also if nothing
    /// is hidden: that can change after the window drew.
    FollowEnd,
    /// The window was asked to close.
    CloseWindow,
    /// The system began or stopped asking the window to draw, and there is no
    /// frame to say so with ([`App::drawn`]). Sent when that changes.
    Window(Presence),
    /// "Close".
    Close,
    /// "Copy path".
    CopyPath,
    /// "Show log folder".
    ShowLogFolder,
    /// The language switch.
    SetLanguage(Language),
    /// "Continue", with what is in the field. It can hold an access token, and is
    /// wiped whether it counts or not.
    PasteSetup(Zeroizing<String>),
    /// "Restart as administrator".
    RestartElevated,
    /// "Settings".
    OpenSettings,
    /// Back from the settings, or from a setup that would replace one.
    LeaveSettings,
    /// "Replace setup text".
    ReplaceSetup,
    /// "Forget".
    ForgetSetup,
    /// "Set up command line".
    SetUpCommandLine,
    /// "Set up".
    ConfirmSetUp,
    /// "Remove command line".
    RemoveCommandLine,
    /// "Remove".
    ConfirmRemove,
    /// "Copy", of the line.
    CopyLine,
    /// "Give help".
    GiveHelp,
    /// "Show", of this session.
    ShowSession(SessionName),
    /// "Disconnect", of this session.
    EndSession(SessionName),
    /// "Back to start".
    BackToStart,
    /// The address field holds this now. Sent with each change of it, a paste being the
    /// whole of it, and also, with the address as it is, when what is in the token field
    /// changed: then what was entered before is no longer what stands there. A setup text
    /// or an invite is not taken, and wiped.
    RelayAddressIs(String),
    /// "Continue" at the helper's relay, with what is in both fields. The token is
    /// wiped whether it counts or not.
    ContinueRelay {
        /// From the address field.
        address: String,
        /// From the token field. Empty for none.
        token: Zeroizing<String>,
    },
    /// "I have a setup text".
    UseSetupText,
    /// "Try again".
    TryAgain,
    /// "Store anyway".
    StoreAnyway,
    /// "Change relay".
    ChangeRelay,
    /// "Copy setup text".
    CopySetupText,
    /// The field for who is helped holds this now. Sent with each change of it. An invite
    /// or a setup text is not taken, and wiped.
    PersonIs(String),
    /// The field for the helper's own name does, in the same way.
    OwnNameIs(String),
    /// "Connect", with what is in the field for the invite. It is wiped whether it counts
    /// or not.
    Connect {
        /// From that field, which is empty afterwards.
        invite: Zeroizing<String>,
    },
    /// "Hide code", or "Show code" if it is false.
    HideCode(bool),
    /// "Copy sentence".
    CopyAgentSentence,
    /// "New session".
    NewSession,
    /// "End and close".
    EndAndClose,
    /// "Let go on and close".
    LetGoOnAndClose,
}

impl Action {
    /// The control it comes from; none for what comes from the window itself.
    fn control(&self) -> Option<Control> {
        Some(match self {
            Self::GetHelp => Control::GetHelp,
            Self::NewInvite => Control::NewInvite,
            Self::Cancel => Control::Cancel,
            Self::CopyInvite => Control::CopyInvite,
            Self::Digit(_) | Self::EraseDigit | Self::PasteCode(_) => Control::CodeBoxes,
            Self::Allow => Control::Allow,
            Self::Deny => Control::Deny,
            Self::Disconnect => Control::Disconnect,
            Self::Close => Control::Close,
            Self::CopyPath => Control::CopyPath,
            Self::ShowLogFolder => Control::ShowLogFolder,
            Self::SetLanguage(_) => Control::LanguageSwitch,
            Self::PasteSetup(_) => Control::Continue,
            Self::RestartElevated => Control::RestartElevated,
            Self::OpenSettings => Control::Settings,
            Self::LeaveSettings => Control::Back,
            Self::ReplaceSetup => Control::ReplaceSetup,
            Self::ForgetSetup => Control::ForgetSetup,
            Self::SetUpCommandLine => Control::SetUpCommandLine,
            Self::ConfirmSetUp => Control::ConfirmSetUp,
            Self::RemoveCommandLine => Control::RemoveCommandLine,
            Self::ConfirmRemove => Control::ConfirmRemove,
            Self::CopyLine => Control::CopyLine,
            Self::GiveHelp => Control::GiveHelp,
            Self::ShowSession(name) => Control::ShowSession(*name),
            Self::EndSession(name) => Control::EndSession(*name),
            Self::BackToStart => Control::BackToStart,
            Self::RelayAddressIs(_) => Control::RelayAddress,
            Self::ContinueRelay { .. } => Control::Continue,
            Self::UseSetupText => Control::UseSetupText,
            Self::TryAgain => Control::TryAgain,
            Self::StoreAnyway => Control::StoreAnyway,
            Self::ChangeRelay => Control::ChangeRelay,
            Self::CopySetupText => Control::CopySetupText,
            Self::PersonIs(_) => Control::PersonField,
            Self::OwnNameIs(_) => Control::OwnNameField,
            Self::Connect { .. } => Control::Connect,
            Self::HideCode(true) => Control::HideCode,
            Self::HideCode(false) => Control::ShowCode,
            Self::CopyAgentSentence => Control::CopyAgentSentence,
            Self::NewSession => Control::NewSession,
            Self::EndAndClose => Control::EndAndClose,
            Self::LetGoOnAndClose => Control::LetGoOnAndClose,
            Self::ClickInWindow
            | Self::CloseWindow
            | Self::Scrolled { .. }
            | Self::FollowEnd
            | Self::Window(_) => return None,
        })
    }

    /// Whether it is meant for this screen. "Continue" is on two, and what one of them
    /// takes is stored at once.
    fn belongs_on(&self, screen: &Screen) -> bool {
        let at_setup = matches!(screen, Screen::Setup(_));
        let at_relay = matches!(screen, Screen::HelperRelay(_));
        (at_setup || !matches!(self, Self::PasteSetup(_)))
            && (at_relay || !matches!(self, Self::ContinueRelay { .. }))
    }
}

impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::GetHelp => "GetHelp",
            Self::NewInvite => "NewInvite",
            Self::Cancel => "Cancel",
            Self::CopyInvite => "CopyInvite",
            // One after the other they are the code.
            Self::Digit(_) => "Digit(<redacted>)",
            Self::EraseDigit => "EraseDigit",
            Self::PasteCode(_) => "PasteCode(<redacted>)",
            Self::ClickInWindow => "ClickInWindow",
            Self::Allow => "Allow",
            Self::Deny => "Deny",
            Self::Disconnect => "Disconnect",
            Self::Scrolled { at_end, top } => return write!(f, "Scrolled({at_end}, {top:?})"),
            Self::FollowEnd => "FollowEnd",
            Self::CloseWindow => "CloseWindow",
            Self::Window(presence) => return write!(f, "Window({presence:?})"),
            Self::Close => "Close",
            Self::CopyPath => "CopyPath",
            Self::ShowLogFolder => "ShowLogFolder",
            Self::SetLanguage(language) => return write!(f, "SetLanguage({language:?})"),
            Self::PasteSetup(_) => "PasteSetup(<redacted>)",
            Self::RestartElevated => "RestartElevated",
            Self::OpenSettings => "OpenSettings",
            Self::LeaveSettings => "LeaveSettings",
            Self::ReplaceSetup => "ReplaceSetup",
            Self::ForgetSetup => "ForgetSetup",
            Self::SetUpCommandLine => "SetUpCommandLine",
            Self::ConfirmSetUp => "ConfirmSetUp",
            Self::RemoveCommandLine => "RemoveCommandLine",
            Self::ConfirmRemove => "ConfirmRemove",
            Self::CopyLine => "CopyLine",
            Self::GiveHelp => "GiveHelp",
            Self::ShowSession(name) => return write!(f, "ShowSession({})", name.as_str()),
            Self::EndSession(name) => return write!(f, "EndSession({})", name.as_str()),
            Self::BackToStart => "BackToStart",
            // It can be a setup text that was pasted there.
            Self::RelayAddressIs(_) => "RelayAddressIs(<redacted>)",
            Self::ContinueRelay { .. } => "ContinueRelay(<redacted>)",
            Self::UseSetupText => "UseSetupText",
            Self::TryAgain => "TryAgain",
            Self::StoreAnyway => "StoreAnyway",
            Self::ChangeRelay => "ChangeRelay",
            Self::CopySetupText => "CopySetupText",
            // Each can be an invite that was pasted there.
            Self::PersonIs(_) => "PersonIs(<redacted>)",
            Self::OwnNameIs(_) => "OwnNameIs(<redacted>)",
            Self::Connect { .. } => "Connect(<redacted>)",
            Self::HideCode(hide) => return write!(f, "HideCode({hide})"),
            Self::CopyAgentSentence => "CopyAgentSentence",
            Self::NewSession => "NewSession",
            Self::EndAndClose => "EndAndClose",
            Self::LetGoOnAndClose => "LetGoOnAndClose",
        })
    }
}

/// What has to happen outside the model.
///
/// `Debug` shows neither the invite nor the code nor the setup text: they are in
/// types that leave themselves out.
#[derive(Debug)]
pub enum Effect {
    /// Start a host with the setup text in force. Answered with
    /// [`Report::StartFailed`], or with the events of the host and, after the
    /// last of them, [`Report::HostClosed`].
    StartHost,
    /// Answer the approval request.
    Decide(Decision),
    /// Disconnect the host, or drop its start if that is still under way.
    /// Answered with [`Report::HostClosed`] in either case: until then no other
    /// host can be started.
    Disconnect,
    /// Put the invite on the clipboard.
    CopyInvite(Zeroizing<String>),
    /// Put the path of the folder of the audit logs on the clipboard, as it is.
    CopyPath(String),
    /// Show this folder.
    ShowFolder(PathBuf),
    /// Bring the window to the front and ask for attention.
    RaiseWindow,
    /// Remember the language.
    StoreLanguage(Language),
    /// Keep this setup text and give it to the driver. Answered with
    /// [`Report::SetupStored`], and until then no host can be started. It is as the
    /// codec writes it, whatever was pasted around it.
    StoreSetup(Zeroizing<String>),
    /// Remove the stored setup text, and take it from the driver. Answered with
    /// [`Report::SetupForgotten`], as above.
    ForgetSetup,
    /// Ask the system to start the app as administrator, which asks the person.
    /// Answered with [`Report::Elevation`], and until then no host can be started.
    RestartElevated,
    /// Look what there is of the command-line program. Answered with
    /// [`Report::CommandLineIs`], for which nothing waits.
    LookAtCommandLine,
    /// Copy the command-line program to its place, and have terminals find it. Answered
    /// with [`Report::CommandLineSetUp`], and until then no host can be started.
    SetUpCommandLine {
        /// Whether a file that is there may be replaced: the panel said so, which the
        /// person agreed to. What was found since does not count.
        may_replace: bool,
    },
    /// Take it away again. Answered with [`Report::CommandLineRemoved`], as above.
    RemoveCommandLine {
        /// Also if the file there is not the one that came with the app. The person said
        /// so, of this path: what lies there by then is not compared with what was asked
        /// about.
        although_other: bool,
    },
    /// Put a text of the program's own on the clipboard.
    CopyText(&'static str),
    /// Put this access token into the field for it at the helper's relay, where nothing
    /// is yet. It came with a setup text whose address that screen shows now. The model
    /// keeps nothing of it, and it is in no frame.
    FillToken(AccessToken),
    /// Have the setup text in force copied. The model does not have it: whoever has gives
    /// the window [`CopySetupText`](Self::CopySetupText) for this.
    WantSetupText,
    /// Put the setup text on the clipboard. It has the access token of the relay.
    CopySetupText(Zeroizing<String>),
    /// Put the sentence for the agent on the clipboard. It has no secret.
    CopySentence(String),
    /// Remember what the helper calls themselves, or forget it. Answered with
    /// [`Report::HelperNameStored`], for which nothing waits.
    StoreHelperName(Option<String>),
    /// For the helper's task.
    Helper(HelperOrder),
    /// Close the window and end the program.
    Exit,
}

/// What came of [`Effect::RestartElevated`].
#[derive(Debug)]
pub enum Elevation {
    /// The other one was started, and this one is to end.
    Started,
    /// The person said no at the prompt.
    Refused,
    /// It could not be started. This is what the system said.
    Failed(String),
}

/// What came of [`Effect::SetUpCommandLine`].
#[derive(Debug, PartialEq, Eq)]
pub enum SetUp {
    /// It is set up.
    Done,
    /// It is set up, and nothing was copied: the program that came with the app is at the
    /// target itself.
    WasThere,
    /// Something is at the target that the person was not told of. Nothing was changed.
    /// They are asked again, and the panel says that it is replaced.
    FileCame,
}

/// What came of [`Effect::RemoveCommandLine`].
#[derive(Debug, PartialEq, Eq)]
pub enum Removed {
    /// Nothing is there any more.
    Gone,
    /// What is there is not what came with the app. Nothing was changed.
    OtherContent,
}

/// What came of an effect that was carried out outside. A text in it is what the
/// system said.
#[derive(Debug)]
pub enum Report {
    /// The host did not start; nothing of it is running.
    StartFailed(HostError),
    /// The host is closed, or it was waited for and is not. Comes after its last
    /// event, and as the answer to every [`Effect::Disconnect`]. After one with
    /// `in_time: false` a second one with `true` may follow, once it is closed
    /// after all; until then no other host can be started.
    ///
    /// It does not say which host it is of. One that comes for a host that was
    /// neither told to disconnect nor said its last ends the screen of that host
    /// and gives an [`Effect::Disconnect`], so that a report gone astray cannot
    /// leave a host running without its screen.
    HostClosed {
        /// Whether it closed in the time it has for that.
        in_time: bool,
    },
    /// Whether the language was stored. If not it is the system's again at the
    /// next start; there is nothing to say of it.
    LanguageStored(Result<(), String>),
    /// Whether the helper's own name was stored. If not it is asked for again at the next
    /// start; there is nothing to say of it.
    HelperNameStored(Result<(), String>),
    /// Whether the folder was shown. If not, the screen says where it is, for the
    /// person to find it by hand.
    FolderShown(Result<(), String>),
    /// Whether the setup text was stored, and the relay it names. Comes once the
    /// driver has it.
    SetupStored(Result<Relay, String>),
    /// Whether the stored setup text is gone, and what is in force now: whoever
    /// carried it out has looked again, also if it failed. Comes once the driver has
    /// the same.
    SetupForgotten {
        /// Why something of it may still be there.
        failed: Option<String>,
        /// What was found then.
        setup: SetupAtStart,
        /// What there is to say of the file beside the program.
        beside: Vec<Problem>,
    },
    /// What came of the restart as administrator. Comes once the app has its lock
    /// again, if it goes on.
    Elevation(Elevation),
    /// What there is of the command-line program now, as in [`Start::command_line`].
    /// The answer to [`Effect::LookAtCommandLine`]. Comes before each of the next two as
    /// well: whoever carried it out has looked again, also if it failed.
    CommandLineIs(CommandLine),
    /// Whether the command line was set up.
    CommandLineSetUp(Result<SetUp, String>),
    /// Whether it was removed.
    CommandLineRemoved(Result<Removed, String>),
}

/// What the disk was asked to do with the setup text or the command-line program.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Order {
    Store,
    Forget,
    SetUp,
    Remove,
}

/// An order the disk has not answered. Of a setup text it is not known then which relay
/// a host would use. None is started meanwhile, whichever order it is.
struct Asked {
    order: Order,
    at: Instant,
    /// Whether the time it had is over. Then the person can go away from it,
    /// and the screen says why nothing can be started.
    is_late: bool,
}

/// What the model knows of the host outside it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HostIs {
    /// There is none.
    Absent,
    /// It was started, and nobody told it to end.
    Running,
    /// It said its last event, and is not closed yet.
    Over,
    /// It was told to disconnect and is not closed yet.
    Ending,
    /// It was not closed in time, and may still be there.
    Overdue,
}

/// What the model holds of the last host of this run, until the next one begins. The end
/// screen of a failed driver is made of that, whatever the person did since.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OfHost {
    /// None was started, or its start failed before it said a word.
    Nothing,
    /// That it was started, and what was done to it here.
    Started,
    /// What it said, too.
    Heard,
}

/// The app without its window.
///
/// Every method that takes the time brings what the screen shows of it up to
/// date first, so an action is judged by the moment it was made and not by the
/// last tick. Only [`drawn`](Self::drawn) does not.
pub struct App {
    start: Start,
    language: Language,
    screen: Screen,
    revision: u64,
    host: HostIs,
    /// Whether one was started in this run, also if that failed.
    had_host: bool,
    /// What is held of the last one.
    of_host: OfHost,
    asked: Option<Asked>,
    /// Whether the system was asked to start the app as administrator, and has not
    /// said that it did not. No host is started then: the lock of the app is given
    /// up, and the other one may be there already.
    elevating: bool,
    /// What went wrong with something that is asked for on Start, if the person was
    /// not there when the answer came. Start says it once.
    for_start: Vec<Problem>,
    /// Whether whatever drives the app has failed. No host can be watched then,
    /// so none is started.
    driver_failed: bool,
    /// What the host found when it started, for the screens that show it.
    notes: Vec<Note>,
    /// When what the screen counts from happened: the invite, the request or the
    /// begin of the session came.
    counts_from: Option<Instant>,
    /// How long the invite was usable when it came.
    expires_in: Duration,
    /// When the invite was copied, until that is no longer said.
    copied_at: Option<Instant>,
    /// Whether the open request was answered, or withdrawn. It takes no further
    /// decision then.
    answered: bool,
    /// What there is to tell of the host once it is over.
    heard: Heard,
    /// Whether the watch over the window put up the end screen of this host, before
    /// the host core said why it ended.
    end_shown_early: bool,
    /// The rows of the session that is shown, from its begin.
    view: Option<View>,
    watch: Watch,
    helping: Helping,
    /// Whether the helper's task looks for sessions, as it does from its begin on. Not
    /// beside a host.
    polls: bool,
}

impl App {
    /// The app as it is first shown.
    #[must_use]
    pub fn new(start: Start, now: Instant) -> Self {
        let mut app = Self::with_screen(Screen::Start(first_screen(&start)), start);
        app.counts_from = Some(now);
        // The first tick can come after a gap as well.
        app.watch.tick(now);
        app
    }

    /// A second start while the app is open: one sentence and Close. Nothing
    /// else is ever offered, so nothing here can start a host.
    #[must_use]
    pub fn already_open(language: Language) -> Self {
        let start = Start {
            language,
            setup: SetupAtStart::Missing,
            beside: Vec::new(),
            elevated: false,
            can_elevate: false,
            shows_folder: ShowsFolder::NoProgram,
            log_folder: PathBuf::new(),
            command_line: CommandLine::Elevated,
            search_path: SearchPath::Changed,
            version: env!("CARGO_PKG_VERSION"),
            watch_frames: true,
            helper_name: None,
            program: Shipped::Missing,
            runtime_dir: None,
            default_label: String::new(),
        };
        Self::with_screen(Screen::AlreadyOpen, start)
    }

    fn with_screen(screen: Screen, mut start: Start) -> Self {
        if start.elevated {
            start.command_line = CommandLine::Elevated;
        }
        // Whoever kept it cleaned nothing.
        start.helper_name = start.helper_name.and_then(|name| own_label(&name));
        Self {
            language: start.language,
            watch: Watch::new(start.watch_frames),
            start,
            screen,
            revision: 0,
            host: HostIs::Absent,
            had_host: false,
            of_host: OfHost::Nothing,
            asked: None,
            elevating: false,
            for_start: Vec::new(),
            driver_failed: false,
            notes: Vec::new(),
            counts_from: None,
            expires_in: Duration::ZERO,
            copied_at: None,
            answered: false,
            heard: Heard::default(),
            end_shown_early: false,
            view: None,
            helping: Helping::default(),
            polls: true,
        }
    }

    /// Whether the app has administrator rights.
    pub(crate) fn is_elevated(&self) -> bool {
        self.start.elevated
    }

    /// What the window shows.
    #[must_use]
    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// The rows below the bar of the live view or of the work view; there while that is
    /// the screen, and of a session of the helper once its log was found.
    #[must_use]
    pub fn view(&self) -> Option<&View> {
        match &self.screen {
            Screen::Live(_) => self.view.as_ref(),
            Screen::Work(work) => self.helping.log_of(work.name)?.view(),
            _ => None,
        }
    }

    /// The same, for what a person does to it.
    fn view_on_screen(&mut self) -> Option<&mut View> {
        match &self.screen {
            Screen::Live(_) => self.view.as_mut(),
            Screen::Work(work) => self.helping.log_mut(work.name)?.view_mut(),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn view_mut(&mut self) -> Option<&mut View> {
        self.view.as_mut()
    }

    /// The language of its sentences.
    #[must_use]
    pub fn language(&self) -> Language {
        self.language
    }

    /// Where the audit logs are.
    pub(crate) fn log_folder(&self) -> &Path {
        &self.start.log_folder
    }

    /// Raised by every event, and by every action, tick and report that changes
    /// what [`screen`](Self::screen), [`view`](Self::view),
    /// [`offers`](Self::offers) or [`language`](Self::language) gives. A window
    /// that has drawn this revision shows what is so.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The controls of the screen, in reading order. An action whose control is
    /// not among them, or not enabled, does nothing.
    #[must_use]
    pub fn offers(&self) -> Vec<Offer> {
        let offer = |control, enabled| Offer { control, enabled };
        let mut offers = vec![offer(Control::LanguageSwitch, true)];
        // One host at a time: what the last one still says must not be taken
        // for the next one's. And its relay is the one it was started with: that
        // changes only while there is none.
        let can_change = self.host == HostIs::Absent && !self.driver_failed;
        let can_start = can_change && self.asked.is_none() && !self.elevating;
        let can_look = can_change && self.asked.as_ref().is_none_or(|asked| asked.is_late);
        let log_folder = offer(
            Control::ShowLogFolder,
            self.start.shows_folder == ShowsFolder::Yes,
        );
        let copy_path = self.path_to_copy().map(|_| offer(Control::CopyPath, true));
        match &self.screen {
            Screen::Closing => {}
            Screen::Setup(_) => {
                offers.extend([
                    offer(Control::SetupField, can_start),
                    offer(Control::PasteFromClipboard, can_start),
                ]);
                offers.extend([
                    offer(Control::Back, can_look),
                    offer(Control::Continue, can_start),
                ]);
            }
            Screen::Settings(settings) if settings.command_line.is_panel() => {
                match &settings.command_line {
                    CommandLine::Asking { .. } => offers.extend([
                        offer(Control::Cancel, can_look),
                        offer(Control::ConfirmSetUp, can_start),
                    ]),
                    CommandLine::AskingToRemoveOther { .. } => offers.extend([
                        offer(Control::Cancel, can_look),
                        offer(Control::ConfirmRemove, can_start),
                    ]),
                    CommandLine::Done {
                        line_to_add: Some(_),
                        ..
                    } => offers.extend([
                        offer(Control::CopyLine, true),
                        offer(Control::Back, can_look),
                    ]),
                    _ => offers.push(offer(Control::Back, can_look)),
                }
            }
            Screen::Settings(settings) => {
                offers.push(offer(Control::ReplaceSetup, can_start));
                let relay = settings.relay.as_ref();
                if relay.is_some_and(|relay| relay.source == Source::Stored) {
                    offers.push(offer(Control::ForgetSetup, can_start));
                }
                offers.extend(copy_path);
                // The folder is named here in any case, so a button that does
                // nothing would only ask for a reason.
                if self.start.shows_folder == ShowsFolder::Yes {
                    offers.push(log_folder);
                }
                match settings.command_line {
                    CommandLine::NotShipped => {
                        offers.push(offer(Control::SetUpCommandLine, false));
                    }
                    CommandLine::Offered {
                        replaces,
                        set_up_already,
                        ..
                    } => {
                        // Also if it is set up: that repairs it, and shows the line again.
                        offers.push(offer(Control::SetUpCommandLine, can_start));
                        if replaces || set_up_already {
                            offers.push(offer(Control::RemoveCommandLine, can_start));
                        }
                    }
                    _ => {}
                }
                offers.push(offer(Control::Back, can_look));
            }
            Screen::Start(start) => {
                offers.push(offer(Control::GetHelp, can_start));
                if start.give_help == GiveHelp::Offered {
                    offers.push(offer(Control::GiveHelp, can_change && !self.elevating));
                }
                for row in &start.sessions {
                    let (shows, ends) = match row.state {
                        SessionState::Pending | SessionState::Active => (true, true),
                        SessionState::Silent => (false, true),
                        SessionState::Elevated => (false, false),
                    };
                    if shows && !start.elevated {
                        offers.push(offer(Control::ShowSession(row.name), can_change));
                    }
                    if ends {
                        let enabled = can_change && !row.ending;
                        offers.push(offer(Control::EndSession(row.name), enabled));
                    }
                }
                if self.start.can_elevate && !self.start.elevated {
                    offers.push(offer(Control::RestartElevated, can_start));
                }
                offers.push(offer(Control::Settings, can_look));
            }
            Screen::HelperRelay(screen) => match self.open_at_the_relay(screen) {
                Open::Checking { cancel } => offers.push(offer(Control::Cancel, cancel)),
                Open::Fields {
                    entry,
                    not_asked,
                    back,
                } => {
                    offers.extend([
                        offer(Control::RelayAddress, entry),
                        offer(Control::TokenField, entry),
                        offer(Control::PasteToken, entry),
                        offer(Control::UseSetupText, entry),
                    ]);
                    if not_asked {
                        offers.extend([
                            offer(Control::TryAgain, entry),
                            offer(Control::StoreAnyway, entry),
                        ]);
                    }
                    offers.extend([offer(Control::Back, back), offer(Control::Continue, entry)]);
                }
            },
            Screen::Prepare(_) => offers.extend(self.offers_to_prepare(can_change, can_start)),
            Screen::Connecting(_) => offers.push(offer(Control::Cancel, true)),
            Screen::Code(_) => offers.extend(self.offers_at_the_code(can_change)),
            Screen::Work(work) => offers.extend(self.offers_at_work(work, can_change, log_folder)),
            Screen::SessionEnding(ending) => {
                if ending.may_go_back {
                    offers.push(offer(Control::Back, can_change));
                }
            }
            Screen::HelperEnded(_) => offers.extend([
                log_folder,
                offer(Control::NewSession, can_change),
                offer(Control::Close, true),
            ]),
            Screen::LeaveRunning(_) => offers.extend([
                offer(Control::EndAndClose, can_change),
                offer(Control::LetGoOnAndClose, true),
                offer(Control::Back, can_change),
            ]),
            Screen::Starting => offers.push(offer(Control::Cancel, true)),
            Screen::Invite(invite) => {
                if matches!(invite.state, InviteState::Ready { .. }) {
                    offers.push(offer(Control::CopyInvite, true));
                }
                offers.push(offer(Control::Cancel, true));
            }
            Screen::Approval(approval) => {
                let six = approval.digits.len() == CODE_DIGITS;
                // With no time left the host core has refused, or is about to.
                let open = !self.answered && !approval.left.is_zero();
                offers.extend([
                    offer(Control::CodeBoxes, approval.takes_keys && open),
                    // Always: it is the way out of this screen.
                    offer(Control::Deny, true),
                    offer(Control::Allow, six && open),
                ]);
            }
            Screen::Live(live) => {
                offers.push(offer(Control::Disconnect, !live.disconnecting));
                offers.extend(copy_path);
                if self.view().is_some_and(View::has_news) {
                    offers.push(offer(Control::NewActivity, true));
                }
                offers.push(log_folder);
            }
            Screen::Ended(ended) => {
                offers.extend(copy_path);
                offers.push(log_folder);
                if ended.offers_settings {
                    offers.push(offer(Control::Settings, can_look));
                }
                offers.extend([
                    offer(Control::BackToStart, can_change),
                    offer(Control::Close, true),
                    offer(Control::NewInvite, can_start),
                ]);
            }
            Screen::AlreadyOpen => offers = vec![offer(Control::Close, true)],
        }
        offers
    }

    /// Takes what the host core said.
    ///
    /// A host that was cancelled, or whose window is closing, is no longer
    /// listened to: a helper that got in at that moment is on no screen, and the
    /// host has been told to disconnect.
    pub fn event(&mut self, event: HostEvent, now: Instant) -> Vec<Effect> {
        self.revision = self.revision.saturating_add(1);
        self.of_host = OfHost::Heard;
        self.refresh(now);
        if says_what_happens(&event) {
            self.watch.happened(self.revision, now);
        }
        if let Some(view) = &mut self.view {
            view.event(&event);
        }
        match event {
            HostEvent::LeftoversRemain {
                directory,
                entry,
                reason,
            } => {
                let rows = vec![path(&directory), path(&entry), shown_line(&reason)];
                self.note(Text::LeftoversRemain, rows);
            }
            HostEvent::CleanUpUnavailable { directory } => {
                self.note(Text::CleanUpUnavailable, vec![path(&directory)]);
            }
            HostEvent::RelayConnecting { relay } => {
                if let Some(invite) = self.before_the_helper() {
                    invite.relay = shown_line(&relay);
                }
            }
            HostEvent::RelayUnreachable { error } => {
                if let Some(invite) = self.before_the_helper() {
                    match &mut invite.state {
                        InviteState::Ready { relay_trouble, .. } => {
                            *relay_trouble = Some(why(&error));
                        }
                        state => *state = InviteState::Unreachable(why(&error)),
                    }
                }
            }
            HostEvent::RelayRestored => {
                if let Screen::Invite(InviteScreen {
                    state: InviteState::Ready { relay_trouble, .. },
                    ..
                }) = &mut self.screen
                {
                    *relay_trouble = None;
                }
            }
            HostEvent::InviteReady { invite, expires_in } => {
                if let Some(screen) = self.before_the_helper() {
                    screen.state = InviteState::Ready {
                        invite,
                        left: expires_in,
                        relay_trouble: None,
                    };
                    self.expires_in = expires_in;
                    self.counts_from = Some(now);
                    self.heard.invite = true;
                }
            }
            HostEvent::ApprovalRequested {
                label,
                device,
                elevated,
            } => {
                self.heard.asked = true;
                // Never in place of a live view: that has the only Disconnect.
                if matches!(
                    self.screen,
                    Screen::Starting | Screen::Invite(_) | Screen::Approval(_)
                ) {
                    // A host that was told to disconnect takes no answer, and
                    // what ended it stays the cause.
                    self.answered = self.host == HostIs::Ending;
                    if !self.answered {
                        self.heard.did = Did::Nothing;
                    }
                    self.heard.label = shown_label(&label);
                    self.heard.invite = true;
                    self.counts_from = Some(now);
                    self.screen = Screen::Approval(ApprovalScreen {
                        label: self.heard.label.clone(),
                        device: device.to_string(),
                        elevated,
                        digits: Zeroizing::new(Vec::with_capacity(CODE_DIGITS)),
                        left: APPROVAL_TIMEOUT,
                        takes_keys: false,
                    });
                    if !self.answered {
                        return vec![Effect::RaiseWindow];
                    }
                }
            }
            HostEvent::SessionActive { audit_log } => self.session(audit_log, now),
            HostEvent::CommandStarted { .. } => {
                self.heard.counts.command_began();
                if let Screen::Live(live) = &mut self.screen {
                    live.commands = live.commands.saturating_add(1);
                }
            }
            HostEvent::CommandFinished { exit, .. } => self.heard.counts.command_ended(&exit),
            HostEvent::TransferStarted { seq, direction, .. } => {
                self.heard.counts.transfer_began(seq, direction);
            }
            HostEvent::TransferFinished {
                seq, result, size, ..
            } => {
                self.heard.counts.transfer_ended(seq, &result, size);
                if let Screen::Live(live) = &mut self.screen {
                    live.files = self.heard.counts.whole_files();
                }
            }
            HostEvent::AuditLogUnavailable { reason } => {
                self.heard.no_log = Some(shown_line(&reason));
                self.say_the_end_again(now);
            }
            // The request is withdrawn. The screen waits for `InviteSpent`: this
            // is `HostDisconnected` for a wrong code as well.
            HostEvent::SessionEnded { reason } => {
                self.answered = true;
                self.heard.end = Some((reason, now));
                self.say_the_end_again(now);
            }
            HostEvent::RelayFailed { error } => {
                // The host core sends it only without a helper. If one were
                // there, this must not take the way out from the screen.
                if matches!(self.screen, Screen::Starting | Screen::Invite(_)) {
                    self.heard.relay_failed = true;
                    self.screen = Screen::Ended(EndedScreen {
                        folder: self.folder_not_opened(),
                        ..EndedScreen::relay_failed(why(&error))
                    });
                }
            }
            HostEvent::InviteSpent { reason } => {
                self.heard.spent = Some(reason);
                if self.host == HostIs::Running {
                    self.host = HostIs::Over;
                }
                let ends_here = match &self.screen {
                    Screen::Invite(invite) => matches!(invite.state, InviteState::Ready { .. }),
                    Screen::Approval(_) | Screen::Live(_) => true,
                    Screen::Ended(_) => self.end_is_early(),
                    _ => false,
                };
                if ends_here {
                    self.screen = Screen::Ended(self.end(now));
                }
            }
            // Only rows of the live view, which has them already.
            HostEvent::CommandOutput { .. } | HostEvent::InfoSent { .. } => {}
        }
        // For a session that goes on behind the end screen, until the host is
        // closed.
        if let Screen::Ended(ended) = &mut self.screen {
            ended.summary = self.heard.summary(now);
        }
        Vec::new()
    }

    /// Takes what a person did. Nothing happens if the control it comes from is
    /// not offered or not enabled: whatever the window sends, what it may do is
    /// decided here.
    pub fn action(&mut self, action: Action, now: Instant) -> Vec<Effect> {
        self.watching_the_rows(now, |app| {
            let mut effects = app.act(action, now);
            effects.extend(app.drops_what_was_left_behind());
            effects.extend(app.follows_the_screen());
            effects.extend(app.looks_for_sessions_again(now));
            effects
        })
    }

    fn act(&mut self, mut action: Action, now: Instant) -> Vec<Effect> {
        // Before anything can refuse it: a paste is wiped whether it counts or
        // not. No test can look at memory that was given back.
        let paste = Zeroizing::new(match &mut action {
            Action::PasteCode(text)
            | Action::RelayAddressIs(text)
            | Action::PersonIs(text)
            | Action::OwnNameIs(text)
            | Action::ContinueRelay { address: text, .. } => std::mem::take(text),
            _ => String::new(),
        });
        self.refresh(now);
        if let Some(control) = action.control() {
            let usable = Offer {
                control,
                enabled: true,
            };
            if !action.belongs_on(&self.screen) || !self.offers().contains(&usable) {
                return Vec::new();
            }
        }
        match action {
            Action::GetHelp | Action::NewInvite => self.get_help(),
            // What was heard of the host stays until the next one: if the driver fails,
            // the end screen speaks of it again.
            Action::BackToStart => {
                let first = self.first_screen();
                self.show(first);
                Vec::new()
            }
            Action::ShowSession(_) | Action::EndSession(_) if self.helping.holds_presses(now) => {
                Vec::new()
            }
            Action::EndSession(name) => self.ends_on_start(name, now),
            Action::ShowSession(name) => {
                self.show_session(name, now);
                Vec::new()
            }
            Action::CopySetupText => vec![Effect::WantSetupText],
            Action::PersonIs(_) => {
                self.person_is(&paste);
                Vec::new()
            }
            Action::OwnNameIs(_) => {
                self.own_name_is(&paste);
                Vec::new()
            }
            Action::Connect { invite } => self.connect(&invite),
            Action::HideCode(is_hidden) => {
                self.hides_the_code(is_hidden);
                Vec::new()
            }
            Action::CopyAgentSentence => self.copies_the_sentence(),
            Action::EndAndClose => self.ends_and_closes(now),
            Action::LetGoOnAndClose => self.closes(),
            Action::GiveHelp | Action::NewSession => {
                self.give_help();
                Vec::new()
            }
            Action::ChangeRelay => {
                self.change_relay();
                Vec::new()
            }
            Action::UseSetupText => {
                self.use_setup_text();
                Vec::new()
            }
            Action::RelayAddressIs(_) => self.address_is(&paste),
            Action::ContinueRelay { token, .. } => self.continue_relay(&paste, &token),
            Action::TryAgain => self.tries_again(),
            Action::StoreAnyway => self.store_anyway(now),
            Action::Cancel if matches!(self.screen, Screen::HelperRelay(_)) => {
                self.cancels_the_check()
            }
            Action::Cancel if matches!(self.screen, Screen::Connecting(_)) => {
                self.cancels_the_start()
            }
            // Of a panel that asks.
            Action::Cancel if matches!(self.screen, Screen::Settings(_)) => {
                self.show_settings();
                Vec::new()
            }
            Action::Cancel => {
                self.host = HostIs::Ending;
                self.has_done(Did::Disconnected);
                let first = self.first_screen();
                self.show(first);
                vec![Effect::Disconnect]
            }
            Action::CopyInvite => self.copy_invite(now),
            Action::Digit(digit) => {
                self.edit_digits(|digits| {
                    if digit < 10 && digits.len() < CODE_DIGITS {
                        digits.push(digit);
                    }
                });
                Vec::new()
            }
            Action::EraseDigit => {
                self.edit_digits(|digits| {
                    digits.pop();
                });
                Vec::new()
            }
            Action::PasteCode(_) => {
                if let Some(pasted) = pasted_code(&paste) {
                    self.edit_digits(|digits| {
                        digits.clear();
                        digits.extend(pasted.iter());
                    });
                }
                Vec::new()
            }
            Action::ClickInWindow => {
                if let Screen::Approval(approval) = &mut self.screen
                    && !approval.takes_keys
                {
                    approval.takes_keys = true;
                    self.raise();
                }
                Vec::new()
            }
            Action::Allow => self.allow(),
            Action::Deny => self.deny(),
            // A helper's session is in view only where there is no host.
            Action::Disconnect => match self.ends_the_one_in_view(now) {
                Some(effects) => effects,
                None => self.disconnect(Did::Disconnected),
            },
            Action::Scrolled { at_end: false, top } => self.scrolled_up(top),
            Action::Scrolled { at_end: true, top } => self.scrolled_to_end(top),
            Action::FollowEnd => self.follow_end(),
            Action::CloseWindow | Action::Close => self.close(),
            Action::Window(presence) => {
                self.watch.window(presence, now);
                Vec::new()
            }
            Action::CopyPath => self.copy_path(now),
            Action::ShowLogFolder => vec![Effect::ShowFolder(self.start.log_folder.clone())],
            Action::SetLanguage(language) => {
                if language == self.language {
                    return Vec::new();
                }
                self.language = language;
                self.raise();
                self.refreshes_work(now);
                vec![Effect::StoreLanguage(language)]
            }
            Action::PasteSetup(text) => self.take_setup(&text, now),
            Action::RestartElevated => {
                self.elevating = true;
                self.says(Vec::new());
                vec![Effect::RestartElevated]
            }
            Action::OpenSettings => {
                self.show_settings();
                if self.start.elevated {
                    return Vec::new();
                }
                // It can have been removed or come by another hand since the last look.
                vec![Effect::LookAtCommandLine]
            }
            Action::LeaveSettings => {
                if let Screen::HelperRelay(screen) = &self.screen {
                    self.leaves_the_relay(screen.came_from);
                    return Vec::new();
                }
                if self.setup_is_for_the_relay() {
                    self.back_to_the_relay();
                    return Vec::new();
                }
                let is_within = match &self.screen {
                    Screen::Settings(settings) => settings.command_line.is_panel(),
                    screen => matches!(screen, Screen::Setup(setup) if setup.replacing),
                };
                if is_within {
                    self.show_settings();
                } else {
                    let first = self.first_screen();
                    self.show(first);
                }
                Vec::new()
            }
            Action::ReplaceSetup => {
                self.show_setup(true);
                Vec::new()
            }
            Action::ForgetSetup => {
                self.asks_the_disk(Order::Forget, now);
                vec![Effect::ForgetSetup]
            }
            Action::SetUpCommandLine => {
                self.ask_about_the_set_up();
                Vec::new()
            }
            Action::ConfirmSetUp => {
                let may_replace = matches!(
                    &self.screen,
                    Screen::Settings(SettingsScreen {
                        command_line: CommandLine::Asking { replaces: true, .. },
                        ..
                    })
                );
                self.asks_the_disk(Order::SetUp, now);
                vec![Effect::SetUpCommandLine { may_replace }]
            }
            Action::RemoveCommandLine | Action::ConfirmRemove => {
                let although_other = action == Action::ConfirmRemove;
                self.asks_the_disk(Order::Remove, now);
                vec![Effect::RemoveCommandLine { although_other }]
            }
            Action::CopyLine => self.copy_line(now),
        }
    }

    /// Lets time pass, about once a second.
    ///
    /// A host whose window should draw and does not is told to disconnect after
    /// [`VIEW_DEADLINE`](crate::VIEW_DEADLINE) of counted time. Counted is the
    /// time in which the window was asked to draw, up to a tick, or to the moment
    /// it goes away, that comes at most [`TICK_GAP`](crate::TICK_GAP) after the
    /// tick before.
    ///
    /// When the window comes back, a missing frame that is not late yet gets the
    /// whole time once more, and only once: so it is late before twice the
    /// deadline of counted time. The first tick after that says so, also if the
    /// window is away by then. Ticks that are all further apart count nothing and
    /// end nothing, so they have to come from something that never waits for the
    /// window.
    pub fn tick(&mut self, now: Instant) -> Vec<Effect> {
        self.refresh(now);
        if self.watch.tick(now) {
            return self.window_could_not_show(now);
        }
        Vec::new()
    }

    /// The window drew a frame of this revision, and this is what the system says
    /// of the window. Every frame says so.
    ///
    /// It changes nothing that is shown, the time included, or each frame would
    /// ask for the next.
    pub fn drawn(&mut self, revision: u64, presence: Presence, now: Instant) {
        self.watch.window(presence, now);
        // A frame of what was not there yet is none.
        if revision <= self.revision {
            self.watch.drew(revision, now);
        }
    }

    /// The window takes nothing any more: what is sent to it finds no place. That
    /// ends the session like a frame that does not come, and as little as that
    /// one while the window is away or frames are not watched.
    pub fn window_is_full(&mut self, now: Instant) -> Vec<Effect> {
        self.refresh(now);
        if !self.watch.expects_frames() {
            return Vec::new();
        }
        self.window_could_not_show(now)
    }

    /// Whether a session ends if the window should draw and does not. False only
    /// on a system that gives no signal for it, which the settings then say.
    #[must_use]
    pub fn watches_frames(&self) -> bool {
        self.watch.is_on()
    }

    /// Whether the end screen came of the watch over the window, which puts it up
    /// before the host core says how the host ended, and the host can still say so.
    fn end_is_early(&self) -> bool {
        matches!(self.screen, Screen::Ended(_))
            && self.host == HostIs::Ending
            && self.end_shown_early
    }

    /// Makes an end screen that came early again of what has been heard since, so
    /// that it does not go on naming the window if something else ended the host,
    /// also if the last word never comes. Only that word, and a host that is closed,
    /// say that it is over.
    fn say_the_end_again(&mut self, now: Instant) {
        if self.end_is_early() {
            self.screen = Screen::Ended(self.end(now).not_known_closed());
        }
    }

    /// Ends a host whose window is no live view. One that was told to disconnect,
    /// or is over, is not told again.
    fn window_could_not_show(&mut self, now: Instant) -> Vec<Effect> {
        if self.host != HostIs::Running {
            return Vec::new();
        }
        let effects = self.disconnect(Did::WindowCouldNotShow);
        // The live view shows what still comes. Any other screen would go on
        // offering what only a host that runs can do.
        if matches!(
            self.screen,
            Screen::Starting | Screen::Invite(_) | Screen::Approval(_)
        ) {
            self.end_shown_early = true;
            self.screen = Screen::Ended(self.end(now).not_known_closed());
        }
        effects
    }

    fn disconnect(&mut self, did: Did) -> Vec<Effect> {
        self.host = HostIs::Ending;
        self.has_done(did);
        if let Screen::Live(live) = &mut self.screen {
            live.disconnecting = true;
        }
        self.raise();
        vec![Effect::Disconnect]
    }

    /// Keeps what was done as the cause of the end, if it can be. Of a request
    /// that is only what was done first, and by the person only while it was open.
    fn has_done(&mut self, did: Did) {
        let can_be = match &self.screen {
            Screen::Approval(approval) => {
                let open = !approval.left.is_zero() || did == Did::WindowCouldNotShow;
                open && self.heard.did == Did::Nothing
            }
            // It has its sentence already.
            Screen::Ended(_) => false,
            _ => true,
        };
        if can_be && self.heard.end.is_none() {
            self.heard.did = did;
        }
    }

    /// Takes what the helper's task found. While there is a host that changes what is
    /// known and nothing that is shown.
    pub fn helper(&mut self, report: HelperReport, now: Instant) -> Vec<Effect> {
        self.refresh(now);
        self.helping.relay.asks_now = false;
        self.watching_the_rows(now, |app| {
            let mut effects = match report {
                HelperReport::Listed(listed) => {
                    app.helping.found(listed);
                    app.show_sessions();
                    Vec::new()
                }
                HelperReport::Checked { number, outcome } => app.is_checked(number, outcome, now),
                HelperReport::Started { number, result } => {
                    app.is_started(number, result, now);
                    Vec::new()
                }
                HelperReport::Waited { name, outcome } => app.is_decided(name, outcome, now),
                HelperReport::State { name, state, code } => app.is_so(name, state, code, now),
                HelperReport::Log { name, found } => {
                    app.log_is(name, found, now);
                    Vec::new()
                }
                HelperReport::Records {
                    name,
                    records,
                    now_ms,
                    caught_up,
                } => {
                    app.log_says(name, &records, now_ms, caught_up, now);
                    Vec::new()
                }
                HelperReport::LogStops { name, path } => {
                    app.log_stops(name, path, now);
                    Vec::new()
                }
                HelperReport::EndAnswered { name, result } => {
                    app.end_is_answered(name, result, now);
                    Vec::new()
                }
                HelperReport::Over { name, why } => {
                    app.is_over(name, why, now);
                    Vec::new()
                }
            };
            effects.extend(app.closes_once_all_are_over());
            effects.extend(app.follows_the_screen());
            effects
        })
    }

    /// Nobody carries out the helper's orders any more: answers all that were given, as if
    /// they had reached nobody. Of the sessions that are known nothing more is heard.
    pub(crate) fn helpers_task_has_failed(&mut self, now: Instant) -> Vec<Effect> {
        let helping = &self.helping;
        let listed = helping.listed_as_silent();
        let entered = helping.relay.entered.as_ref().map(|one| one.number);
        let checked = entered.map(|number| HelperReport::Checked {
            number,
            outcome: reach_client::Checked::NotAsked(Trouble::Other),
        });
        let started = helping.session.starts.map(|number| HelperReport::Started {
            number,
            result: Err(StartFailed::Silent),
        });
        let ends = helping.told_to_end().into_iter();
        let ends = ends.map(|name| HelperReport::EndAnswered {
            name,
            result: Err(EndFailed::NoAnswer),
        });
        let mut reports = vec![HelperReport::Listed(listed)];
        reports.extend(checked.into_iter().chain(started).chain(ends));
        let effects = reports.into_iter();
        effects
            .flat_map(|report| self.helper(report, now))
            .collect()
    }

    /// Does this, and holds the presses on the list if its rows stand somewhere else
    /// afterwards. On a Start that has just come none was anywhere before.
    fn watching_the_rows(
        &mut self,
        now: Instant,
        does: impl FnOnce(&mut Self) -> Vec<Effect>,
    ) -> Vec<Effect> {
        let before = match &self.screen {
            Screen::Start(start) => Some((self.language, start.clone())),
            _ => None,
        };
        let effects = does(self);
        self.says_who_did_not_end(now);
        if let (Some((language, before)), Screen::Start(start)) = (before, &self.screen)
            && (language != self.language || !start.keeps_the_rows_of(&before))
        {
            self.helping.moved(now);
        }
        effects
    }

    /// Brings the list on Start up to date.
    fn show_sessions(&mut self) {
        if self.host == HostIs::Absent
            && let Screen::Start(start) = &mut self.screen
            && self.helping.show_on(start)
        {
            self.raise();
        }
    }

    /// Has the helper's task go on once both are so, whichever came last: the host is
    /// gone, and the screen is Start. Until then nothing of it may take the place of
    /// what is said of the host.
    fn looks_for_sessions_again(&mut self, now: Instant) -> Vec<Effect> {
        let on_start = matches!(self.screen, Screen::Start(_));
        if self.polls || self.host != HostIs::Absent || !on_start {
            return Vec::new();
        }
        self.polls = true;
        self.show_sessions();
        self.says_what_was_kept(now);
        vec![
            Effect::Helper(HelperOrder::Polls(true)),
            Effect::Helper(HelperOrder::List),
        ]
    }

    /// Starts a host, or asks for the setup text that it takes.
    fn get_help(&mut self) -> Vec<Effect> {
        if !matches!(self.start.setup, SetupAtStart::Ready(_)) {
            self.show_setup(false);
            return Vec::new();
        }
        self.host = HostIs::Running;
        self.had_host = true;
        self.of_host = OfHost::Started;
        self.notes.clear();
        self.heard = Heard::default();
        self.end_shown_early = false;
        self.watch.forget();
        self.show(Screen::Starting);
        let mut effects = vec![Effect::StartHost];
        if std::mem::take(&mut self.polls) {
            effects.push(Effect::Helper(HelperOrder::Polls(false)));
        }
        effects
    }

    /// Setup, with what is wrong with the file that is there.
    fn show_setup(&mut self, replacing: bool) {
        // Whoever comes from the helper's relay sets it right after this. The two ways
        // on from that Setup take it, and a late disk that leads to Start leaves it
        // behind: then the setup text of a host person would go to the helper's relay.
        self.helping.relay.behind_setup = None;
        self.show(Screen::Setup(SetupScreen {
            problems: self.unusable_file(),
            replacing,
        }));
    }

    /// Takes what came of an effect.
    pub fn report(&mut self, report: Report, now: Instant) -> Vec<Effect> {
        let was_at_start = matches!(self.screen, Screen::Start(_));
        self.watching_the_rows(now, |app| {
            let mut effects = app.take_report(report, now);
            // Nobody pressed anything for that now: a press can be on its way to what was
            // there before.
            if !was_at_start && matches!(app.screen, Screen::Start(_)) {
                app.helping.moved(now);
            }
            effects.extend(app.drops_what_was_left_behind());
            effects.extend(app.follows_the_screen());
            effects.extend(app.stores_what_waits(now));
            effects.extend(app.looks_for_sessions_again(now));
            effects
        })
    }

    fn take_report(&mut self, report: Report, now: Instant) -> Vec<Effect> {
        self.refresh(now);
        match report {
            Report::StartFailed(error) => match self.screen {
                Screen::Starting => {
                    let mut ended = EndedScreen::start_failed(&error, &self.start.log_folder);
                    // Not if that very folder is what there is to complain of.
                    if !ended.detail.contains(&path(&self.start.log_folder)) {
                        ended.folder = self.folder_not_opened();
                    }
                    self.host = HostIs::Absent;
                    if self.of_host == OfHost::Started {
                        self.of_host = OfHost::Nothing;
                    }
                    self.show(Screen::Ended(ended));
                    Vec::new()
                }
                Screen::Start(_) | Screen::Closing => self.host_is_over(HostIs::Absent, now),
                // It said something, so it did start.
                _ => Vec::new(),
            },
            Report::HostClosed { in_time } => {
                let expected =
                    self.host != HostIs::Running || matches!(self.screen, Screen::Ended(_));
                match (expected, in_time) {
                    (true, true) => self.host_is_over(HostIs::Absent, now),
                    (true, false) => self.host_is_over(HostIs::Overdue, now),
                    // It died without a word, or this is of a host before it. As
                    // that cannot be told from here, it is made true.
                    (false, true) => {
                        self.host_is_over(HostIs::Ending, now);
                        vec![Effect::Disconnect]
                    }
                    // Only a host that is to end can be late. The screen of any
                    // other keeps its way out.
                    (false, false) => Vec::new(),
                }
            }
            // There is no sentence for either; see the variants.
            Report::LanguageStored(_) | Report::HelperNameStored(_) => Vec::new(),
            Report::FolderShown(shown) => {
                self.folder_shown(shown);
                Vec::new()
            }
            Report::SetupStored(stored) => {
                if self.is_answered(Order::Store) {
                    match stored {
                        Ok(relay) => {
                            self.start.setup = SetupAtStart::Ready(relay);
                            // Whatever others write there, this one is in force now.
                            let beside = &mut self.start.beside;
                            beside.retain(|one| one.sentence != Text::BesideCanBeChanged);
                            self.is_stored();
                        }
                        Err(said) => self.is_not_stored(&said),
                    }
                }
                Vec::new()
            }
            Report::SetupForgotten {
                failed: why,
                setup,
                beside,
            } => {
                if self.is_answered(Order::Forget) {
                    self.start.setup = setup;
                    self.start.beside = beside;
                    self.helping.relay.checked = None;
                    self.is_forgotten(why.as_deref());
                }
                Vec::new()
            }
            Report::Elevation(elevation) => self.elevation(elevation),
            Report::CommandLineIs(now) => {
                if self.start.elevated {
                    return Vec::new();
                }
                self.start.command_line = now.clone();
                // A panel stays: it is what the person is reading, or an answer.
                if let Screen::Settings(settings) = &mut self.screen
                    && !settings.command_line.is_panel()
                {
                    settings.command_line = now;
                    self.raise();
                }
                Vec::new()
            }
            Report::CommandLineSetUp(done) => {
                if self.is_answered(Order::SetUp) {
                    self.is_set_up(done);
                }
                Vec::new()
            }
            Report::CommandLineRemoved(removed) => {
                if self.is_answered(Order::Remove) {
                    self.is_removed(removed);
                }
                Vec::new()
            }
        }
    }

    /// The panel that says what will happen, with both paths.
    fn ask_about_the_set_up(&mut self) {
        let CommandLine::Offered {
            shipped,
            target,
            replaces,
            ..
        } = &self.start.command_line
        else {
            return;
        };
        self.show_command_line(CommandLine::Asking {
            shipped: shipped.clone(),
            target: target.clone(),
            replaces: *replaces,
            changes: match self.start.search_path {
                SearchPath::Changed => Text::CommandLineChangesPath,
                SearchPath::ByHand { .. } => Text::CommandLineChangesNoFiles,
            },
        });
    }

    fn is_set_up(&mut self, done: Result<SetUp, String>) {
        if matches!(done, Ok(SetUp::FileCame)) {
            self.asks_again();
            return;
        }
        let (line_to_add, note) = match self.start.search_path {
            SearchPath::Changed => (None, Some(Text::CommandLineOpenTerminal)),
            SearchPath::ByHand { line, note } => (Some(line), Some(note)),
        };
        self.show_command_line(match done {
            Ok(done) => CommandLine::Done {
                done: (done == SetUp::Done).then_some(Text::CommandLineDone),
                line_to_add,
                note,
                copied: false,
            },
            Err(said) => not_done(Text::CommandLineFailed, &said),
        });
    }

    /// A file came to the target after the person was told that none is there.
    fn asks_again(&mut self) {
        if !matches!(self.screen, Screen::Settings(_)) {
            // They went on, and cannot be asked there. That it was not done is said.
            self.says(vec![Problem {
                of: None,
                sentence: Text::CommandLineFailed,
                rows: Vec::new(),
            }]);
            return;
        }
        // What was found since. If that is nothing to set up, the settings say why.
        let found = self.start.command_line.clone();
        self.show_command_line(found);
        self.ask_about_the_set_up();
    }

    fn is_removed(&mut self, removed: Result<Removed, String>) {
        self.show_command_line(match (removed, &self.start.command_line) {
            (Ok(Removed::Gone), _) => CommandLine::Removed,
            (Ok(Removed::OtherContent), CommandLine::Offered { target, .. }) => {
                let target = target.clone();
                CommandLine::AskingToRemoveOther { target }
            }
            // The program beside the app went in the same moment. The settings say so.
            (Ok(Removed::OtherContent), now) => now.clone(),
            (Err(said), _) => not_done(Text::CommandLineNotRemoved, &said),
        });
    }

    /// Shows this in the settings. A person who went on from there, which they can once
    /// the disk is late, hears of a failure where they are.
    fn show_command_line(&mut self, now: CommandLine) {
        let mut problems = Vec::new();
        match (&mut self.screen, now) {
            (Screen::Settings(settings), now) => settings.command_line = now,
            (_, CommandLine::Failed(Note { sentence, rows })) => problems.push(Problem {
                of: None,
                sentence,
                rows,
            }),
            _ => {}
        }
        self.says(problems);
    }

    fn copy_line(&mut self, now: Instant) -> Vec<Effect> {
        let Screen::Settings(settings) = &mut self.screen else {
            return Vec::new();
        };
        let CommandLine::Done {
            line_to_add: Some(line),
            copied,
            ..
        } = &mut settings.command_line
        else {
            return Vec::new();
        };
        *copied = true;
        let effects = vec![Effect::CopyText(line)];
        self.copied_at = Some(now);
        self.raise();
        effects
    }

    /// Goes on, or ends for the one that was started. Of an answer that nobody waits
    /// for nothing is believed.
    fn elevation(&mut self, elevation: Elevation) -> Vec<Effect> {
        if !self.elevating {
            return Vec::new();
        }
        let problems = match elevation {
            // It goes on counting as asked: until the window is closed no host may
            // be started beside the other app.
            // Sessions of a helper go on without a word: that one lists them.
            Elevation::Started => return self.closes(),
            // They know that they did.
            Elevation::Refused => Vec::new(),
            Elevation::Failed(said) => vec![failed(Text::RestartFailed, &said)],
        };
        self.elevating = false;
        if !matches!(self.screen, Screen::Start(_)) {
            for problem in &problems {
                self.keep_for_start(problem.clone());
            }
        }
        self.says(problems);
        Vec::new()
    }

    /// Whatever drives the app has failed: no event comes any more, some may be
    /// lost, and no time passes, so nobody would see that the window hangs. From
    /// now on nothing can be started, and closing is what is left. The host has
    /// been told to disconnect; [`Report::HostClosed`] is still to come.
    ///
    /// The end screen says only what was heard: one that was made of the end stays
    /// as it is. Of any other host it says what was heard and what is known to
    /// have been done here, and nothing that a lost event could make untrue. Each
    /// says besides why no other invite can be made.
    ///
    /// Where nothing is held of any host, and a session of the helper is or was known, it
    /// denies none. It says that one may still run if one was told to end and nobody said
    /// that it has. Beside what is said of a host there is no word of such a session: it
    /// would be read as said of the host's.
    ///
    /// The helper's task is told to let go of what it has of a relay and of a start.
    pub fn driver_has_failed(&mut self, now: Instant) -> Vec<Effect> {
        if self.driver_failed {
            return Vec::new();
        }
        self.refresh(now);
        self.driver_failed = true;
        // Nothing is stored any more that the helper's task might still have checked.
        let mut effects = self.drops_the_entered();
        let session = &self.helping.session;
        let start = session
            .starts
            .map(|number| HelperOrder::CancelStart { number });
        let view = session.in_view.map(|_| HelperOrder::InView(None));
        effects.extend(start.into_iter().chain(view).map(Effect::Helper));
        self.ends_with_the_driver(now);
        effects
    }

    fn ends_with_the_driver(&mut self, now: Instant) {
        let beside_sessions = self.end_beside_sessions();
        // Nor does anybody hear what comes of a start or of a session.
        self.helping.lets_go_of_all();
        self.raise();
        // Of a host that is closed all events came.
        self.heard.cut_off = self.host != HostIs::Absent && !self.heard.has_ended();
        if matches!(self.host, HostIs::Running | HostIs::Over) {
            self.host = HostIs::Ending;
        }
        match &mut self.screen {
            Screen::Closing | Screen::AlreadyOpen => return,
            // It was made of the end that was heard, or of the failure of the
            // relay or of the start, or its host is closed. The derivation cannot
            // make all of those again: it knows no words of an error.
            Screen::Ended(ended) if !self.heard.cut_off => {
                ended.no_other_invite = Some(Text::NoOtherInvite);
                return;
            }
            _ => {}
        }
        if let Some(ended) = beside_sessions {
            self.screen = Screen::Ended(ended);
            return;
        }
        let ended = self.end(now);
        self.screen = Screen::Ended(match self.host {
            HostIs::Absent => ended.closed(),
            HostIs::Overdue => ended.not_closed(),
            HostIs::Running | HostIs::Over | HostIs::Ending => ended.not_known_closed(),
        });
    }

    /// Takes a pasted setup text, or says why it is none. Nothing of it is kept.
    fn take_setup(&mut self, text: &str, now: Instant) -> Vec<Effect> {
        match RelaySetup::decode(text) {
            Ok(setup) if self.setup_is_for_the_relay() => self.takes_apart(setup),
            Ok(setup) => {
                self.asks_the_disk(Order::Store, now);
                vec![Effect::StoreSetup(setup.encode())]
            }
            // The field is empty after each "Continue". So nothing is what comes of one
            // press too many, and what is said of the text before it stays. The model
            // decides that and not the window, which only it tells what is said.
            Err(_) if text.is_empty() && self.problems().is_some_and(|said| !said.is_empty()) => {
                Vec::new()
            }
            Err(error) => {
                self.says(vec![Problem {
                    of: None,
                    sentence: sentence(&error),
                    rows: Vec::new(),
                }]);
                Vec::new()
            }
        }
    }

    fn asks_the_disk(&mut self, order: Order, now: Instant) {
        self.asked = Some(Asked {
            order,
            at: now,
            is_late: false,
        });
        self.says(Vec::new());
    }

    /// The disk has answered this, sooner or later. False if nobody waits for it: then
    /// it is not known what the answer is of.
    fn is_answered(&mut self, order: Order) -> bool {
        self.asked.take_if(|asked| asked.order == order).is_some()
    }

    /// With another setup in force the app is where it starts with that one, wherever
    /// the person went while the disk was late. Not if the driver has failed
    /// meanwhile, nor if a relay that they have entered is stored right after this, which
    /// takes its place. Whoever is still entering one comes to Start too: it names the
    /// relay, which never changes without a word.
    fn starts_over(&mut self) {
        if self.stays_for_its_turn() {
            self.says(Vec::new());
            return;
        }
        // Nobody goes back from a Setup that is left like this. `show_setup` clears it too;
        // if neither did, a host person's setup text would go to the helper's relay.
        self.helping.relay.behind_setup = None;
        if self.problems().is_some() {
            self.screen = self.first_screen();
        }
        self.raise();
    }

    /// Start, with what was kept for it.
    fn first_screen(&mut self) -> Screen {
        let (sessions, more) = self.helping.rows();
        let mut problems = std::mem::take(&mut self.for_start);
        problems.extend(self.that_some_did_not_end());
        Screen::Start(StartScreen {
            problems,
            sessions,
            more,
            ..first_screen(&self.start)
        })
    }

    /// Goes on with what was found after "Forget". If something of the text may still
    /// be there, that is said where the person asked for it, as long as those are the
    /// settings of a relay, and else on top of what the app starts with.
    fn is_forgotten(&mut self, why: Option<&str>) {
        let has_relay = matches!(self.start.setup, SetupAtStart::Ready(_));
        if why.is_some() && has_relay && matches!(self.screen, Screen::Settings(_)) {
            self.show_settings();
        } else {
            self.starts_over();
        }
        if let Some(why) = why {
            let why = failed(Text::SetupNotForgotten, why);
            match self.problems() {
                Some(problems) => problems.insert(0, why),
                None => self.keeps_for_start(vec![why]),
            }
        }
    }

    /// What went wrong, on the screens that are there without a host.
    fn problems(&mut self) -> Option<&mut Vec<Problem>> {
        match &mut self.screen {
            Screen::Setup(setup) => Some(&mut setup.problems),
            Screen::Settings(settings) => Some(&mut settings.problems),
            Screen::Start(start) => Some(&mut start.problems),
            Screen::HelperRelay(relay) => Some(&mut relay.problems),
            Screen::Prepare(prepare) => Some(&mut prepare.problems),
            _ => None,
        }
    }

    /// Says this there, in place of what was said before. The helper's relay goes on
    /// saying what is wrong with the file, since nothing else there does.
    fn says(&mut self, mut now: Vec<Problem>) {
        if matches!(self.screen, Screen::HelperRelay(_)) {
            now.splice(0..0, self.unusable_file());
        }
        match self.problems() {
            Some(problems) => *problems = now,
            None => self.keeps_for_start(now),
        }
        self.raise();
    }

    fn show_settings(&mut self) {
        self.show(Screen::Settings(SettingsScreen {
            relay: match &self.start.setup {
                SetupAtStart::Ready(relay) => Some(relay.clone()),
                SetupAtStart::Missing | SetupAtStart::Problem(_) => None,
            },
            beside: self.start.beside.clone(),
            log_folder: path(&self.start.log_folder),
            folder_copied: false,
            command_line: self.start.command_line.clone(),
            version: self.start.version,
            frames_watched: self.watches_frames(),
            problems: Vec::new(),
        }));
    }

    /// Says where the folder is if it could not be shown, on the screens that have
    /// the button.
    fn folder_shown(&mut self, shown: Result<(), String>) {
        if self.start.shows_folder != ShowsFolder::Yes {
            // Nobody was asked to.
            return;
        }
        let note = shown.err().map(|said| Note {
            sentence: Text::FolderNotShown,
            rows: vec![path(&self.start.log_folder), shown_line(&said)],
        });
        let place = match &mut self.screen {
            Screen::Live(live) => &mut live.folder,
            Screen::Ended(ended) => &mut ended.folder,
            Screen::Settings(settings) => {
                // In place of the one before. What is said of something else stays.
                settings
                    .problems
                    .retain(|problem| problem.sentence != Text::FolderNotShown);
                settings.problems.extend(note.map(|note| Problem {
                    of: None,
                    sentence: note.sentence,
                    rows: note.rows,
                }));
                self.raise();
                return;
            }
            // It has no place for that, and Start is the next one that has.
            Screen::Work(_) => {
                if let Some(Note { sentence, rows }) = note {
                    self.keep_for_start(Problem {
                        of: None,
                        sentence,
                        rows,
                    });
                }
                return;
            }
            _ => return,
        };
        if note.is_some() || place.is_some() {
            *place = note;
            self.raise();
        }
    }

    fn scrolled_up(&mut self, top: Option<RowId>) -> Vec<Effect> {
        if let Some(view) = self.view_on_screen() {
            view.stand_still(top);
            self.raise();
        }
        Vec::new()
    }

    fn scrolled_to_end(&mut self, top: Option<RowId>) -> Vec<Effect> {
        let view = self.view_on_screen();
        if view.is_some_and(|view| view.scrolled_to_end(top)) {
            self.raise();
        }
        Vec::new()
    }

    fn follow_end(&mut self) -> Vec<Effect> {
        if self.view_on_screen().is_some_and(View::follow_end) {
            self.raise();
        }
        Vec::new()
    }

    fn raise(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }

    fn show(&mut self, screen: Screen) {
        self.screen = screen;
        self.says_if_late();
        self.raise();
    }

    /// Says on a screen that has just come, or on the one that is there when the time is
    /// over, that the disk is late. Each answer puts something else in the place of all
    /// that is said, so this goes with it.
    fn says_if_late(&mut self) {
        if self.asked.as_ref().is_some_and(|asked| asked.is_late)
            && let Some(problems) = self.problems()
        {
            let late = Problem {
                of: None,
                sentence: Text::DiskIsLate,
                rows: Vec::new(),
            };
            problems.insert(0, late);
        }
    }

    /// Brings what the screen shows of the time up to date.
    fn refresh(&mut self, now: Instant) {
        // It can hold much, and nothing brings it back once its screen is gone.
        if !matches!(self.screen, Screen::Live(_)) {
            self.view = None;
        }
        if let Some(view) = &mut self.view {
            view.set_time(now);
        }
        if let Some(asked) = &mut self.asked
            && !asked.is_late
            && now.saturating_duration_since(asked.at) >= DISK_ANSWERS_WITHIN
        {
            asked.is_late = true;
            self.says_if_late();
            // That moves the list. Time passes in every call, so it is seen to here.
            if matches!(self.screen, Screen::Start(_)) {
                self.helping.moved(now);
            }
            self.raise();
        }
        let since = |from: Option<Instant>| {
            from.map_or(Duration::ZERO, |from| now.saturating_duration_since(from))
        };
        let passed = since(self.counts_from);
        let mut changed = false;
        let mut set = |old: &mut Duration, new: Duration| {
            changed |= *old != new;
            *old = new;
        };
        match &mut self.screen {
            Screen::Invite(invite) => {
                if let InviteState::Ready { left, .. } = &mut invite.state {
                    set(left, self.expires_in.saturating_sub(passed));
                }
                if self.copied_at.is_some() && since(self.copied_at) >= COPIED_FOR {
                    self.copied_at = None;
                    invite.copied = false;
                    changed = true;
                }
            }
            Screen::Approval(approval) => {
                set(&mut approval.left, APPROVAL_TIMEOUT.saturating_sub(passed));
                if !approval.takes_keys && passed >= KEYS_AFTER {
                    approval.takes_keys = true;
                    changed = true;
                }
            }
            Screen::Live(live) => set(&mut live.since, passed),
            Screen::Code(code) => {
                if let Some(left) = &mut code.left {
                    set(left, APPROVAL_TIMEOUT.saturating_sub(passed));
                }
            }
            // Also if the order went out before, or the session was not found meanwhile.
            Screen::SessionEnding(ending)
                if ending.failed.is_none() && passed >= END_ANSWERS_WITHIN =>
            {
                ending.failed = Some(EndFailed::NoAnswer);
                ending.may_go_back = true;
                changed = true;
            }
            _ => {}
        }
        let copied_since = self.copied_at.map(|at| now.saturating_duration_since(at));
        if copied_since.is_some_and(|since| since >= COPIED_FOR)
            && let Some(copied) = self.was_copied()
        {
            changed |= std::mem::take(copied);
            self.copied_at = None;
        }
        if changed {
            self.raise();
        }
        self.waits_no_longer_for_an_end(now);
        self.refreshes_work(now);
    }

    /// The invite screen, which the first word of a host that is starting
    /// brings. None once a helper asked, and for a host nobody listens to.
    fn before_the_helper(&mut self) -> Option<&mut InviteScreen> {
        if matches!(self.screen, Screen::Starting) {
            self.copied_at = None;
            self.screen = Screen::Invite(InviteScreen {
                relay: match &self.start.setup {
                    SetupAtStart::Ready(relay) => relay.host_and_port.clone(),
                    SetupAtStart::Missing | SetupAtStart::Problem(_) => Shown::new(),
                },
                state: InviteState::Connecting,
                notes: self.notes.clone(),
                copied: false,
            });
        }
        match &mut self.screen {
            Screen::Invite(invite) => Some(invite),
            _ => None,
        }
    }

    /// Keeps a note for the screens that show it. It comes before the host says
    /// anything of the relay, so as a rule there is no invite screen yet.
    fn note(&mut self, sentence: Text, rows: Vec<Shown>) {
        let note = Note { sentence, rows };
        if let Screen::Invite(invite) = &mut self.screen {
            invite.notes.push(note.clone());
        }
        if let Some(view) = &mut self.view {
            view.note(&note);
        }
        self.notes.push(note);
    }

    fn session(&mut self, audit_log: Option<PathBuf>, now: Instant) {
        self.watch.session_began(now);
        let audit_log = audit_log.as_deref().map(path);
        self.heard.session.get_or_insert_with(|| Session {
            began: now,
            audit_log: audit_log.clone(),
        });
        match &self.screen {
            // The host core asks first. A session it says is active gets its
            // live view and Disconnect whatever it left out.
            Screen::Approval(_) | Screen::Starting | Screen::Invite(_) => {}
            Screen::Ended(_) if self.end_is_early() => {
                self.say_the_end_again(now);
                return;
            }
            // Of a host that was told to end after an unexpected report, that had
            // said its last word already, or that is overdue: the code was sent, the
            // person disconnected, and making the log took longer than a host is
            // waited for.
            Screen::Ended(ended) if ended.summary.is_none() => {
                let summary = self.heard.summary(now);
                self.screen = Screen::Ended(ended.clone().session_began(summary));
                return;
            }
            _ => return,
        }
        self.counts_from = Some(now);
        self.view = Some(View::new(&self.notes, Side::Host, now));
        self.screen = Screen::Live(LiveScreen {
            label: self.heard.label.clone(),
            since: Duration::ZERO,
            commands: 0,
            files: 0,
            disconnecting: self.host == HostIs::Ending,
            audit_log,
            folder: self.folder_not_opened(),
            folder_copied: false,
        });
    }

    /// The path of the folder of the audit logs, if the screen has it, and has it as
    /// it is: a character that is not printed is a sign there, and one that is no
    /// text cannot be written.
    fn path_to_copy(&self) -> Option<&str> {
        let named = |folder: &Option<Note>| folder.as_ref()?.rows.first().cloned();
        let drawn = match &self.screen {
            Screen::Live(live) => named(&live.folder)?,
            Screen::Ended(ended) => named(&ended.folder)?,
            Screen::Settings(settings) => settings.log_folder.clone(),
            _ => return None,
        };
        let exact = self.start.log_folder.to_str()?;
        (drawn.as_str() == exact).then_some(exact)
    }

    fn copy_path(&mut self, now: Instant) -> Vec<Effect> {
        let Some(path) = self.path_to_copy() else {
            return Vec::new();
        };
        let effects = vec![Effect::CopyPath(path.to_owned())];
        if let Some(copied) = self.was_copied() {
            *copied = true;
        }
        self.copied_at = Some(now);
        self.raise();
        effects
    }

    /// Whether the path or the line on this screen was copied just now.
    fn was_copied(&mut self) -> Option<&mut bool> {
        match &mut self.screen {
            Screen::Live(live) => Some(&mut live.folder_copied),
            Screen::Ended(ended) => Some(&mut ended.folder_copied),
            // One of the two is drawn.
            Screen::Settings(settings) => match &mut settings.command_line {
                CommandLine::Done { copied, .. } => Some(copied),
                _ => Some(&mut settings.folder_copied),
            },
            _ => None,
        }
    }

    fn copy_invite(&mut self, now: Instant) -> Vec<Effect> {
        let Screen::Invite(screen) = &mut self.screen else {
            return Vec::new();
        };
        let InviteState::Ready { invite, .. } = &screen.state else {
            return Vec::new();
        };
        let effects = vec![Effect::CopyInvite(invite.clone())];
        screen.copied = true;
        self.copied_at = Some(now);
        self.raise();
        effects
    }

    fn edit_digits(&mut self, edit: impl FnOnce(&mut Vec<u8>)) {
        if let Screen::Approval(approval) = &mut self.screen {
            let before = approval.digits.clone();
            edit(&mut approval.digits);
            if approval.digits != before {
                self.raise();
            }
        }
    }

    /// Answers with the typed code. That there are six digits and that nothing
    /// was answered yet is what enables the control.
    fn allow(&mut self) -> Vec<Effect> {
        let Screen::Approval(approval) = &self.screen else {
            return Vec::new();
        };
        let typed: Zeroizing<String> = Zeroizing::new(
            approval
                .digits
                .iter()
                .filter_map(|digit| char::from_digit(u32::from(*digit), 10))
                .collect(),
        );
        let Ok(code) = typed.parse::<VerificationCode>() else {
            return Vec::new();
        };
        self.answered = true;
        self.heard.code_sent = true;
        self.raise();
        vec![Effect::Decide(Decision::Code(code))]
    }

    /// Refuses. Once the request has its one answer the button is still the way
    /// out of the screen, and then it disconnects.
    fn deny(&mut self) -> Vec<Effect> {
        if self.answered {
            return self.disconnect(Did::Disconnected);
        }
        self.answered = true;
        self.raise();
        self.has_done(Did::Refused);
        vec![Effect::Decide(Decision::Deny)]
    }

    /// Closing the window asks about sessions of the helper that go on without it. With a
    /// host it asks nothing.
    fn close(&mut self) -> Vec<Effect> {
        match self.asks_before_closing() {
            Some(effects) => effects,
            None => self.closes(),
        }
    }

    /// What a helper has begun and nobody is there for any more.
    fn gives_up_what_is_begun(&mut self) -> Vec<Effect> {
        let mut effects = self.cancels_the_check();
        effects.extend(self.cancels_the_start());
        effects
    }

    /// Ends the host first, and the program once it is closed.
    fn closes(&mut self) -> Vec<Effect> {
        let effects = match self.host {
            HostIs::Absent | HostIs::Overdue => {
                let mut effects = self.gives_up_what_is_begun();
                effects.push(Effect::Exit);
                return effects;
            }
            HostIs::Running | HostIs::Over => vec![Effect::Disconnect],
            HostIs::Ending => Vec::new(),
        };
        self.host = HostIs::Ending;
        if !matches!(self.screen, Screen::Closing) {
            self.show(Screen::Closing);
        }
        effects
    }

    /// The host is gone, was waited for long enough, or is told to end because of
    /// a report that nobody expected.
    fn host_is_over(&mut self, host: HostIs, now: Instant) -> Vec<Effect> {
        if self.host == HostIs::Absent {
            return Vec::new();
        }
        self.host = host;
        self.raise();
        let ended = match &self.screen {
            // The person has to learn of one that may still be there, although
            // they wanted to be done; the next close ends the program.
            Screen::Closing if host == HostIs::Overdue => self.end(now),
            Screen::Closing => return vec![Effect::Exit],
            // As a rule its last event has brought the end screen already.
            Screen::Ended(ended) => ended.clone(),
            Screen::Starting | Screen::Invite(_) | Screen::Approval(_) | Screen::Live(_) => {
                self.end(now)
            }
            // Cancelled. Only one that may still be there is worth a word.
            Screen::Start(_) if host == HostIs::Overdue => self.end(now),
            Screen::Start(_)
            | Screen::HelperRelay(_)
            | Screen::Prepare(_)
            | Screen::Connecting(_)
            | Screen::Code(_)
            | Screen::Work(_)
            | Screen::HelperEnded(_)
            | Screen::SessionEnding(_)
            | Screen::LeaveRunning(_)
            | Screen::Setup(_)
            | Screen::Settings(_)
            | Screen::AlreadyOpen => return Vec::new(),
        };
        self.screen = Screen::Ended(match host {
            HostIs::Overdue => ended.not_closed(),
            HostIs::Absent => ended.closed(),
            HostIs::Running | HostIs::Over | HostIs::Ending => ended.not_known_closed(),
        });
        Vec::new()
    }

    /// Where the folder of the audit logs is, in an app that does not open it.
    fn folder_not_opened(&self) -> Option<Note> {
        (self.start.shows_folder == ShowsFolder::Elevated).then(|| Note {
            sentence: Text::FolderNotOpenedElevated,
            rows: vec![path(&self.start.log_folder)],
        })
    }

    /// The end screen, from the screen that is shown and what was heard.
    fn end(&self, now: Instant) -> EndedScreen {
        let until = self.heard.end.map_or(now, |(_, at)| at);
        let passed = self
            .counts_from
            .map_or(Duration::ZERO, |from| until.saturating_duration_since(from));
        // The host core counts from before it sent the request, and that can have
        // waited this long for a place in the channel.
        let time_over = passed.saturating_add(EVENT_SEND_TIMEOUT) >= APPROVAL_TIMEOUT;
        EndedScreen {
            folder: match &self.screen {
                Screen::Live(live) => live.folder.clone(),
                Screen::Ended(ended) => ended.folder.clone(),
                _ => self.folder_not_opened(),
            },
            no_other_invite: self.driver_failed.then_some(Text::NoOtherInvite),
            ..self.heard.ended(time_over, now)
        }
    }
}

/// Start, whatever is stored, before anything is known of sessions.
fn first_screen(start: &Start) -> StartScreen {
    StartScreen {
        relay: match &start.setup {
            SetupAtStart::Ready(relay) => RelayAtStart::Ready(relay.clone()),
            SetupAtStart::Missing => RelayAtStart::Missing,
            SetupAtStart::Problem(problem) => RelayAtStart::Problem(problem.clone()),
        },
        elevated: start.elevated,
        give_help: if start.elevated {
            GiveHelp::Elevated
        } else {
            GiveHelp::Offered
        },
        sessions: Vec::new(),
        more: 0,
        problems: Vec::new(),
    }
}

/// What could not be done with the setup text, and what the system said.
fn failed(sentence: Text, said: &str) -> Problem {
    Problem {
        of: None,
        sentence,
        rows: vec![shown_line(said)],
    }
}

/// The same of the command-line program.
fn not_done(sentence: Text, said: &str) -> CommandLine {
    CommandLine::Failed(Note {
        sentence,
        rows: vec![shown_line(said)],
    })
}

/// A path the host core names, whole. By the rule for names, which is stricter
/// than the one for a line: a blank that would make it another path leaves a
/// sign. A command can have chosen the last part of it.
pub(crate) fn path(path: &Path) -> Shown {
    shown_name(&path.to_string_lossy())
}

/// The sentence for an error of the relay. The words the error itself carries
/// are English and are left out: the kind says as much.
fn why(error: &ConnectorError) -> Text {
    match error {
        ConnectorError::Unauthorized => Text::RelayRefusedAccess,
        ConnectorError::Conflict => Text::RelayConflict,
        ConnectorError::Closed => Text::RelayClosed,
        ConnectorError::Unavailable(why, _) => trouble(*why),
    }
}

fn trouble(why: Trouble) -> Text {
    match why {
        Trouble::NameNotFound => Text::TroubleNameNotFound,
        Trouble::CertificateNotTrusted => Text::TroubleCertificateNotTrusted,
        Trouble::NotARelay => Text::TroubleNotARelay,
        Trouble::NoConnection => Text::TroubleNoConnection,
        Trouble::NoAnswer => Text::TroubleNoAnswer,
        Trouble::TooManyConnections => Text::TroubleTooManyConnections,
        Trouble::Other => Text::TroubleOther,
    }
}

/// The digits of a pasted code: exactly six, spaces and hyphens aside.
/// Stops at the seventh digit and at any other character; spaces and hyphens are
/// read to the end. The digits go into a place that cannot grow and so leave a
/// copy behind.
fn pasted_code(text: &str) -> Option<Zeroizing<[u8; CODE_DIGITS]>> {
    let mut digits = Zeroizing::new([0; CODE_DIGITS]);
    let mut read = 0;
    for c in text.chars().filter(|c| !matches!(c, ' ' | '-')) {
        *digits.get_mut(read)? = u8::try_from(c.to_digit(10)?).ok()?;
        read += 1;
    }
    (read == CODE_DIGITS).then_some(digits)
}

#[cfg(test)]
mod command_line_tests;
#[cfg(test)]
mod elevation_tests;
#[cfg(test)]
mod helper_tests;
#[cfg(test)]
mod setup_tests;

#[cfg(test)]
pub(crate) mod tests {
    use reach_host::{ConnectorError, EndReason, SpendReason, Trouble};
    use reach_proto::ids::DeviceKeyFingerprint;
    use reach_proto::limits::APPROVAL_TIMEOUT;
    use reach_text::shown_label;

    use super::*;
    use crate::screen::{SettingsFile, title};

    const INVITE: &str = "rs1.the-invite";
    const EXPIRES_IN: Duration = Duration::from_secs(600);

    pub(crate) fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    pub(crate) fn start() -> Start {
        Start {
            language: Language::En,
            setup: SetupAtStart::Ready(Relay {
                host_and_port: shown_line("relay.example:443"),
                address: shown_line("wss://relay.example/path"),
                has_token: true,
                source: Source::Stored,
            }),
            beside: Vec::new(),
            elevated: false,
            can_elevate: false,
            shows_folder: ShowsFolder::Yes,
            log_folder: PathBuf::from("/logs"),
            command_line: CommandLine::offered(
                Path::new("/app/reachshell"),
                Path::new("/home/bin/reachshell"),
                false,
                false,
            ),
            search_path: SearchPath::Changed,
            version: "0.1.0",
            watch_frames: true,
            helper_name: None,
            program: Shipped::Missing,
            runtime_dir: None,
            default_label: "me@computer".to_owned(),
        }
    }

    pub(crate) fn at_start(now: Instant) -> App {
        App::new(start(), now)
    }

    pub(crate) fn starting(now: Instant) -> App {
        let mut app = at_start(now);
        assert!(matches!(
            app.action(Action::GetHelp, now)[..],
            [Effect::StartHost, Effect::Helper(HelperOrder::Polls(false))]
        ));
        app
    }

    pub(crate) fn connecting(now: Instant) -> App {
        let mut app = starting(now);
        app.event(
            HostEvent::RelayConnecting {
                relay: "relay.example:443".into(),
            },
            now,
        );
        app
    }

    pub(crate) fn invite_ready() -> HostEvent {
        HostEvent::InviteReady {
            invite: INVITE.to_owned().into(),
            expires_in: EXPIRES_IN,
        }
    }

    pub(crate) fn at_invite(now: Instant) -> App {
        let mut app = connecting(now);
        app.event(invite_ready(), now);
        app
    }

    pub(crate) fn request(label: &str) -> HostEvent {
        HostEvent::ApprovalRequested {
            label: label.into(),
            device: DeviceKeyFingerprint([7; 32]),
            elevated: false,
        }
    }

    /// At the approval, with boxes that take keys.
    pub(crate) fn at_approval(now: Instant) -> App {
        let mut app = at_invite(now);
        app.event(request("anna"), now);
        app.action(Action::ClickInWindow, now);
        app
    }

    pub(crate) fn at_live(now: Instant) -> App {
        let mut app = at_approval(now);
        app.event(active(), now);
        app
    }

    pub(crate) fn draw(app: &mut App, now: Instant) {
        app.drawn(app.revision(), Presence::Asked, now);
    }

    /// A live view whose begin was drawn.
    pub(crate) fn drawn_live(now: Instant) -> App {
        let mut app = at_live(now);
        draw(&mut app, now);
        app
    }

    /// Whatever came of the ticks once a second after `from`, up to `to`.
    pub(crate) fn ticks(app: &mut App, from: Instant, to: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        let mut now = from + secs(1);
        while now <= to {
            effects.extend(app.tick(now));
            now += secs(1);
        }
        effects
    }

    #[track_caller]
    pub(crate) fn nothing(effects: &[Effect]) {
        assert!(effects.is_empty(), "{effects:?}");
    }

    /// Opens the settings, which ask for a look at the command line and for nothing else.
    #[track_caller]
    pub(crate) fn opens_settings(app: &mut App, now: Instant) {
        let effects = app.action(Action::OpenSettings, now);
        assert!(
            matches!(effects[..], [Effect::LookAtCommandLine]),
            "{effects:?}"
        );
    }

    #[track_caller]
    pub(crate) fn only_disconnects(effects: &[Effect]) {
        assert!(matches!(effects, [Effect::Disconnect]), "{effects:?}");
    }

    pub(crate) fn started(seq: u64) -> HostEvent {
        HostEvent::CommandStarted {
            seq,
            shell: reach_proto::exec::Shell::Bash,
            text: "ls".into(),
        }
    }

    pub(crate) fn sending(seq: u64) -> HostEvent {
        HostEvent::TransferStarted {
            seq,
            direction: reach_proto::transfer::Direction::FromHost,
            path: "/a".into(),
            size: Some(1),
            force: false,
        }
    }

    pub(crate) fn active() -> HostEvent {
        HostEvent::SessionActive {
            audit_log: Some("/logs/one.jsonl".into()),
        }
    }

    pub(crate) fn spent(reason: SpendReason) -> HostEvent {
        HostEvent::InviteSpent { reason }
    }

    pub(super) fn at_end(now: Instant) -> App {
        let mut app = at_live(now);
        app.event(
            HostEvent::SessionEnded {
                reason: EndReason::HelperDisconnected,
            },
            now,
        );
        app.event(spent(SpendReason::SessionEnded), now);
        app
    }

    fn closing(now: Instant) -> App {
        let mut app = at_live(now);
        app.action(Action::CloseWindow, now);
        app
    }

    /// At Setup, which "Get help" leads to without a relay.
    fn without_setup(now: Instant) -> App {
        let setup = SetupAtStart::Missing;
        let mut app = App::new(Start { setup, ..start() }, now);
        nothing(&app.action(Action::GetHelp, now));
        app
    }

    fn at_settings(now: Instant) -> App {
        let mut app = at_start(now);
        app.action(Action::OpenSettings, now);
        app
    }

    /// Where "Give help" leads to without a relay.
    fn at_the_helpers_relay(now: Instant) -> App {
        let setup = SetupAtStart::Missing;
        let mut app = App::new(Start { setup, ..start() }, now);
        nothing(&app.action(Action::GiveHelp, now));
        app
    }

    /// And with one.
    fn preparing(now: Instant) -> App {
        let mut app = at_start(now);
        nothing(&app.action(Action::GiveHelp, now));
        app
    }

    /// Nobody would take the events of a host, or see that the window hangs.
    #[test]
    fn once_the_driver_has_failed_only_closing_is_left() {
        let now = Instant::now();
        for mut app in on_every_screen(now) {
            let was = title(app.screen());
            let had_ended = matches!(app.screen(), Screen::Ended(_));
            app.driver_has_failed(now);
            if let Screen::Ended(ended) = app.screen()
                && app.host == HostIs::Ending
                && !had_ended
            {
                assert_eq!(ended.access, None, "{was:?}: not closed yet");
            }
            let exits = app.report(Report::HostClosed { in_time: true }, now);
            if matches!(app.screen(), Screen::Closing) {
                assert!(matches!(exits[..], [Effect::Exit]), "{was:?}: {exits:?}");
                continue;
            }
            nothing(&exits);
            assert!(
                matches!(app.screen(), Screen::Ended(_) | Screen::AlreadyOpen),
                "{was:?}"
            );
            for control in [Control::GetHelp, Control::NewInvite] {
                let mut offers = app.offers().into_iter();
                assert!(
                    !offers.any(|offer| offer.control == control && offer.enabled),
                    "{was:?} offers {control:?}"
                );
            }
            nothing(&app.action(Action::NewInvite, now));
            let exits = app.action(Action::CloseWindow, now);
            assert!(matches!(exits[..], [Effect::Exit]), "{was:?}: {exits:?}");
        }
    }

    /// What it said of a host that had told how it ended is still true. Only why
    /// there is no other invite comes to it.
    #[test]
    fn an_end_that_was_heard_stays_when_the_driver_fails() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(spent(SpendReason::SessionEnded), now);
        let mut said = the_end(&app).clone();
        said.no_other_invite = Some(Text::NoOtherInvite);
        app.driver_has_failed(now);
        assert_eq!(format!("{:?}", the_end(&app)), format!("{said:?}"));
    }

    fn the_end(app: &App) -> &EndedScreen {
        match app.screen() {
            Screen::Ended(ended) => ended,
            other => panic!("not the end: {other:?}"),
        }
    }

    /// The sentence asks the person to look for themselves, whatever comes later.
    /// But the counts can be too low, so they go.
    #[test]
    fn a_failed_driver_leaves_the_warning_that_the_host_is_not_closed_without_counts() {
        let now = Instant::now();
        let late = |app: &mut App| nothing(&app.report(Report::HostClosed { in_time: false }, now));
        let ways: [fn(&mut App, Instant); 3] = [
            |app, now| {
                app.action(Action::Disconnect, now);
                app.report(Report::HostClosed { in_time: false }, now);
                app.driver_has_failed(now);
            },
            |app, now| {
                app.action(Action::CloseWindow, now);
                app.driver_has_failed(now);
            },
            |app, now| {
                app.driver_has_failed(now);
                app.action(Action::CloseWindow, now);
            },
        ];
        for (at, way) in ways.iter().enumerate() {
            let mut app = at_live(now);
            way(&mut app, now);
            late(&mut app);
            for _ in 0..2 {
                assert_eq!(the_end(&app).sentence, Text::NotClosedInTime, "{at}");
                assert_eq!(the_end(&app).access, None, "{at}");
                assert!(the_end(&app).summary.is_none(), "{at}: counts");
                app.report(Report::HostClosed { in_time: true }, now);
            }
        }
    }

    /// Whatever ended the host is known here, whether a session came of it or not.
    #[test]
    fn a_failed_driver_takes_back_nothing_the_person_did() {
        let now = Instant::now();
        // Cancelled, and behind the start screen a helper got in.
        let mut cancelled = at_invite(now);
        cancelled.action(Action::Cancel, now);
        cancelled.event(request("anna"), now);
        cancelled.event(active(), now);
        assert!(matches!(cancelled.screen(), Screen::Start(_)));
        // Allowed, and disconnected before the session was heard of.
        let mut allowed = at_approval(now);
        allowed.action(Action::ClickInWindow, now);
        type_digits(&mut allowed, "483921", now);
        allowed.action(Action::Allow, now);
        only_disconnects(&allowed.action(Action::Deny, now));
        for mut app in [cancelled, allowed] {
            app.driver_has_failed(now);
            app.report(Report::HostClosed { in_time: true }, now);
            assert_eq!(the_end(&app).sentence, Text::EndYouDisconnected);
            assert_eq!(the_end(&app).heading, Text::EndedHeading);
            assert_eq!(the_end(&app).access, Some(Text::NobodyHasAccess));
        }
    }

    /// The host core says that a session is active before it says that it ended.
    #[test]
    fn a_failed_driver_claims_no_session_if_the_end_was_heard_without_one() {
        let now = Instant::now();
        for reason in [EndReason::HostDisconnected, EndReason::HelperDisconnected] {
            let mut app = at_approval(now);
            app.action(Action::ClickInWindow, now);
            type_digits(&mut app, "483921", now);
            app.action(Action::Allow, now);
            app.event(HostEvent::SessionEnded { reason }, now);
            app.driver_has_failed(now);
            app.report(Report::HostClosed { in_time: true }, now);
            assert_eq!(the_end(&app).heading, Text::NoSessionHeading);
            assert_eq!(the_end(&app).access, Some(Text::NobodyHadAccess));
            assert_ne!(the_end(&app).sentence, Text::EndProgramError);
        }
    }

    #[test]
    fn a_failed_driver_takes_back_no_failure_of_the_relay() {
        let now = Instant::now();
        let mut app = connecting(now);
        let error = ConnectorError::Unauthorized;
        app.event(HostEvent::RelayFailed { error }, now);
        app.driver_has_failed(now);
        app.report(Report::HostClosed { in_time: true }, now);
        let ended = the_end(&app);
        assert_eq!(ended.sentence, Text::RelayRefusedAccess);
        assert!(ended.offers_settings, "the way out of it is gone");
        assert_eq!(ended.access, Some(Text::NobodyHadAccess));
    }

    /// The app in every screen there is.
    pub(crate) fn on_every_screen(now: Instant) -> Vec<App> {
        let all = vec![
            without_setup(now),
            at_settings(now),
            at_start(now),
            at_the_helpers_relay(now),
            preparing(now),
            helper_tests::at_connecting(now),
            helper_tests::at_code(now),
            helper_tests::at_work(now),
            helper_tests::at_the_helpers_end(now),
            helper_tests::at_a_session_that_ends(now),
            helper_tests::at_the_question(now),
            starting(now),
            at_invite(now),
            at_approval(now),
            at_live(now),
            closing(now),
            at_end(now),
            App::already_open(Language::En),
        ];
        // Does not compile while a screen is missing here.
        for app in &all {
            match app.screen() {
                Screen::Setup(_)
                | Screen::Settings(_)
                | Screen::Start(_)
                | Screen::HelperRelay(_)
                | Screen::Prepare(_)
                | Screen::Connecting(_)
                | Screen::Code(_)
                | Screen::Work(_)
                | Screen::HelperEnded(_)
                | Screen::SessionEnding(_)
                | Screen::LeaveRunning(_)
                | Screen::Starting
                | Screen::Invite(_)
                | Screen::Approval(_)
                | Screen::Live(_)
                | Screen::Closing
                | Screen::Ended(_)
                | Screen::AlreadyOpen => {}
            }
        }
        let kinds: Vec<_> = all
            .iter()
            .map(|app| std::mem::discriminant(app.screen()))
            .collect();
        for (at, kind) in kinds.iter().enumerate() {
            assert!(!kinds[..at].contains(kind), "{:?}", all[at].screen());
        }
        all
    }

    pub(crate) fn type_digits(app: &mut App, digits: &str, now: Instant) {
        for digit in digits.bytes() {
            assert!(app.action(Action::Digit(digit - b'0'), now).is_empty());
        }
    }

    pub(crate) fn offer(app: &App, control: Control) -> Option<bool> {
        app.offers()
            .into_iter()
            .find(|offer| offer.control == control)
            .map(|offer| offer.enabled)
    }

    fn invite(app: &App) -> &InviteScreen {
        match app.screen() {
            Screen::Invite(invite) => invite,
            other => panic!("not the invite: {other:?}"),
        }
    }

    fn approval(app: &App) -> &ApprovalScreen {
        match app.screen() {
            Screen::Approval(approval) => approval,
            other => panic!("not the approval: {other:?}"),
        }
    }

    pub(crate) fn live(app: &App) -> &LiveScreen {
        match app.screen() {
            Screen::Live(live) => live,
            other => panic!("not the live view: {other:?}"),
        }
    }

    fn unreachable(trouble: Trouble) -> HostEvent {
        HostEvent::RelayUnreachable {
            error: ConnectorError::Unavailable(trouble, "words of the system".into()),
        }
    }

    // Start and invite.

    #[test]
    fn get_help_starts_a_host_and_shows_starting() {
        let now = Instant::now();
        let mut app = at_start(now);
        assert!(matches!(app.screen(), Screen::Start(start) if !start.elevated));
        let effects = app.action(Action::GetHelp, now);
        assert!(
            matches!(
                effects[..],
                [Effect::StartHost, Effect::Helper(HelperOrder::Polls(false))]
            ),
            "{effects:?}"
        );
        assert!(matches!(app.screen(), Screen::Starting));
        // A second click starts no second host.
        assert!(app.action(Action::GetHelp, now).is_empty());
    }

    #[test]
    fn without_a_usable_setup_text_no_host_can_be_started() {
        let now = Instant::now();
        let problem = SetupAtStart::Problem(Problem {
            of: Some(SettingsFile::Stored(shown_line("/config/relay_setup"))),
            sentence: Text::SetupDamaged,
            rows: Vec::new(),
        });
        for (setup, shown) in [
            (SetupAtStart::Missing, None),
            (problem, Some(Text::SetupDamaged)),
        ] {
            let mut app = App::new(Start { setup, ..start() }, now);
            nothing(&app.action(Action::GetHelp, now));
            assert_eq!(app.host, HostIs::Absent);
            let Screen::Setup(setup) = app.screen() else {
                panic!("{:?}", app.screen());
            };
            assert_eq!(
                setup.problems.first().map(|problem| problem.sentence),
                shown
            );
            assert_eq!(offer(&app, Control::GetHelp), None);
            assert!(app.action(Action::GetHelp, now).is_empty());
        }
    }

    #[test]
    fn cancel_while_starting_returns_to_start() {
        let now = Instant::now();
        let mut app = starting(now);
        let effects = app.action(Action::Cancel, now);
        assert!(matches!(effects[..], [Effect::Disconnect]), "{effects:?}");
        assert!(matches!(app.screen(), Screen::Start(_)));
    }

    /// What the host before still says must not be taken for the next one's.
    #[test]
    fn after_cancel_a_host_starts_only_once_the_one_before_is_closed() {
        let now = Instant::now();
        for mut app in [starting(now), connecting(now), at_invite(now)] {
            app.action(Action::Cancel, now);
            assert_eq!(offer(&app, Control::GetHelp), Some(false));
            for event in [
                invite_ready(),
                request("late"),
                active(),
                spent(SpendReason::HostClosed),
            ] {
                assert!(app.event(event, now).is_empty());
                assert!(matches!(app.screen(), Screen::Start(_)));
            }
            assert!(app.action(Action::GetHelp, now).is_empty());
            app.report(Report::HostClosed { in_time: true }, now);
            assert!(matches!(app.screen(), Screen::Start(_)));
            assert_eq!(offer(&app, Control::GetHelp), Some(true));
        }
    }

    #[test]
    fn connecting_shows_the_relay_in_a_field_of_its_own() {
        let now = Instant::now();
        let mut app = starting(now);
        let relay = "relay.example:443\u{202e}".into();
        app.event(HostEvent::RelayConnecting { relay }, now);
        assert_eq!(invite(&app).relay, shown_line("relay.example:443\u{202e}"));
        assert!(matches!(invite(&app).state, InviteState::Connecting));
        assert_eq!(offer(&app, Control::CopyInvite), None);
        assert_eq!(offer(&app, Control::Cancel), Some(true));
    }

    #[test]
    fn an_unreachable_relay_before_the_invite_says_why_and_goes_on() {
        let now = Instant::now();
        let mut app = connecting(now);
        for (error, sentence) in [
            (Trouble::NameNotFound, Text::TroubleNameNotFound),
            (
                Trouble::CertificateNotTrusted,
                Text::TroubleCertificateNotTrusted,
            ),
            (Trouble::NotARelay, Text::TroubleNotARelay),
            (Trouble::NoConnection, Text::TroubleNoConnection),
            (Trouble::NoAnswer, Text::TroubleNoAnswer),
            (Trouble::TooManyConnections, Text::TroubleTooManyConnections),
            (Trouble::Other, Text::TroubleOther),
        ]
        .map(|(kind, text)| (ConnectorError::Unavailable(kind, "why".into()), text))
        .into_iter()
        .chain([
            (ConnectorError::Conflict, Text::RelayConflict),
            (ConnectorError::Unauthorized, Text::RelayRefusedAccess),
            (ConnectorError::Closed, Text::RelayClosed),
        ]) {
            let effects = app.event(HostEvent::RelayUnreachable { error }, now);
            assert!(effects.is_empty());
            assert!(
                matches!(invite(&app).state, InviteState::Unreachable(text) if text == sentence),
                "{sentence:?}"
            );
            assert_eq!(offer(&app, Control::Cancel), Some(true));
        }
        app.event(invite_ready(), now);
        assert!(matches!(
            invite(&app).state,
            InviteState::Ready {
                relay_trouble: None,
                ..
            }
        ));
    }

    #[test]
    fn an_unreachable_relay_after_the_invite_is_a_notice_and_the_invite_stays() {
        let now = Instant::now();
        let mut app = at_invite(now);
        let shown = |app: &App| match &invite(app).state {
            InviteState::Ready {
                invite,
                relay_trouble,
                ..
            } => (invite.to_string(), *relay_trouble),
            other => panic!("{other:?}"),
        };
        app.event(unreachable(Trouble::NoAnswer), now);
        assert_eq!(shown(&app), (INVITE.into(), Some(Text::TroubleNoAnswer)));
        app.event(HostEvent::RelayRestored, now);
        assert_eq!(shown(&app), (INVITE.into(), None));
    }

    #[test]
    fn the_countdown_follows_expires_in() {
        let now = Instant::now();
        let mut app = at_invite(now);
        let left = |app: &App| match invite(app).state {
            InviteState::Ready { left, .. } => left,
            ref other => panic!("{other:?}"),
        };
        assert_eq!(left(&app), EXPIRES_IN);
        app.tick(now + secs(18));
        assert_eq!(left(&app), secs(582));
        app.tick(now + EXPIRES_IN + secs(1));
        assert_eq!(left(&app), Duration::ZERO);
    }

    #[test]
    fn copy_says_copied_for_two_seconds() {
        let now = Instant::now();
        let mut app = at_invite(now);
        assert!(!invite(&app).copied);
        let effects = app.action(Action::CopyInvite, now);
        assert!(
            matches!(&effects[..], [Effect::CopyInvite(text)] if text.as_str() == INVITE),
            "{effects:?}"
        );
        assert!(invite(&app).copied);
        // A second press starts the two seconds again.
        app.action(Action::CopyInvite, now + secs(1));
        app.tick(now + secs(1) + COPIED_FOR - Duration::from_millis(1));
        assert!(invite(&app).copied);
        app.tick(now + secs(1) + COPIED_FOR);
        assert!(!invite(&app).copied);
    }

    #[test]
    fn leftovers_are_a_note_with_rows_of_their_own() {
        let now = Instant::now();
        // They come before anything else, so while the host is starting.
        let mut app = starting(now);
        app.event(
            HostEvent::LeftoversRemain {
                directory: "/run".into(),
                entry: "/run/a\nb ".into(),
                reason: "denied\u{1b}[2J".into(),
            },
            now,
        );
        assert!(matches!(app.screen(), Screen::Starting));
        let relay = "relay.example:443".into();
        app.event(HostEvent::RelayConnecting { relay }, now);
        app.event(invite_ready(), now);
        let [note] = &invite(&app).notes[..] else {
            panic!("{:?}", invite(&app).notes);
        };
        assert_eq!(note.sentence, Text::LeftoversRemain);
        let rows: Vec<_> = note.rows.iter().map(Shown::as_str).collect();
        assert_eq!(
            rows,
            ["/run", "/run/a\u{fffd}b\u{fffd}", "denied\u{fffd}[2J"]
        );
    }

    #[test]
    fn clean_up_unavailable_is_a_note() {
        let now = Instant::now();
        let mut app = connecting(now);
        let directory = "/run".into();
        app.event(HostEvent::CleanUpUnavailable { directory }, now);
        let [note] = &invite(&app).notes[..] else {
            panic!("{:?}", invite(&app).notes);
        };
        assert_eq!(note.sentence, Text::CleanUpUnavailable);
        assert_eq!(note.rows, [shown_line("/run")]);
        // The next host tells its own.
        app.action(Action::Cancel, now);
        app.report(Report::HostClosed { in_time: true }, now);
        app.action(Action::GetHelp, now);
        app.event(invite_ready(), now);
        assert!(invite(&app).notes.is_empty());
    }

    #[test]
    fn a_relay_that_will_not_take_the_host_ends_the_attempt() {
        let now = Instant::now();
        for mut app in [connecting(now), at_invite(now)] {
            let error = ConnectorError::Unauthorized;
            app.event(HostEvent::RelayFailed { error }, now);
            assert!(matches!(app.screen(), Screen::Ended(_)));
            assert_eq!(offer(&app, Control::NewInvite), Some(false));
            app.event(spent(SpendReason::HostClosed), now);
            app.report(Report::HostClosed { in_time: true }, now);
            assert!(matches!(app.screen(), Screen::Ended(_)));
            assert_eq!(offer(&app, Control::NewInvite), Some(true));
        }
    }

    /// The table of events: nothing if no invite was ever shown.
    #[test]
    fn a_spent_invite_that_was_never_shown_ends_nothing_by_itself() {
        let now = Instant::now();
        for mut app in [starting(now), connecting(now)] {
            app.event(spent(SpendReason::HostClosed), now);
            assert_eq!(offer(&app, Control::Cancel), Some(true));
            // It has said its last, so its close is no surprise.
            let effects = app.report(Report::HostClosed { in_time: true }, now);
            assert!(effects.is_empty(), "{effects:?}");
            assert!(matches!(app.screen(), Screen::Ended(_)));
            assert_eq!(offer(&app, Control::NewInvite), Some(true));
        }
    }

    #[test]
    fn without_a_host_nothing_is_heard_of_its_end() {
        let now = Instant::now();
        let mut app = at_start(now);
        for in_time in [true, false] {
            app.report(Report::HostClosed { in_time }, now);
            assert!(matches!(app.screen(), Screen::Start(_)));
            assert_eq!(offer(&app, Control::GetHelp), Some(true));
        }
    }

    // The approval.

    #[test]
    fn allow_is_enabled_only_with_six_digits() {
        let now = Instant::now();
        let mut app = at_approval(now);
        for digit in 0..6 {
            assert_eq!(offer(&app, Control::Allow), Some(false), "{digit} digits");
            assert!(app.action(Action::Allow, now).is_empty(), "{digit} digits");
            app.action(Action::Digit(digit), now);
        }
        assert_eq!(offer(&app, Control::Allow), Some(true));
        let effects = app.action(Action::Allow, now);
        let [Effect::Decide(Decision::Code(code))] = effects[..] else {
            panic!("{effects:?}");
        };
        assert_eq!(code.to_string(), "012345");
    }

    #[test]
    fn the_sixth_digit_sends_nothing() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        assert!(app.tick(now + secs(1)).is_empty());
        // Nor does a seventh, which changes nothing, or what is no digit.
        type_digits(&mut app, "7", now);
        assert_eq!(*approval(&app).digits, [1, 2, 3, 4, 5, 6]);
        app.action(Action::EraseDigit, now);
        app.action(Action::Digit(10), now);
        assert_eq!(*approval(&app).digits, [1, 2, 3, 4, 5]);
        assert_eq!(offer(&app, Control::Allow), Some(false));
    }

    #[test]
    fn a_paste_of_six_digits_counts_spaces_and_hyphens_aside() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "99", now);
        for refused in [
            "",
            "12345",
            "1234567",
            "12a456",
            "123_456",
            "123456\u{663}",
            "١٢٣٤٥٦",
        ] {
            assert!(
                app.action(Action::PasteCode(refused.into()), now)
                    .is_empty()
            );
            assert_eq!(*approval(&app).digits, [9, 9], "{refused:?}");
        }
        for good in ["123 456", "123-456", " 123456 "] {
            type_digits(&mut app, "9", now);
            assert!(app.action(Action::PasteCode(good.into()), now).is_empty());
            assert_eq!(*approval(&app).digits, [1, 2, 3, 4, 5, 6], "{good:?}");
        }
    }

    #[test]
    fn a_huge_paste_changes_nothing_and_makes_no_room() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "99", now);
        for huge in ["1".repeat(1 << 20), " ".repeat(1 << 20)] {
            assert!(app.action(Action::PasteCode(huge), now).is_empty());
            assert_eq!(*approval(&app).digits, [9, 9]);
            assert_eq!(approval(&app).digits.capacity(), CODE_DIGITS);
        }
        // Nor does one that counts: a second buffer would leave the first behind.
        app.action(Action::PasteCode("123456".into()), now);
        assert_eq!(approval(&app).digits.capacity(), CODE_DIGITS);
    }

    #[test]
    fn with_no_time_left_only_the_way_out_is_enabled() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        let over = now + APPROVAL_TIMEOUT;
        app.tick(over - Duration::from_millis(1));
        assert_eq!(offer(&app, Control::Allow), Some(true));
        // Judged by the moment of the press, whether or not a tick came.
        assert!(app.action(Action::Allow, over).is_empty());
        app.action(Action::EraseDigit, over);
        assert_eq!(approval(&app).digits.len(), 6);
        assert_eq!(offer(&app, Control::Allow), Some(false));
        assert_eq!(offer(&app, Control::CodeBoxes), Some(false));
        assert_eq!(offer(&app, Control::Deny), Some(true));
        let effects = app.action(Action::Deny, over);
        assert!(
            matches!(effects[..], [Effect::Decide(Decision::Deny)]),
            "{effects:?}"
        );
    }

    #[test]
    fn keys_wait_for_a_click_or_one_second() {
        let now = Instant::now();
        let asked = || {
            let mut app = at_invite(now);
            app.event(request("anna"), now);
            app
        };
        let mut app = asked();
        let just_before = now + KEYS_AFTER - Duration::from_millis(1);
        assert!(!approval(&app).takes_keys);
        assert_eq!(offer(&app, Control::CodeBoxes), Some(false));
        app.action(Action::Digit(1), just_before);
        app.action(Action::PasteCode("123456".into()), just_before);
        assert!(approval(&app).digits.is_empty());
        app.action(Action::Digit(2), now + KEYS_AFTER);
        assert!(approval(&app).takes_keys);
        assert_eq!(*approval(&app).digits, [2]);

        let mut app = asked();
        app.action(Action::ClickInWindow, now);
        assert_eq!(offer(&app, Control::CodeBoxes), Some(true));
        app.action(Action::Digit(3), now);
        assert_eq!(*approval(&app).digits, [3]);
    }

    #[test]
    fn the_request_raises_the_window() {
        let now = Instant::now();
        let mut app = starting(now);
        let relay = "relay.example:443".into();
        let quiet = |effects: Vec<Effect>| assert!(effects.is_empty(), "{effects:?}");
        quiet(app.event(HostEvent::RelayConnecting { relay }, now));
        quiet(app.event(unreachable(Trouble::Other), now));
        quiet(app.event(invite_ready(), now));
        quiet(app.event(HostEvent::RelayRestored, now));
        let effects = app.event(request("anna"), now);
        assert!(matches!(effects[..], [Effect::RaiseWindow]), "{effects:?}");
        quiet(app.event(active(), now));
        quiet(app.event(HostEvent::InfoSent { seq: 1 }, now));
        let reason = EndReason::HelperDisconnected;
        quiet(app.event(HostEvent::SessionEnded { reason }, now));
        quiet(app.event(spent(SpendReason::SessionEnded), now));
    }

    #[test]
    fn exactly_one_decision_is_sent_for_a_request() {
        let now = Instant::now();
        for first in [Action::Allow, Action::Deny] {
            let mut app = at_approval(now);
            type_digits(&mut app, "123456", now);
            let effects = app.action(first, now);
            assert!(matches!(effects[..], [Effect::Decide(_)]), "{effects:?}");
            assert_eq!(offer(&app, Control::Allow), Some(false));
            assert_eq!(offer(&app, Control::CodeBoxes), Some(false));
            assert!(app.action(Action::Allow, now).is_empty());
            app.action(Action::EraseDigit, now);
            assert_eq!(approval(&app).digits.len(), 6);
            // The way out stays, and is no second decision.
            assert_eq!(offer(&app, Control::Deny), Some(true));
            let effects = app.action(Action::Deny, now);
            assert!(matches!(effects[..], [Effect::Disconnect]), "{effects:?}");
        }
    }

    #[test]
    fn a_withdrawn_request_takes_no_decision() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        let reason = EndReason::ConnectionLost;
        app.event(HostEvent::SessionEnded { reason }, now);
        assert!(matches!(app.screen(), Screen::Approval(_)));
        assert_eq!(offer(&app, Control::Allow), Some(false));
        assert!(app.action(Action::Allow, now).is_empty());
        app.event(spent(SpendReason::SessionEnded), now);
        assert!(matches!(app.screen(), Screen::Ended(_)));
    }

    #[test]
    fn a_new_request_begins_without_digits() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        app.event(request("ben"), now);
        assert!(approval(&app).digits.is_empty());
        assert!(!approval(&app).takes_keys);
        app.action(Action::ClickInWindow, now);
        type_digits(&mut app, "654321", now);
        assert_eq!(offer(&app, Control::Allow), Some(true));
    }

    #[test]
    fn a_request_to_a_host_that_was_told_to_disconnect_takes_no_answer() {
        let now = Instant::now();
        let mut app = at_approval(now);
        type_digits(&mut app, "123456", now);
        app.action(Action::Allow, now);
        only_disconnects(&app.action(Action::Deny, now));
        // Nor is it worth the person's attention.
        nothing(&app.event(request("ben"), now));
        app.action(Action::ClickInWindow, now);
        assert_eq!(offer(&app, Control::CodeBoxes), Some(false));
        app.action(Action::PasteCode("123456".into()), now);
        assert_eq!(offer(&app, Control::Allow), Some(false));
        nothing(&app.action(Action::Allow, now));
        // Nor is what ended it forgotten.
        app.event(spent(SpendReason::Denied), now);
        let Screen::Ended(ended) = app.screen() else {
            panic!("{:?}", app.screen());
        };
        assert_eq!(ended.sentence, Text::SpentYouDisconnected);
    }

    #[test]
    fn a_long_label_is_shown_by_the_rule_of_terminal_mode() {
        let now = Instant::now();
        let long = format!("code 123456 \u{202e}\"{}", "x".repeat(200));
        let mut app = at_invite(now);
        app.event(request(&long), now);
        let label = &approval(&app).label;
        assert_eq!(*label, shown_label(&long));
        assert!(!label.as_str().contains(|c: char| c.is_ascii_digit()));
        // The live view has the same.
        app.event(active(), now);
        assert_eq!(live(&app).label, shown_label(&long));
    }

    /// The fingerprint is made by the host core from the device key, in a fixed
    /// alphabet.
    #[test]
    fn the_device_is_the_whole_fingerprint_and_nothing_else() {
        let now = Instant::now();
        let app = at_approval(now);
        let device = &approval(&app).device;
        assert_eq!(*device, DeviceKeyFingerprint([7; 32]).to_string());
        assert_eq!(device.len(), 79);
        assert!(device.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'));
    }

    #[test]
    fn the_time_left_counts_from_the_requests_arrival() {
        let now = Instant::now();
        let mut app = at_invite(now);
        let asked = now + secs(100);
        app.event(request("anna"), asked);
        assert_eq!(approval(&app).left, APPROVAL_TIMEOUT);
        app.tick(asked + secs(18));
        assert_eq!(approval(&app).left, APPROVAL_TIMEOUT - secs(18));
        app.tick(asked + APPROVAL_TIMEOUT + secs(1));
        assert_eq!(approval(&app).left, Duration::ZERO);
    }

    #[test]
    fn a_pasted_code_is_in_no_debug_output() {
        let now = Instant::now();
        let paste = Action::PasteCode("123456".into());
        assert!(!format!("{paste:?}").contains("123456"));
        // A code can be put together from its digits as well.
        assert!(!format!("{:?}", Action::Digit(7)).contains('7'));
        let mut app = at_approval(now);
        app.action(paste, now);
        let screen = format!("{:?}", app.screen());
        assert!(!screen.contains("123456") && !screen.contains("1, 2, 3"));
        assert!(!format!("{:?}", app.action(Action::Allow, now)).contains("123456"));
    }

    #[test]
    fn the_invite_is_in_no_debug_output() {
        let now = Instant::now();
        let mut app = at_invite(now);
        assert!(!format!("{:?}", app.screen()).contains(INVITE));
        let effects = app.action(Action::CopyInvite, now);
        assert!(!format!("{effects:?}").contains(INVITE));
    }

    // The session, and what is on every screen.

    #[test]
    fn a_session_is_counted_in_the_live_view() {
        let now = Instant::now();
        let mut app = at_live(now);
        let command = |seq| HostEvent::CommandStarted {
            seq,
            shell: reach_proto::exec::Shell::Bash,
            text: "ls".into(),
        };
        app.event(command(1), now);
        app.event(command(2), now);
        let transfer = HostEvent::TransferStarted {
            seq: 3,
            direction: reach_proto::transfer::Direction::ToHost,
            path: "/a".into(),
            size: Some(1),
            force: false,
        };
        app.event(transfer, now);
        let transferred = HostEvent::TransferFinished {
            seq: 3,
            result: reach_audit::TransferResult::Done,
            size: 1,
            sha256: "0".repeat(64),
        };
        app.event(transferred, now + secs(4));
        let shown = live(&app);
        assert_eq!((shown.commands, shown.files), (2, 1));
        assert_eq!(shown.since, secs(4));
        assert_eq!(shown.audit_log, Some(shown_line("/logs/one.jsonl")));
    }

    #[test]
    fn the_path_of_the_audit_log_is_shown_as_a_name() {
        let now = Instant::now();
        let mut app = at_approval(now);
        let audit_log = Some("/logs/a\u{202e}\nb ".into());
        app.event(HostEvent::SessionActive { audit_log }, now);
        let shown = live(&app).audit_log.as_ref().map(Shown::as_str);
        assert_eq!(shown, Some("/logs/a\u{fffd}\u{fffd}b\u{fffd}"));
    }

    #[test]
    fn disconnect_is_pressed_once_and_the_live_view_stays() {
        let now = Instant::now();
        let mut app = at_live(now);
        let effects = app.action(Action::Disconnect, now);
        assert!(matches!(effects[..], [Effect::Disconnect]), "{effects:?}");
        assert!(live(&app).disconnecting);
        assert_eq!(offer(&app, Control::Disconnect), Some(false));
        assert!(app.action(Action::Disconnect, now).is_empty());
    }

    /// Nothing but the end of the session takes its live view away.
    #[test]
    fn a_live_view_stays_whatever_else_is_said() {
        let now = Instant::now();
        let mut app = at_live(now);
        let error = ConnectorError::Closed;
        app.event(HostEvent::RelayFailed { error }, now);
        app.event(request("ben"), now);
        app.event(invite_ready(), now);
        app.report(Report::StartFailed(HostError::Randomness), now);
        // Nobody asked the host to close, so this is not the end of it.
        app.report(Report::HostClosed { in_time: false }, now);
        assert_eq!(offer(&app, Control::Disconnect), Some(true));
        assert_eq!(live(&app).label, shown_label("anna"));
    }

    /// A report does not say which host it is of. One that is not expected can be
    /// a late word of the host before: the one that runs must not lose its screen
    /// and go on.
    #[test]
    fn a_close_that_was_not_expected_disconnects_the_host_that_runs() {
        let now = Instant::now();
        for mut app in [
            starting(now),
            connecting(now),
            at_invite(now),
            at_approval(now),
            at_live(now),
        ] {
            let closed = || Report::HostClosed { in_time: true };
            let effects = app.report(closed(), now);
            assert!(matches!(effects[..], [Effect::Disconnect]), "{effects:?}");
            assert!(matches!(app.screen(), Screen::Ended(_)));
            assert_eq!(offer(&app, Control::NewInvite), Some(false));
            assert!(app.report(closed(), now).is_empty());
            assert_eq!(offer(&app, Control::NewInvite), Some(true));
        }
        // After its last event it is expected.
        let mut app = at_end(now);
        assert!(
            app.report(Report::HostClosed { in_time: true }, now)
                .is_empty()
        );
        assert_eq!(offer(&app, Control::NewInvite), Some(true));
    }

    #[test]
    fn close_disconnects_a_host_that_is_not_closed_yet() {
        let now = Instant::now();
        let mut failed = at_invite(now);
        let error = ConnectorError::Unauthorized;
        failed.event(HostEvent::RelayFailed { error }, now);
        for mut app in [failed, at_end(now)] {
            assert_eq!(offer(&app, Control::Close), Some(true));
            let effects = app.action(Action::Close, now);
            assert!(matches!(effects[..], [Effect::Disconnect]), "{effects:?}");
            assert!(matches!(app.screen(), Screen::Closing));
        }
    }

    #[test]
    fn closing_the_window_disconnects_and_exits_once_the_host_is_closed() {
        let now = Instant::now();
        for mut app in [
            starting(now),
            at_invite(now),
            at_approval(now),
            at_live(now),
        ] {
            let effects = app.action(Action::CloseWindow, now);
            assert!(matches!(effects[..], [Effect::Disconnect]), "{effects:?}");
            assert!(matches!(app.screen(), Screen::Closing));
            assert!(app.action(Action::CloseWindow, now).is_empty());
            assert!(app.event(request("late"), now).is_empty());
            assert!(matches!(app.screen(), Screen::Closing));
            let effects = app.report(Report::HostClosed { in_time: true }, now);
            assert!(matches!(effects[..], [Effect::Exit]), "{effects:?}");
        }
        for mut app in [without_setup(now), at_start(now)] {
            let effects = app.action(Action::CloseWindow, now);
            assert!(matches!(effects[..], [Effect::Exit]), "{effects:?}");
        }
        // Cancelled, and not closed yet: it has been told already.
        let mut app = at_invite(now);
        app.action(Action::Cancel, now);
        assert!(app.action(Action::CloseWindow, now).is_empty());
        assert!(matches!(app.screen(), Screen::Closing));
        let effects = app.report(Report::HostClosed { in_time: true }, now);
        assert!(matches!(effects[..], [Effect::Exit]), "{effects:?}");
    }

    #[test]
    fn close_with_a_host_shows_closing_and_disconnects_without_asking() {
        let now = Instant::now();
        for mut app in [
            starting(now),
            at_invite(now),
            at_approval(now),
            at_live(now),
        ] {
            let effects = app.action(Action::CloseWindow, now);
            assert!(matches!(effects[..], [Effect::Disconnect]), "{effects:?}");
            assert!(matches!(app.screen(), Screen::Closing));
            let only_the_language = [Offer {
                control: Control::LanguageSwitch,
                enabled: true,
            }];
            assert_eq!(app.offers(), only_the_language);
        }
    }

    #[test]
    fn close_without_a_host_exits() {
        let now = Instant::now();
        let mut over = at_end(now);
        over.report(Report::HostClosed { in_time: true }, now);
        for mut app in [at_start(now), over, App::already_open(Language::En)] {
            let effects = app.action(Action::CloseWindow, now);
            assert!(matches!(effects[..], [Effect::Exit]), "{effects:?}");
        }
    }

    /// The driver waits [`CLOSE_TIMEOUT`] and then says so.
    #[test]
    fn closing_ends_when_the_host_is_closed_or_after_30_seconds() {
        let now = Instant::now();
        let mut app = closing(now);
        let effects = app.report(Report::HostClosed { in_time: true }, now);
        assert!(matches!(effects[..], [Effect::Exit]), "{effects:?}");

        let mut cancelled = at_invite(now);
        cancelled.action(Action::Cancel, now);
        cancelled.action(Action::CloseWindow, now);
        for (mut app, session) in [(closing(now), true), (cancelled, false)] {
            let late = now + CLOSE_TIMEOUT;
            let effects = app.report(Report::HostClosed { in_time: false }, late);
            assert!(effects.is_empty(), "{effects:?}");
            let Screen::Ended(ended) = app.screen() else {
                panic!("{:?}", app.screen());
            };
            assert_eq!(ended.heading, Text::NotClosedHeading);
            assert_eq!(ended.sentence, Text::NotClosedInTime);
            assert_eq!(ended.access, None);
            assert_eq!(ended.summary.is_some(), session);
            assert_eq!(offer(&app, Control::NewInvite), Some(false));
            // It was waited for: the second time the program ends.
            assert!(matches!(
                app.action(Action::CloseWindow, late)[..],
                [Effect::Exit]
            ));
        }
    }

    #[test]
    fn a_full_channel_to_the_window_ends_the_session() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        only_disconnects(&app.window_is_full(now));
        assert!(live(&app).disconnecting);
        nothing(&app.window_is_full(now));
        // Without a host there is nothing to end.
        nothing(&at_start(now).window_is_full(now));
    }

    #[test]
    fn a_full_channel_to_a_window_that_is_away_ends_nothing() {
        let now = Instant::now();
        let mut app = drawn_live(now);
        app.action(Action::Window(Presence::Away), now);
        nothing(&app.window_is_full(now));
        assert_eq!(offer(&app, Control::Disconnect), Some(true));
        app.action(Action::Window(Presence::Asked), now);
        only_disconnects(&app.window_is_full(now));
    }

    /// Whichever screen it was: nothing on it acts on a host that was told to
    /// disconnect, and no line says yet that nobody had access.
    #[test]
    fn a_host_the_watch_ended_before_a_session_has_no_controls_left() {
        let now = Instant::now();
        for mut app in [
            starting(now),
            connecting(now),
            at_invite(now),
            at_approval(now),
        ] {
            only_disconnects(&app.window_is_full(now));
            // A request that was on its way.
            nothing(&app.event(request("late"), now));
            let Screen::Ended(ended) = app.screen() else {
                panic!("{:?}", app.screen());
            };
            assert_eq!(ended.sentence, Text::SpentWindowCouldNotShow);
            assert_eq!(ended.access, None);
            let offers: Vec<_> = app
                .offers()
                .iter()
                .map(|offer| (offer.control, offer.enabled))
                .collect();
            assert_eq!(
                offers,
                [
                    (Control::LanguageSwitch, true),
                    (Control::ShowLogFolder, true),
                    (Control::BackToStart, false),
                    (Control::Close, true),
                    (Control::NewInvite, false),
                ]
            );
            app.report(Report::HostClosed { in_time: true }, now);
            let Screen::Ended(ended) = app.screen() else {
                panic!("{:?}", app.screen());
            };
            assert_eq!(ended.sentence, Text::SpentWindowCouldNotShow);
            assert_eq!(ended.access, Some(Text::NobodyHadAccess));
            assert_eq!(offer(&app, Control::NewInvite), Some(true));
        }
    }

    #[test]
    fn disconnect_is_shown_as_disconnecting_and_rows_go_on_arriving() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.action(Action::Disconnect, now);
        let rows = app.view().unwrap().rows();
        app.event(HostEvent::InfoSent { seq: 1 }, now);
        assert!(app.view().unwrap().rows() > rows);
        assert!(live(&app).disconnecting);
    }

    #[test]
    fn a_host_that_did_not_start_leaves_a_way_on() {
        let now = Instant::now();
        let failed = || Report::StartFailed(HostError::Randomness);
        let mut app = starting(now);
        assert!(app.report(failed(), now).is_empty());
        assert!(matches!(app.screen(), Screen::Ended(_)));
        assert_eq!(offer(&app, Control::NewInvite), Some(true));
        // Cancelled before it failed.
        let mut app = starting(now);
        app.action(Action::Cancel, now);
        app.report(failed(), now);
        assert!(matches!(app.screen(), Screen::Start(_)));
        assert_eq!(offer(&app, Control::GetHelp), Some(true));
        // Closed before it failed.
        let mut app = starting(now);
        app.action(Action::CloseWindow, now);
        assert!(matches!(app.report(failed(), now)[..], [Effect::Exit]));
    }

    #[test]
    fn a_host_that_did_not_close_in_time_lets_no_other_start() {
        let now = Instant::now();
        let mut app = at_invite(now);
        app.action(Action::Cancel, now);
        app.report(Report::HostClosed { in_time: false }, now);
        assert!(matches!(app.screen(), Screen::Ended(_)));
        assert_eq!(offer(&app, Control::NewInvite), Some(false));
        assert!(app.action(Action::NewInvite, now).is_empty());
        // Closing does not wait for it a second time.
        assert!(matches!(app.action(Action::Close, now)[..], [Effect::Exit]));
        app.report(Report::HostClosed { in_time: true }, now);
        assert_eq!(offer(&app, Control::NewInvite), Some(true));
    }

    #[test]
    fn a_second_start_offers_close_and_nothing_else() {
        let now = Instant::now();
        let mut app = App::already_open(Language::De);
        let only_close = [Offer {
            control: Control::Close,
            enabled: true,
        }];
        assert_eq!(app.language(), Language::De);
        for action in [
            Action::GetHelp,
            Action::NewInvite,
            Action::Cancel,
            Action::CopyInvite,
            Action::Digit(1),
            Action::ClickInWindow,
            Action::Allow,
            Action::Deny,
            Action::Disconnect,
            Action::CopyPath,
            Action::ShowLogFolder,
            Action::SetLanguage(Language::En),
        ] {
            let effects = app.action(action.clone(), now);
            assert!(effects.is_empty(), "{action:?}: {effects:?}");
            assert_eq!(app.offers(), only_close);
        }
        app.event(request("anna"), now);
        assert!(matches!(app.screen(), Screen::AlreadyOpen));
        assert_eq!(app.offers(), only_close);
        for action in [Action::Close, Action::CloseWindow] {
            assert!(matches!(app.action(action, now)[..], [Effect::Exit]));
        }
    }

    #[test]
    fn the_title_is_one_of_three() {
        for app in on_every_screen(Instant::now()) {
            let expected = match app.screen() {
                Screen::Approval(_) => Text::TitleRequest,
                Screen::Live(_) => Text::TitleSession,
                _ => Text::Title,
            };
            assert_eq!(title(app.screen()), expected, "{:?}", app.screen());
        }
    }

    #[test]
    fn show_log_folder_is_offered_disabled_without_a_file_manager() {
        let now = Instant::now();
        for shows_folder in [
            ShowsFolder::Yes,
            ShowsFolder::NoProgram,
            ShowsFolder::Elevated,
        ] {
            let mut app = at_live(now);
            app.start.shows_folder = shows_folder;
            let can_show_folder = shows_folder == ShowsFolder::Yes;
            assert_eq!(offer(&app, Control::ShowLogFolder), Some(can_show_folder));
            let effects = app.action(Action::ShowLogFolder, now);
            if can_show_folder {
                assert!(
                    matches!(&effects[..], [Effect::ShowFolder(path)] if path.as_os_str() == "/logs"),
                    "{effects:?}"
                );
            } else {
                assert!(effects.is_empty(), "{effects:?}");
            }
        }
    }

    /// Where the folder is, on the screens with the button, if it was said why.
    fn folder_note(app: &App) -> Option<(Text, Vec<&str>)> {
        let note = match app.screen() {
            Screen::Live(live) => live.folder.as_ref(),
            Screen::Ended(ended) => ended.folder.as_ref(),
            other => panic!("{other:?}"),
        };
        note.map(|note| (note.sentence, note.rows.iter().map(Shown::as_str).collect()))
    }

    fn app_that(shows_folder: ShowsFolder, now: Instant) -> App {
        let start = Start {
            shows_folder,
            ..start()
        };
        let mut app = App::new(start, now);
        app.action(Action::GetHelp, now);
        app
    }

    #[test]
    fn an_elevated_app_says_where_the_folder_is_and_why_it_does_not_open_it() {
        let now = Instant::now();
        for (shows_folder, expected) in [
            (ShowsFolder::Yes, None),
            (ShowsFolder::NoProgram, None),
            (
                ShowsFolder::Elevated,
                Some((Text::FolderNotOpenedElevated, vec!["/logs"])),
            ),
        ] {
            let mut app = app_that(shows_folder, now);
            app.event(HostEvent::SessionActive { audit_log: None }, now);
            assert!(matches!(app.screen(), Screen::Live(_)));
            assert_eq!(folder_note(&app), expected);
            // Nobody was asked to show it, so no answer changes what is said.
            if shows_folder == ShowsFolder::Elevated {
                for said in [Ok(()), Err("denied".to_owned())] {
                    app.report(Report::FolderShown(said), now);
                    assert_eq!(folder_note(&app), expected);
                }
            }
            let reason = EndReason::HelperDisconnected;
            app.event(HostEvent::SessionEnded { reason }, now);
            let reason = SpendReason::SessionEnded;
            app.event(HostEvent::InviteSpent { reason }, now);
            assert!(matches!(app.screen(), Screen::Ended(_)));
            assert_eq!(folder_note(&app), expected);
            app.report(Report::HostClosed { in_time: false }, now);
            assert_eq!(folder_note(&app), expected);

            // Ends without a session, each made in a place of its own.
            let mut app = app_that(shows_folder, now);
            let reason = SpendReason::Expired;
            app.event(HostEvent::InviteSpent { reason }, now);
            app.report(Report::HostClosed { in_time: false }, now);
            assert_eq!(folder_note(&app), expected);
            let mut app = app_that(shows_folder, now);
            let error = HostError::Randomness;
            app.report(Report::StartFailed(error), now);
            assert_eq!(folder_note(&app), expected);
            let mut app = app_that(shows_folder, now);
            let error = ConnectorError::Unavailable(Trouble::CertificateNotTrusted, "x".into());
            app.event(HostEvent::RelayFailed { error }, now);
            assert_eq!(folder_note(&app), expected);
        }
    }

    /// An app with its logs there, in a session, that says where they are.
    fn live_with(folder: impl Into<PathBuf>, shows_folder: ShowsFolder, now: Instant) -> App {
        let start = Start {
            shows_folder,
            log_folder: folder.into(),
            ..start()
        };
        let mut app = App::new(start, now);
        app.action(Action::GetHelp, now);
        app.event(HostEvent::SessionActive { audit_log: None }, now);
        app
    }

    fn over(app: &mut App, now: Instant) {
        let reason = SpendReason::SessionEnded;
        app.event(HostEvent::InviteSpent { reason }, now);
    }

    fn is_copied(app: &App) -> bool {
        match app.screen() {
            Screen::Live(live) => live.folder_copied,
            Screen::Ended(ended) => ended.folder_copied,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_exact_path_of_the_folder_is_copied_and_only_on_a_press() {
        let now = Instant::now();
        let long = format!("C:\\{}", "ein langer Name\\".repeat(300));
        for folder in [
            "/logs",
            "C:\\Users\\Jörg Müßig\\AppData\\Local\\reachshell\\host",
            "/Users/anna/Library/Application Support/a, b & %PATH%/",
            long.as_str(),
        ] {
            for ended in [false, true] {
                let mut app = live_with(folder, ShowsFolder::Elevated, now);
                if ended {
                    over(&mut app, now);
                }
                assert_eq!(offer(&app, Control::CopyPath), Some(true), "{folder}");
                assert!(!is_copied(&app));
                let effects = app.action(Action::CopyPath, now);
                assert!(
                    matches!(&effects[..], [Effect::CopyPath(path)] if path == folder),
                    "{effects:?}"
                );
                // For a moment, counted from the last press.
                assert!(is_copied(&app));
                app.action(Action::CopyPath, now + secs(1));
                let gone = now + secs(1) + COPIED_FOR;
                assert!(app.tick(gone - Duration::from_millis(1)).is_empty());
                assert!(is_copied(&app));
                let before = app.revision();
                assert!(app.tick(gone).is_empty());
                assert!(!is_copied(&app) && app.revision() > before);
            }
        }
    }

    #[test]
    fn the_path_can_be_copied_wherever_it_is_named_and_nowhere_else() {
        let now = Instant::now();
        for shows_folder in [ShowsFolder::Yes, ShowsFolder::NoProgram] {
            let mut app = live_with("/logs", shows_folder, now);
            assert_eq!(offer(&app, Control::CopyPath), None);
            assert!(app.action(Action::CopyPath, now).is_empty());
            app.report(Report::FolderShown(Err("denied".into())), now);
            // Only one that was asked to show it can have failed to.
            let expected = (shows_folder == ShowsFolder::Yes).then_some(true);
            assert_eq!(offer(&app, Control::CopyPath), expected);
            over(&mut app, now);
            assert_eq!(offer(&app, Control::CopyPath), expected);
        }
        for app in on_every_screen(now) {
            // These name it in any case.
            let expected = matches!(app.screen(), Screen::Settings(_)).then_some(true);
            assert_eq!(offer(&app, Control::CopyPath), expected);
        }
    }

    /// Else the clipboard would hold something else than what the person sees.
    #[test]
    fn a_path_that_is_not_drawn_as_it_is_cannot_be_copied() {
        let now = Instant::now();
        let mut folders: Vec<PathBuf> = [
            "/logs\n/rm",
            "/logs\r",
            "/lo\tgs",
            "/logs\u{1b}[2J",
            "/logs/\u{202e}gpj.exe",
            "/lo\u{200b}gs",
        ]
        .map(PathBuf::from)
        .into();
        // A name that is no text, as each system can have one.
        #[cfg(unix)]
        let name: std::ffi::OsString =
            std::os::unix::ffi::OsStringExt::from_vec(b"/lo\xffgs".to_vec());
        #[cfg(windows)]
        let name: std::ffi::OsString =
            std::os::windows::ffi::OsStringExt::from_wide(&[0x43, 0x3a, 0x5c, 0xd800, 0x61]);
        folders.push(name.into());
        for folder in folders {
            let mut app = live_with(&folder, ShowsFolder::Elevated, now);
            assert!(folder_note(&app).is_some());
            for _ in 0..2 {
                assert_eq!(offer(&app, Control::CopyPath), None, "{folder:?}");
                assert!(app.action(Action::CopyPath, now).is_empty());
                assert!(!is_copied(&app));
                over(&mut app, now);
            }
        }
    }

    /// The host did not start since that very folder could not be made: it is named
    /// with that, and is not to be found.
    #[test]
    fn a_folder_that_could_not_be_made_is_not_said_to_be_found() {
        let now = Instant::now();
        let mut app = app_that(ShowsFolder::Elevated, now);
        let error = std::io::Error::other("/logs: denied");
        app.report(Report::StartFailed(HostError::AuditDir(error)), now);
        assert_eq!(the_end(&app).detail[0].as_str(), "/logs");
        assert_eq!(folder_note(&app), None);
    }

    /// But the one of a second start, which has nothing but Close.
    #[test]
    fn the_language_switch_is_offered_on_every_screen() {
        let now = Instant::now();
        for mut app in on_every_screen(now) {
            if matches!(app.screen(), Screen::AlreadyOpen) {
                continue;
            }
            assert_eq!(offer(&app, Control::LanguageSwitch), Some(true));
            let effects = app.action(Action::SetLanguage(Language::De), now);
            assert!(
                matches!(effects[..], [Effect::StoreLanguage(Language::De)]),
                "{effects:?}"
            );
            assert_eq!(app.language(), Language::De);
            // The one that is set already is not stored again.
            assert!(
                app.action(Action::SetLanguage(Language::De), now)
                    .is_empty()
            );
        }
    }

    #[test]
    fn the_revision_rises_with_every_event_and_not_without_a_change() {
        let now = Instant::now();
        for mut app in on_every_screen(now) {
            let before = app.revision();
            app.event(HostEvent::RelayRestored, now);
            assert!(app.revision() > before, "{:?}", app.screen());
            let before = app.revision();
            app.tick(now);
            app.action(Action::EraseDigit, now);
            assert_eq!(app.revision(), before, "{:?}", app.screen());
        }
    }
}
