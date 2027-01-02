//! What each screen of the app shows.
//!
//! Text of foreign origin is a [`Shown`]; everything else is a sentence of the
//! program or a value it made itself.

use std::path::Path;
use std::time::Duration;

use reach_proto::setup::RelaySetup;
use reach_text::{Shown, shown_line};
use zeroize::{Zeroize as _, Zeroizing};

use crate::helping::{EndFailed, NoSentence, SessionName, SessionState};
use crate::model::{Shipped, path};
use crate::{Filled, Text, Value};

/// The relay a host would use, as far as a screen may know it: no field can
/// hold the access token.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Relay {
    /// Its host and port.
    pub host_and_port: Shown,
    /// The whole address, as a helper enters one. It never has the access token.
    pub address: Shown,
    /// Whether the setup text carries an access token.
    pub has_token: bool,
    /// Where the setup text came from.
    pub source: Source,
}

/// What a screen may know of the relay in this setup text.
#[must_use]
pub fn relay_of(setup: &RelaySetup, source: Source) -> Relay {
    Relay {
        host_and_port: shown_line(setup.relay.authority()),
        address: shown_line(setup.relay.as_str()),
        has_token: setup.access_token.is_some(),
        source,
    }
}

impl Relay {
    /// What stands beside it: whether there is an access token.
    #[must_use]
    pub fn access(&self) -> Text {
        if self.has_token {
            Text::WithToken
        } else {
            Text::WithoutToken
        }
    }
}

/// Where the setup text in force came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// It was pasted once and stored.
    Stored,
    /// It is in the file beside the program.
    BesideProgram,
}

impl Source {
    /// What stands beside the relay.
    #[must_use]
    pub fn text(self) -> Text {
        match self {
            Self::Stored => Text::FromSetupText,
            Self::BesideProgram => Text::FromBesideProgram,
        }
    }
}

/// The file with a setup text that a [`Problem`] is of.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SettingsFile {
    /// The one the app stored, with its path.
    Stored(Shown),
    /// The one beside the program. Drawn as [`Text::BesideUnusable`].
    BesideProgram,
}

/// What went wrong with the settings, drawn from top to bottom.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Problem {
    /// The file that cannot be used. None if it is of none, or the sentence names it.
    pub of: Option<SettingsFile>,
    /// What there is to say.
    pub sentence: Text,
    /// What belongs to it, on rows of its own: what the system said, as a rule.
    pub rows: Vec<Shown>,
}

/// The one screen the window shows.
///
/// `Debug` leaves out the invite, the digits that were typed and the verification code.
#[derive(Clone, Debug)]
pub enum Screen {
    /// Asks for a setup text, which names the relay to start a host with.
    Setup(SetupScreen),
    /// The settings, which are reached only while there is no host.
    Settings(SettingsScreen),
    /// "What would you like to do?"
    Start(StartScreen),
    /// Asks a helper for the address and the access token of their relay.
    HelperRelay(HelperRelayScreen),
    /// A helper gets ready for a session.
    Prepare(PrepareScreen),
    /// A helper's session is being started.
    Connecting(ConnectingScreen),
    /// The verification code, which the helper tells the other person.
    Code(CodeScreen),
    /// A helper's session that is active.
    Work(WorkScreen),
    /// A helper's session is over.
    HelperEnded(HelperEndedScreen),
    /// Helper's sessions are being ended.
    SessionEnding(SessionEndingScreen),
    /// The window is to close while helper's sessions go on.
    LeaveRunning(LeaveRunningScreen),
    /// The host is being started and has said nothing yet.
    Starting,
    /// The invite, or why there is none yet.
    Invite(InviteScreen),
    /// A helper signed in and waits for the host person.
    Approval(ApprovalScreen),
    /// A session is active.
    Live(LiveScreen),
    /// The window is to close, and waits for the host to be closed.
    Closing,
    /// The host is over, however far it got.
    Ended(EndedScreen),
    /// The app is open already, in another window.
    AlreadyOpen,
}

/// Setup. What is typed or pasted is not here: the window hands it on with
/// [`Action::PasteSetup`](crate::Action::PasteSetup), and the model keeps none.
#[derive(Clone, Debug)]
pub struct SetupScreen {
    /// Why the setup text that is there, or the one that was pasted last, cannot be
    /// used, or what could not be done with it.
    pub problems: Vec<Problem>,
    /// Whether it was opened from the settings, to put another one in the place of what
    /// is there. The way back leads to those then, and else to Start or to the helper's
    /// relay.
    pub replacing: bool,
}

/// The settings.
#[derive(Clone, Debug)]
pub struct SettingsScreen {
    /// The relay a host would use.
    pub relay: Option<Relay>,
    /// What there is to say of the file beside the program, whether or not it is
    /// the one in force.
    pub beside: Vec<Problem>,
    /// Where the audit logs are, on a row of its own.
    pub log_folder: Shown,
    /// Whether its path was copied just now.
    pub folder_copied: bool,
    /// The version of the app.
    pub version: &'static str,
    /// Whether a session ends if the window should draw and does not. The settings
    /// have to say it if not.
    pub frames_watched: bool,
    /// How far "Set up command line" is. Some of it is a panel in the place of
    /// everything else.
    pub command_line: CommandLine,
    /// What went wrong.
    pub problems: Vec<Problem>,
}

/// "Set up command line": puts the program that came with the app where a terminal
/// finds it, and takes it away again.
#[derive(Clone, Debug)]
pub enum CommandLine {
    /// The program is not beside the app. The button is there, disabled, with the
    /// reason.
    NotShipped,
    /// It is not offered, and nothing is said of it: the app runs elevated, so that it
    /// would write with rights that this does not need, or for another user. Also where
    /// the system does not say where this user's files are.
    Elevated,
    /// The buttons in the settings. [`offered`](Self::offered) makes it.
    Offered {
        /// The program that came with the app.
        shipped: Shown,
        /// Where the copy goes.
        target: Shown,
        /// Whether something is there.
        replaces: bool,
        /// Whether what this sets up is there, or a part of it.
        set_up_already: bool,
    },
    /// A panel: what will happen. Nothing did yet.
    Asking {
        /// The program that came with the app.
        shipped: Shown,
        /// Where the copy goes.
        target: Shown,
        /// Whether what is there is replaced.
        replaces: bool,
        /// What else is changed, or that nothing is.
        changes: Text,
    },
    /// A panel: what is there is not what came with the app. It is there still.
    AskingToRemoveOther {
        /// Where.
        target: Shown,
    },
    /// A panel: it is set up.
    Done {
        /// What was done. None if nothing was copied.
        done: Option<Text>,
        /// What the person adds to a file of their shell, if the terminal does not find
        /// the program. The app changes no such file.
        line_to_add: Option<&'static str>,
        /// What is left to do, above the line if there is one.
        note: Option<Text>,
        /// Whether the line was copied just now.
        copied: bool,
    },
    /// A panel: it is gone.
    Removed,
    /// A panel: what could not be done, and what the system said.
    Failed(Note),
}

impl CommandLine {
    /// Offers to copy `shipped` to `target`.
    #[must_use]
    pub fn offered(shipped: &Path, target: &Path, replaces: bool, set_up_already: bool) -> Self {
        Self::Offered {
            shipped: path(shipped),
            target: path(target),
            replaces,
            set_up_already,
        }
    }

    /// Whether it stands in the place of the settings, with controls of its own.
    #[must_use]
    pub fn is_panel(&self) -> bool {
        !matches!(
            self,
            Self::NotShipped | Self::Elevated | Self::Offered { .. }
        )
    }
}

/// How a terminal comes to look in the folder of the copy.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SearchPath {
    /// The app adds the folder to the search path that the system keeps for the user:
    /// Windows.
    Changed,
    /// The person adds a line to a file of their shell, if it is needed.
    ByHand {
        /// The line.
        line: &'static str,
        /// Which file, as a sentence above it.
        note: Text,
    },
}

/// Start.
#[derive(Clone, Debug)]
pub struct StartScreen {
    /// The relay a host or a session would use, or why there is none.
    pub relay: RelayAtStart,
    /// Whether the app, and so every command, has administrator rights.
    pub elevated: bool,
    /// Whether this app can give help.
    pub give_help: GiveHelp,
    /// The sessions in which the person's agents help, by name. Only some if there are
    /// very many.
    pub sessions: Vec<SessionRow>,
    /// How many more there are.
    pub more: u64,
    /// What went wrong: with a setup text whose disk answered only when the person had
    /// come here, or with a restart as administrator.
    pub problems: Vec<Problem>,
}

impl StartScreen {
    /// Whether each row of the list stands where it stood on this one, drawn in the same
    /// language: the same sessions, and above them the same words. What a row says of its
    /// session moves none. The line below the rows counts by being there: without it a
    /// list that is scrolled to its end comes down.
    pub(crate) fn keeps_the_rows_of(&self, before: &Self) -> bool {
        let names = |start: &Self| {
            let rows = start.sessions.iter().map(|row| row.name);
            rows.collect::<Vec<_>>()
        };
        names(self) == names(before)
            && (self.more > 0) == (before.more > 0)
            && self.relay == before.relay
            && self.problems == before.problems
    }
}

/// What Start says of the relay.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RelayAtStart {
    /// This one is used.
    Ready(Relay),
    /// None is set up.
    Missing,
    /// What names it cannot be used.
    Problem(Problem),
}

/// What there is to "Give help".
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GiveHelp {
    /// The button.
    Offered,
    /// Why there is none: a session of an app that runs elevated would run so too, and
    /// an agent without those rights could not reach it.
    Elevated,
}

/// A session on Start.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SessionRow {
    /// What it is called.
    pub name: SessionName,
    /// How it is.
    pub state: SessionState,
    /// Whether it was told to end, which is said in the place of the state.
    pub ending: bool,
}

/// The helper's relay. What is in the token field is not here, nor that there is a
/// token stored: the window hands it on with
/// [`Action::ContinueRelay`](crate::Action::ContinueRelay), and the model keeps none.
#[derive(Clone, Debug)]
pub struct HelperRelayScreen {
    /// What is in the address field. While the relay is asked it is the one that is.
    pub address: String,
    /// How far it is.
    pub state: RelayEntry,
    /// Where the way back leads.
    pub came_from: CameFrom,
    /// What is wrong with a stored file, and that the disk is late.
    pub problems: Vec<Problem>,
}

/// How far the helper's relay is.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RelayEntry {
    /// The person enters it.
    Entering {
        /// Why what was entered last is none. Nobody was asked about it.
        wrong: Option<Text>,
    },
    /// The relay is being asked. Also while the disk stores what it let in.
    Checking,
    /// Something answered, and it cannot be used for this reason. Nothing was stored.
    Refused(Text),
    /// The relay could not be asked, for this reason. Nothing was stored, and it can be
    /// asked again or stored without a check.
    NotAsked(Text),
    /// The disk could not store it. This is what the system said, which belongs below
    /// [`Text::RelayNotStored`].
    NotStored(Shown),
}

/// Where the helper's relay was opened from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CameFrom {
    /// "Give help" on Start, without a relay.
    Start,
    /// "Change relay" on Prepare.
    Prepare,
}

/// Prepare, for a helper with a relay. What is in the field for the invite is not here:
/// the window hands it on with [`Action::Connect`](crate::Action::Connect), and the model
/// keeps none.
#[derive(Clone, Debug)]
pub struct PrepareScreen {
    /// The relay in use, whose setup text can be copied.
    pub relay: Relay,
    /// Whether the relay was checked before it was stored. None if it was not entered by
    /// the helper in this run of the app.
    pub checked: Option<bool>,
    /// What was typed for who is helped.
    pub person: String,
    /// What the session will be called, as far as that is known before the invite is.
    pub name_to_come: String,
    /// What is in the field for the helper's own name.
    pub own_name: String,
    /// What the other person will read there, by the rules of the host.
    pub other_sees: Shown,
    /// That the disk is late, what it could not do, or what is wrong with the text that
    /// was pasted for an invite.
    pub problems: Vec<Problem>,
    /// Why there is no session, if one was to be started. It stands on top.
    pub above: Option<Filled>,
    /// What the session process said of that, on a row of its own.
    pub reason: Option<Shown>,
    /// The program that "Connect" needs. Without it the screen says what to do.
    pub program: Shipped,
    /// What others can do with the file beside the program, if that is in use.
    pub beside_warning: Vec<Text>,
}

/// While a helper's session is being started.
#[derive(Clone, Debug)]
pub struct ConnectingScreen {
    /// Host and port of the relay that the invite names.
    pub relay: Shown,
}

/// The verification code of a helper's session, which waits for the approval.
///
/// The digits are wiped on drop, in every copy, and `Debug` leaves them out: they are
/// what the two people compare by voice.
#[derive(Clone)]
pub struct CodeScreen {
    /// What the session is called.
    pub name: SessionName,
    /// Each 0 to 9. None while they are hidden, and until the session has told them.
    pub digits: Option<[u8; 6]>,
    /// About how long there is for the approval. None for a session that this run of the
    /// app did not start: it is not known since when that waits.
    pub left: Option<Duration>,
}

impl CodeScreen {
    /// How long there is, in whole minutes and rounded up: the host's clock decides.
    #[must_use]
    pub fn time_left(&self) -> Option<Filled> {
        let minutes = self.left?.as_millis().div_ceil(60_000);
        let minutes = Value::Count(u64::try_from(minutes).unwrap_or(u64::MAX));
        Some((Text::CodeTimeLeft, vec![("time", minutes)]))
    }
}

impl Drop for CodeScreen {
    fn drop(&mut self) {
        self.digits.zeroize();
    }
}

impl std::fmt::Debug for CodeScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeScreen")
            .field("name", &self.name)
            .field("has_digits", &self.digits.is_some())
            .field("left", &self.left)
            .finish()
    }
}

/// A helper's session that is active, without the rows of its log, which are in
/// [`App::view`](crate::App::view). Nothing of the log is evidence:
/// [`Text::LogIsOverview`] belongs beside the rows.
#[derive(Clone, PartialEq, Debug)]
pub struct WorkScreen {
    /// What it is called.
    pub name: SessionName,
    /// How long it has been active. None without a log, which alone says so.
    pub since: Option<Duration>,
    /// What there was so far. None without a log.
    pub counts: Option<WorkCounts>,
    /// What the helper gives their agent, in the language of the app.
    pub sentence: Result<String, NoSentence>,
    /// What there is of the log.
    pub log: LogShown,
}

/// What there was in a helper's session, as their own log says.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WorkCounts {
    /// How long it has been active, or was.
    pub lasted: Duration,
    /// The commands.
    pub commands: u64,
    /// Those of them that did not end by themselves.
    pub stopped: u64,
    /// The files that went whole to the other computer.
    pub files_to_other: u64,
    /// The files that came whole from it.
    pub files_from_other: u64,
}

/// What a helper sees of the log of a session.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LogShown {
    /// It is being looked for.
    Looking,
    /// It was found and is long. What has been read is shown.
    Reading,
    /// What is in it is shown.
    Shown,
    /// None was found.
    NotFound,
    /// More than one fits, so none is shown.
    Several,
    /// The app runs with administrator rights and reads none.
    Elevated,
}

/// While helper's sessions are being ended.
#[derive(Clone, Debug)]
pub struct SessionEndingScreen {
    /// Those of which it is not known that they have ended.
    pub names: Vec<SessionName>,
    /// Whether there is a way out: once an answer was no end, or none came in time.
    pub may_go_back: bool,
    /// Why one of them may still run.
    pub failed: Option<EndFailed>,
    /// Whether the window closes when all have ended.
    pub closes: bool,
}

/// The question at closing the window while sessions of this run go on.
#[derive(Clone, Debug)]
pub struct LeaveRunningScreen {
    /// Which.
    pub names: Vec<SessionName>,
}

/// The end of a helper's session, or of the wait for its approval.
#[derive(Clone, Debug)]
pub struct HelperEndedScreen {
    /// Why it ended.
    pub why: Filled,
    /// What was said of that and is no sentence of the program's.
    pub line: Option<Shown>,
    /// What there was in it. None without a log.
    pub summary: Option<WorkCounts>,
    /// Where the audit logs are.
    pub log_folder: Shown,
}

/// The time before a helper connects.
#[derive(Clone, Debug)]
pub struct InviteScreen {
    /// The relay's host and port, for a widget of their own.
    pub relay: Shown,
    /// How far the invite is.
    pub state: InviteState,
    /// What the host found when it started.
    pub notes: Vec<Note>,
    /// Whether the invite was copied a moment ago.
    pub copied: bool,
}

/// How far the invite is.
#[derive(Clone)]
pub enum InviteState {
    /// The host is taking its place at the relay.
    Connecting,
    /// The relay cannot be used, for this reason. The host goes on trying for as
    /// long as this is the state, so [`Text::StillTrying`] belongs beside it:
    /// when it stops, it says `RelayFailed`, which ends this screen.
    Unreachable(Text),
    /// The invite can be handed on.
    Ready {
        /// The invite. A secret until it is spent.
        invite: Zeroizing<String>,
        /// How long it stays usable.
        left: Duration,
        /// Why the relay cannot be used at the moment. As with
        /// [`Unreachable`](Self::Unreachable), the host goes on trying.
        relay_trouble: Option<Text>,
    },
}

impl std::fmt::Debug for InviteState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connecting => f.write_str("Connecting"),
            Self::Unreachable(why) => f.debug_tuple("Unreachable").field(why).finish(),
            Self::Ready {
                left,
                relay_trouble,
                ..
            } => f
                .debug_struct("Ready")
                .field("left", left)
                .field("relay_trouble", relay_trouble)
                .finish_non_exhaustive(),
        }
    }
}

/// A helper waits for an answer.
#[derive(Clone)]
pub struct ApprovalScreen {
    /// What the helper calls itself, for a widget of its own with
    /// [`Text::NotVerified`] beside it.
    pub label: Shown,
    /// The whole fingerprint of the device key. A plain text because the host
    /// core computes it: groups of letters, so it holds nothing that could steer
    /// a screen and no digit. A helper cannot write it, but it can try keys
    /// until it likes some of its letters (threat 24).
    pub device: String,
    /// Whether commands will have administrator rights.
    pub elevated: bool,
    /// What the code boxes hold, at most six, each 0 to 9. Wiped on drop, in
    /// every copy.
    pub digits: Zeroizing<Vec<u8>>,
    /// How long there is to answer.
    pub left: Duration,
    /// Whether the code boxes take keys yet.
    pub takes_keys: bool,
}

impl std::fmt::Debug for ApprovalScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The typed code is, as a rule, the real one.
        f.debug_struct("ApprovalScreen")
            .field("label", &self.label)
            .field("device", &self.device)
            .field("elevated", &self.elevated)
            .field("digits", &self.digits.len())
            .field("left", &self.left)
            .field("takes_keys", &self.takes_keys)
            .finish()
    }
}

/// The live view without its rows, which are in [`App::view`](crate::App::view).
#[derive(Clone, Debug)]
pub struct LiveScreen {
    /// What the helper calls itself, as on the approval.
    pub label: Shown,
    /// How long the session has been active.
    pub since: Duration,
    /// The commands so far.
    pub commands: u64,
    /// The files so far that went over whole, either way, as the summary counts them.
    /// One that is on its way or failed has its row.
    pub files: u64,
    /// Whether the host was told to disconnect.
    pub disconnecting: bool,
    /// The path of the audit log of this session, on a row of its own.
    pub audit_log: Option<Shown>,
    /// Where the folder of the audit logs is, once it could not be shown, or from
    /// the begin if the app does not open it.
    pub folder: Option<Note>,
    /// Whether the path of the folder was copied just now.
    pub folder_copied: bool,
}

/// The end: of a session, of an attempt that came to none, or of the wait for a
/// host that does not close.
#[derive(Clone, Debug)]
pub struct EndedScreen {
    /// [`Text::EndedHeading`], [`Text::NoSessionHeading`] or
    /// [`Text::NotClosedHeading`]. [`Text::Title`] where nothing is held of any host and
    /// the app has failed beside a session of the helper, of which nothing is claimed.
    pub heading: Text,
    /// Why, in one sentence.
    pub sentence: Text,
    /// A second sentence below it: what is wrong with the relay.
    pub reason: Option<Text>,
    /// What belongs to the sentence, on rows of its own.
    pub detail: Vec<Shown>,
    /// [`Text::NobodyHasAccess`] or [`Text::NobodyHadAccess`]. None as long as it
    /// is not known that the host is over: then nothing on the screen may say so.
    pub access: Option<Text>,
    /// The session, if one became active.
    pub summary: Option<Summary>,
    /// Why "New invite" stays disabled: [`Text::NoOtherInvite`], once the app has
    /// failed. It has a line of its own, apart from [`sentence`](Self::sentence)
    /// and [`reason`](Self::reason): it is not why the host ended.
    pub no_other_invite: Option<Text>,
    /// Whether another setup text would help.
    pub offers_settings: bool,
    /// Where the folder of the audit logs is, once it could not be shown, or from
    /// the begin if the app does not open it.
    pub folder: Option<Note>,
    /// Whether the path of the folder was copied just now.
    pub folder_copied: bool,
}

/// What there was in a session.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Summary {
    /// What the helper calls itself, for a widget of its own with
    /// [`Text::NotVerified`] beside it.
    pub label: Shown,
    /// How long it was active.
    pub duration: Duration,
    /// The commands.
    pub commands: u64,
    /// Those of them that did not end by themselves.
    pub stopped: u64,
    /// The files sent whole from this computer.
    pub sent: u64,
    /// The files that were being sent and did not go over whole. Some or all of
    /// their content may have left this computer.
    pub broken_off: u64,
    /// The files received whole.
    pub received: u64,
    /// The path of its audit log, on a row of its own.
    pub audit_log: Option<Shown>,
}

/// A sentence of the program with foreign text on rows of its own below it.
#[derive(Clone, Debug)]
pub struct Note {
    /// The sentence.
    pub sentence: Text,
    /// The rows.
    pub rows: Vec<Shown>,
}

/// The title of the window: one of three, and never anything foreign.
#[must_use]
pub fn title(screen: &Screen) -> Text {
    match screen {
        Screen::Approval(_) => Text::TitleRequest,
        Screen::Live(_) => Text::TitleSession,
        Screen::Setup(_)
        | Screen::Settings(_)
        | Screen::Start(_)
        | Screen::HelperRelay(_)
        | Screen::Prepare(_)
        // The other two are of access to this computer.
        | Screen::Connecting(_)
        | Screen::Code(_)
        | Screen::Work(_)
        | Screen::HelperEnded(_)
        | Screen::SessionEnding(_)
        | Screen::LeaveRunning(_)
        | Screen::Starting
        | Screen::Invite(_)
        | Screen::Closing
        | Screen::Ended(_)
        | Screen::AlreadyOpen => Text::Title,
    }
}

#[cfg(test)]
mod tests {
    use reach_proto::ids::{AccessToken, RelayUrl};

    use super::*;

    #[test]
    fn a_screen_learns_where_the_relay_is_and_nothing_of_the_token() {
        let url = "wss://relay.example:8443/a/path";
        let setup = |token: Option<&str>| RelaySetup {
            relay: RelayUrl::parse(url).unwrap(),
            access_token: token.map(|token| AccessToken::parse(token).unwrap()),
        };
        let relay = relay_of(&setup(Some("a-token-of-a-test")), Source::BesideProgram);
        assert_eq!(relay.host_and_port.as_str(), "relay.example:8443");
        assert_eq!(relay.address.as_str(), url);
        assert!(relay.has_token);
        assert_eq!(relay.source, Source::BesideProgram);
        assert!(!format!("{relay:?}").contains("a-token"));
        assert!(!relay_of(&setup(None), Source::Stored).has_token);
    }
}
