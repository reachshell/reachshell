//! What holds for the app's model after any sequence of events, actions, ticks
//! and reports, whether the host core would send them in that order or not.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use proptest::prelude::*;
use reach_app::{
    Action, App, Checked, CommandLine, Control, Effect, Elevation, EndFailed, Ended, HelperOrder,
    HelperReport, InviteState, Language, Listed, LogFound, Margin, Offer, PROJECT_RELAY, Presence,
    Relay, Removed, Report, Row, RowText, Screen, SearchPath, SessionName, SessionState, SetUp,
    SetupAtStart, Shipped, Shown, ShowsFolder, Source, Start, StartFailed, Text, VIEW_DEADLINE,
    VIEW_KEPT_BYTES, View, Waited, Why, relay_of, work_view_keeps,
};
use reach_audit::{Exit, MAX_LINE_LEN, OutputDigest, Record, TransferResult};
use reach_host::{ConnectorError, Decision, EndReason, HostError, HostEvent, SpendReason, Trouble};
use reach_proto::exec::Shell;
use reach_proto::ids::{
    DeviceKeyFingerprint, HostKeyFingerprint, OneTimeSecret, RelayUrl, SessionId,
};
use reach_proto::invite::Invite;
use reach_proto::limits::{
    AUDIT_OUTPUT_CAP, MAX_COMMAND_LEN, MAX_CONCURRENT_COMMANDS, MAX_TRANSFER_PATH_LEN,
};
use reach_proto::setup::RelaySetup;
use reach_proto::transfer::Direction;
use reach_text::{Begin, Kind, LineStep, Piece};

const EVENTS: usize = 18;
const INVITE_READY: usize = 5;
const REQUEST: usize = 6;
const NO_LOG: usize = 15;
const RELAY_FAILED: usize = 14;
const INVITE_SPENT: usize = 17;
const SESSION_ACTIVE: usize = 7;
const SESSION_ENDED: usize = 16;

const ENDS: [EndReason; 8] = [
    EndReason::HostDisconnected,
    EndReason::HelperDisconnected,
    EndReason::ConnectionLost,
    EndReason::HostClosed,
    EndReason::AuditFailed,
    EndReason::TooManyRefusals,
    EndReason::HelperStalled,
    EndReason::HostFailed,
];
const SPENT: [SpendReason; 6] = [
    SpendReason::SessionEnded,
    SpendReason::Denied,
    SpendReason::WrongCode,
    SpendReason::TooManyFailures,
    SpendReason::Expired,
    SpendReason::HostClosed,
];
/// A multiple of both numbers.
const PICKS: usize = ENDS.len() * SPENT.len();

/// The event of a number, one for each variant. `pick` chooses among the reasons
/// of the two that have one.
fn event(kind: usize, pick: usize) -> HostEvent {
    let error = ConnectorError::Unavailable(Trouble::NoAnswer, "why".into());
    match kind {
        0 => HostEvent::LeftoversRemain {
            directory: "/run".into(),
            entry: "/run/a".into(),
            reason: "why".into(),
        },
        1 => HostEvent::CleanUpUnavailable {
            directory: "/run".into(),
        },
        2 => HostEvent::RelayConnecting {
            relay: "relay.example:443".into(),
        },
        3 => HostEvent::RelayUnreachable { error },
        4 => HostEvent::RelayRestored,
        INVITE_READY => HostEvent::InviteReady {
            invite: "rs1.invite".to_owned().into(),
            expires_in: Duration::from_secs(600),
        },
        REQUEST => HostEvent::ApprovalRequested {
            label: "anna".into(),
            device: DeviceKeyFingerprint([7; 32]),
            elevated: true,
        },
        SESSION_ACTIVE => HostEvent::SessionActive { audit_log: None },
        8 => HostEvent::CommandStarted {
            seq: 1,
            shell: Shell::Bash,
            text: "ls".into(),
        },
        9 => HostEvent::CommandOutput {
            seq: 1,
            stderr: false,
            bytes: "out".into(),
        },
        10 => HostEvent::CommandFinished {
            seq: 1,
            exit: Exit::Code(0),
            output_skipped: 0,
        },
        11 => HostEvent::TransferStarted {
            seq: 2,
            direction: Direction::ToHost,
            path: "/a".into(),
            size: Some(1),
            force: false,
        },
        12 => HostEvent::TransferFinished {
            seq: 2,
            result: TransferResult::Done,
            size: 1,
            sha256: "00".into(),
        },
        13 => HostEvent::InfoSent { seq: 3 },
        RELAY_FAILED => HostEvent::RelayFailed { error },
        NO_LOG => HostEvent::AuditLogUnavailable {
            reason: "why".into(),
        },
        SESSION_ENDED => HostEvent::SessionEnded {
            reason: ENDS[pick % ENDS.len()],
        },
        _ => HostEvent::InviteSpent {
            reason: SPENT[pick % SPENT.len()],
        },
    }
}

#[derive(Clone, Debug)]
enum Input {
    Event(usize, usize),
    Act(Act),
    Tick,
    /// A frame, of a revision this much before the present one.
    Drawn(u64, Presence),
    Window(Presence),
    WindowIsFull,
    StartFailed,
    HostClosed(bool),
    /// What tells the model everything else has failed, and has told the host to
    /// disconnect.
    DriverFailed,
    LanguageStored(bool),
    FolderShown(bool),
    SetupStored(bool),
    SetupForgotten(bool),
    /// None if a file came that nobody was told of.
    CommandLineSetUp(Option<bool>),
    /// None if something else is there.
    CommandLineRemoved(Option<bool>),
    /// Whether there is a program for the command line, and whether it is set up.
    CommandLineIs(Option<bool>),
    /// What came of the prompt of Windows: the other app, a refusal (None) or a
    /// failure.
    Elevation(Option<bool>),
    /// What the helper's task found, of the sessions of [`session`].
    Listed(Vec<(usize, SessionState)>),
    /// What came of asking the relay under one of the first numbers.
    Checked(u64, Checked),
    /// What came of a start under one of them: one of the sessions, or none.
    Started(u64, Option<usize>),
    Waited(usize, Waited),
    /// None for one that is gone.
    State(usize, Option<SessionState>),
    HelperNameStored(bool),
    Log(usize, LogFound),
    /// Of [`records`], from this one on, and how many.
    Records(usize, usize, usize),
    LogStops(usize),
    EndAnswered(usize, Result<(), EndFailed>),
    /// None without a reason.
    Over(usize, Option<Ended>),
}

/// An action whose `Debug` says what it is, for a failing case to be read.
#[derive(Clone, Debug)]
enum Act {
    GetHelp,
    NewInvite,
    Cancel,
    CopyInvite,
    CopyPath,
    Digit(u8),
    EraseDigit,
    PasteCode(String),
    ClickInWindow,
    Allow,
    Deny,
    Disconnect,
    Scrolled(bool, usize),
    FollowEnd,
    CloseWindow,
    Close,
    ShowLogFolder,
    SetLanguage(Language),
    /// A setup text, or one that is none.
    PasteSetup(bool),
    OpenSettings,
    LeaveSettings,
    ReplaceSetup,
    ForgetSetup,
    SetUpCommandLine,
    ConfirmSetUp,
    RemoveCommandLine,
    ConfirmRemove,
    CopyLine,
    RestartElevated,
    GiveHelp,
    ShowSession(usize),
    EndSession(usize),
    BackToStart,
    RelayAddressIs(&'static str),
    /// With a token that can be one, or with none.
    ContinueRelay(&'static str, bool),
    UseSetupText,
    TryAgain,
    StoreAnyway,
    ChangeRelay,
    CopySetupText,
    PersonIs(&'static str),
    OwnNameIs(&'static str),
    /// With an invite, or with a text that is none.
    Connect(bool),
    HideCode(bool),
    CopyAgentSentence,
    NewSession,
    EndAndClose,
    LetGoOnAndClose,
}

/// What a person enters as the address of their relay.
const ADDRESSES: [&str; 4] = [PROJECT_RELAY, "wss://own.example", "own", "rss1.AAAA"];

/// And for one of the two names.
const TYPED: [&str; 3] = ["Anna", "", "rs1.AAAA"];

/// One of three: few, so that a press finds one that is listed.
const SESSIONS: usize = 3;

fn session(which: usize) -> SessionName {
    SessionName::parse(&format!("anna-{which}")).unwrap()
}

impl Act {
    fn action(&self) -> Action {
        match self.clone() {
            Self::GetHelp => Action::GetHelp,
            Self::NewInvite => Action::NewInvite,
            Self::Cancel => Action::Cancel,
            Self::CopyInvite => Action::CopyInvite,
            Self::CopyPath => Action::CopyPath,
            Self::Digit(digit) => Action::Digit(digit),
            Self::EraseDigit => Action::EraseDigit,
            Self::PasteCode(text) => Action::PasteCode(text),
            Self::ClickInWindow => Action::ClickInWindow,
            Self::Allow => Action::Allow,
            Self::Deny => Action::Deny,
            Self::Disconnect => Action::Disconnect,
            Self::Scrolled(at_end, _) => Action::Scrolled { at_end, top: None },
            Self::FollowEnd => Action::FollowEnd,
            Self::CloseWindow => Action::CloseWindow,
            Self::Close => Action::Close,
            Self::ShowLogFolder => Action::ShowLogFolder,
            Self::SetLanguage(language) => Action::SetLanguage(language),
            Self::PasteSetup(true) => Action::PasteSetup(setup().encode()),
            Self::PasteSetup(false) => Action::PasteSetup("rs1.AAAA".to_owned().into()),
            Self::OpenSettings => Action::OpenSettings,
            Self::LeaveSettings => Action::LeaveSettings,
            Self::ReplaceSetup => Action::ReplaceSetup,
            Self::ForgetSetup => Action::ForgetSetup,
            Self::SetUpCommandLine => Action::SetUpCommandLine,
            Self::ConfirmSetUp => Action::ConfirmSetUp,
            Self::RemoveCommandLine => Action::RemoveCommandLine,
            Self::ConfirmRemove => Action::ConfirmRemove,
            Self::CopyLine => Action::CopyLine,
            Self::RestartElevated => Action::RestartElevated,
            Self::GiveHelp => Action::GiveHelp,
            Self::ShowSession(which) => Action::ShowSession(session(which)),
            Self::EndSession(which) => Action::EndSession(session(which)),
            Self::BackToStart => Action::BackToStart,
            Self::RelayAddressIs(address) => Action::RelayAddressIs(address.to_owned()),
            Self::ContinueRelay(address, token) => Action::ContinueRelay {
                address: address.to_owned(),
                token: if token { "a-token" } else { "" }.to_owned().into(),
            },
            Self::UseSetupText => Action::UseSetupText,
            Self::TryAgain => Action::TryAgain,
            Self::StoreAnyway => Action::StoreAnyway,
            Self::ChangeRelay => Action::ChangeRelay,
            Self::CopySetupText => Action::CopySetupText,
            Self::PersonIs(text) => Action::PersonIs(text.to_owned()),
            Self::OwnNameIs(text) => Action::OwnNameIs(text.to_owned()),
            Self::Connect(true) => Action::Connect {
                invite: invite().encode(),
            },
            Self::Connect(false) => Action::Connect {
                invite: "rs1.AAAA".to_owned().into(),
            },
            Self::HideCode(hide) => Action::HideCode(hide),
            Self::CopyAgentSentence => Action::CopyAgentSentence,
            Self::NewSession => Action::NewSession,
            Self::EndAndClose => Action::EndAndClose,
            Self::LetGoOnAndClose => Action::LetGoOnAndClose,
        }
    }

    /// The control it comes from; none for what comes from the window itself.
    fn control(&self) -> Option<Control> {
        Some(match self {
            Self::GetHelp => Control::GetHelp,
            Self::NewInvite => Control::NewInvite,
            Self::Cancel => Control::Cancel,
            Self::CopyInvite => Control::CopyInvite,
            Self::CopyPath => Control::CopyPath,
            Self::Digit(_) | Self::EraseDigit | Self::PasteCode(_) => Control::CodeBoxes,
            Self::Allow => Control::Allow,
            Self::Deny => Control::Deny,
            Self::Disconnect => Control::Disconnect,
            Self::Close => Control::Close,
            Self::ShowLogFolder => Control::ShowLogFolder,
            Self::SetLanguage(_) => Control::LanguageSwitch,
            Self::PasteSetup(_) | Self::ContinueRelay(..) => Control::Continue,
            Self::OpenSettings => Control::Settings,
            Self::LeaveSettings => Control::Back,
            Self::ReplaceSetup => Control::ReplaceSetup,
            Self::ForgetSetup => Control::ForgetSetup,
            Self::SetUpCommandLine => Control::SetUpCommandLine,
            Self::ConfirmSetUp => Control::ConfirmSetUp,
            Self::RemoveCommandLine => Control::RemoveCommandLine,
            Self::ConfirmRemove => Control::ConfirmRemove,
            Self::CopyLine => Control::CopyLine,
            Self::RestartElevated => Control::RestartElevated,
            Self::GiveHelp => Control::GiveHelp,
            Self::ShowSession(which) => Control::ShowSession(session(*which)),
            Self::EndSession(which) => Control::EndSession(session(*which)),
            Self::BackToStart => Control::BackToStart,
            Self::RelayAddressIs(_) => Control::RelayAddress,
            Self::UseSetupText => Control::UseSetupText,
            Self::TryAgain => Control::TryAgain,
            Self::StoreAnyway => Control::StoreAnyway,
            Self::ChangeRelay => Control::ChangeRelay,
            Self::CopySetupText => Control::CopySetupText,
            Self::PersonIs(_) => Control::PersonField,
            Self::OwnNameIs(_) => Control::OwnNameField,
            Self::Connect(_) => Control::Connect,
            Self::HideCode(true) => Control::HideCode,
            Self::HideCode(false) => Control::ShowCode,
            Self::CopyAgentSentence => Control::CopyAgentSentence,
            Self::NewSession => Control::NewSession,
            Self::EndAndClose => Control::EndAndClose,
            Self::LetGoOnAndClose => Control::LetGoOnAndClose,
            Self::ClickInWindow | Self::CloseWindow | Self::Scrolled(..) | Self::FollowEnd => {
                return None;
            }
        })
    }
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        3 => Just(Act::GetHelp),
        3 => Just(Act::NewInvite),
        2 => Just(Act::RestartElevated),
        1 => Just(Act::Cancel),
        1 => Just(Act::CopyInvite),
        1 => Just(Act::CopyPath),
        12 => (0u8..=11).prop_map(Act::Digit),
        1 => Just(Act::EraseDigit),
        4 => "[0-9]{3}[ -]?[0-9]{3}".prop_map(Act::PasteCode),
        2 => "[0-9 a-]{0,8}".prop_map(Act::PasteCode),
        4 => Just(Act::ClickInWindow),
        6 => Just(Act::Allow),
        2 => Just(Act::Deny),
        1 => Just(Act::Disconnect),
        2 => (any::<bool>(), 0usize..20).prop_map(|(at_end, top)| Act::Scrolled(at_end, top)),
        1 => Just(Act::FollowEnd),
        1 => Just(Act::CloseWindow),
        1 => Just(Act::Close),
        1 => Just(Act::ShowLogFolder),
        1 => prop::sample::select(vec![Language::En, Language::De]).prop_map(Act::SetLanguage),
        3 => any::<bool>().prop_map(Act::PasteSetup),
        3 => Just(Act::OpenSettings),
        1 => Just(Act::LeaveSettings),
        2 => Just(Act::ReplaceSetup),
        2 => Just(Act::ForgetSetup),
        2 => Just(Act::SetUpCommandLine),
        2 => Just(Act::ConfirmSetUp),
        1 => Just(Act::RemoveCommandLine),
        1 => Just(Act::ConfirmRemove),
        1 => Just(Act::CopyLine),
        3 => Just(Act::GiveHelp),
        1 => (0..SESSIONS).prop_map(Act::ShowSession),
        2 => (0..SESSIONS).prop_map(Act::EndSession),
        4 => Just(Act::BackToStart),
        1 => prop::sample::select(&ADDRESSES[..]).prop_map(Act::RelayAddressIs),
        4 => (prop::sample::select(&ADDRESSES[..]), any::<bool>())
            .prop_map(|(address, token)| Act::ContinueRelay(address, token)),
        1 => Just(Act::UseSetupText),
        2 => Just(Act::TryAgain),
        3 => Just(Act::StoreAnyway),
        1 => Just(Act::ChangeRelay),
        1 => Just(Act::CopySetupText),
        1 => prop::sample::select(&TYPED[..]).prop_map(Act::PersonIs),
        1 => prop::sample::select(&TYPED[..]).prop_map(Act::OwnNameIs),
        4 => any::<bool>().prop_map(Act::Connect),
        2 => any::<bool>().prop_map(Act::HideCode),
        1 => Just(Act::CopyAgentSentence),
        1 => Just(Act::NewSession),
        1 => Just(Act::EndAndClose),
        1 => Just(Act::LetGoOnAndClose),
    ]
}

fn checked() -> impl Strategy<Value = Input> {
    let outcome = prop::sample::select(vec![
        Checked::Registered,
        Checked::Unauthorized,
        Checked::NotAsked(Trouble::NoAnswer),
    ]);
    (1u64..4, outcome).prop_map(|(number, outcome)| Input::Checked(number, outcome))
}

fn listed() -> impl Strategy<Value = Input> {
    let state = prop::sample::select(vec![
        SessionState::Pending,
        SessionState::Active,
        SessionState::Silent,
        SessionState::Elevated,
    ]);
    prop::collection::vec((0..SESSIONS, state), 0..4).prop_map(Input::Listed)
}

/// What the helper's task says of the sessions themselves.
fn of_a_session() -> impl Strategy<Value = Input> {
    let outcome = vec![Waited::Approved, Waited::NotApproved, Waited::EndedHere];
    let state = vec![
        None,
        Some(SessionState::Pending),
        Some(SessionState::Active),
        Some(SessionState::Silent),
    ];
    prop_oneof![
        3 => (1u64..4, prop::option::weighted(0.8, 0..SESSIONS))
            .prop_map(|(number, which)| Input::Started(number, which)),
        1 => (0..SESSIONS, prop::sample::select(outcome))
            .prop_map(|(which, outcome)| Input::Waited(which, outcome)),
        1 => (0..SESSIONS, prop::sample::select(state))
            .prop_map(|(which, state)| Input::State(which, state)),
        1 => (0..SESSIONS, prop::sample::select(vec![
            LogFound::One,
            LogFound::One,
            LogFound::None,
            LogFound::Several,
        ]))
            .prop_map(|(which, found)| Input::Log(which, found)),
        2 => (0..SESSIONS, 0..RECORDS, 1..RECORDS)
            .prop_map(|(which, from, n)| Input::Records(which, from, n)),
        1 => (0..SESSIONS).prop_map(Input::LogStops),
        1 => (0..SESSIONS, prop::sample::select(vec![
            Ok(()),
            Err(EndFailed::NoAnswer),
            Err(EndFailed::OtherVersion),
        ]))
            .prop_map(|(which, result)| Input::EndAnswered(which, result)),
        1 => (0..SESSIONS, prop::sample::select(vec![
            None,
            Some(Ended::ByHost),
            Some(Ended::ConnectionLost),
            Some(Ended::Here),
            Some(Ended::LogNotWritten),
            Some(Ended::NotApproved),
            Some(Ended::Unknown),
        ]))
            .prop_map(|(which, known)| Input::Over(which, known)),
    ]
}

/// How many [`records`] there are.
const RECORDS: usize = 8;

/// A log with everything in it, also what none has there.
fn records() -> [Record; RECORDS] {
    [
        Record::SessionOpened {
            side: reach_audit::Side::Helper,
            session_id: String::new(),
            host_key: String::new(),
            device_key: String::new(),
            helper_label: String::new(),
            verification_code: String::new(),
            relay: String::new(),
            elevated: None,
            version: String::new(),
        },
        Made::Command(1, "x", 1).record(),
        Made::CommandEnd(1, 1, 1).record(),
        Made::Transfer(2, "x", 1).record(),
        Made::TransferEnd(2).record(),
        Made::Info.record(),
        Made::Closed.record(),
        Made::Transfer(3, "x", MAX_TRANSFER_PATH_LEN + 1).record(),
    ]
}

fn presence() -> impl Strategy<Value = Presence> {
    prop::sample::select(vec![Presence::Asked, Presence::Away])
}

fn input() -> impl Strategy<Value = Input> {
    prop_oneof![
        6 => (0..EVENTS, 0..PICKS).prop_map(|(kind, pick)| Input::Event(kind, pick)),
        // Where a decision and a session are.
        3 => prop::sample::select(vec![5usize, 6, 7]).prop_map(|kind| Input::Event(kind, 0)),
        14 => act().prop_map(Input::Act),
        2 => Just(Input::Tick),
        2 => (0u64..3, presence()).prop_map(|(behind, presence)| Input::Drawn(behind, presence)),
        1 => presence().prop_map(Input::Window),
        1 => Just(Input::WindowIsFull),
        1 => Just(Input::StartFailed),
        2 => any::<bool>().prop_map(Input::HostClosed),
        1 => any::<bool>().prop_map(Input::LanguageStored),
        1 => any::<bool>().prop_map(Input::FolderShown),
        2 => any::<bool>().prop_map(Input::SetupStored),
        2 => any::<bool>().prop_map(Input::SetupForgotten),
        2 => any::<Option<bool>>().prop_map(Input::CommandLineSetUp),
        2 => any::<Option<bool>>().prop_map(Input::CommandLineRemoved),
        1 => any::<Option<bool>>().prop_map(Input::CommandLineIs),
        2 => any::<Option<bool>>().prop_map(Input::Elevation),
        2 => listed(),
        4 => checked(),
        4 => of_a_session(),
        1 => any::<bool>().prop_map(Input::HelperNameStored),
    ]
}

/// Inputs with the milliseconds before each. Most begin as a person does.
fn inputs() -> impl Strategy<Value = Vec<(Input, u64)>> {
    let step = (
        input(),
        prop_oneof![Just(0u64), 1u64..1500, Just(400_000u64)],
    );
    // Ticks alone for as long as a frame may be missing.
    let undrawn = vec![(Input::Tick, 1000); VIEW_DEADLINE.as_secs() as usize + 1];
    let steps = prop_oneof![
        30 => step.prop_map(|step| vec![step]),
        1 => Just(undrawn),
    ];
    let begin = prop_oneof![
        1 => Just(vec![]),
        1 => Just(vec![(Input::Act(Act::GetHelp), 0)]),
        1 => Just(vec![(Input::Act(Act::OpenSettings), 0)]),
        1 => Just(vec![
            (Input::Act(Act::OpenSettings), 0),
            (Input::Act(Act::ForgetSetup), 0),
            (Input::SetupForgotten(true), 0),
            (Input::Act(Act::GiveHelp), 0),
            (Input::Act(Act::ContinueRelay("wss://own.example", true)), 0),
        ]),
        2 => Just(vec![
            (Input::Act(Act::GetHelp), 0),
            (Input::Event(5, 0), 0),
            (Input::Event(6, 0), 0),
            (Input::Act(Act::ClickInWindow), 0),
        ]),
    ];
    // Only in a third of the cases, since little can come after it.
    let failure = prop_oneof![
        2 => Just(None),
        1 => any::<prop::sample::Index>().prop_map(Some),
    ];
    let rest = prop::collection::vec(steps, 0..60);
    (begin, rest, failure).prop_map(|(mut inputs, rest, failure)| {
        inputs.extend(rest.into_iter().flatten());
        if let Some(at) = failure {
            // Once the driver has failed nobody brings an event, a tick or the end
            // of a start any more; only that the host is closed.
            let mut after = inputs.split_off(at.index(inputs.len() + 1));
            after.retain(|(input, _)| {
                !matches!(input, Input::Event(..) | Input::Tick | Input::StartFailed)
            });
            inputs.push((Input::DriverFailed, 0));
            inputs.extend(after);
        }
        inputs
    })
}

/// The same, where most begin with sessions of the helper's, some of them behind a host,
/// and much is heard of them.
fn inputs_with_helper() -> impl Strategy<Value = Vec<(Input, u64)>> {
    let at_code = || {
        vec![
            (Input::SetupStored(true), 0),
            (Input::Act(Act::GiveHelp), 0),
            (Input::Act(Act::Connect(true)), 0),
            (Input::Started(1, Some(0)), 0),
        ]
    };
    let behind_a_host = |at_work: bool| {
        let mut inputs = at_code();
        if at_work {
            inputs.push((Input::Waited(0, Waited::Approved), 0));
            inputs.push((Input::Log(0, LogFound::One), 0));
        }
        inputs.push((Input::Act(Act::LeaveSettings), 0));
        inputs.push((Input::Act(Act::GetHelp), 0));
        inputs
    };
    let begin = prop_oneof![
        2 => Just(behind_a_host(false)),
        3 => Just(behind_a_host(true)),
        1 => Just(at_code()),
        1 => Just(Vec::new()),
    ];
    let of_helper = prop_oneof![3 => of_a_session(), 1 => listed()];
    let more = prop::collection::vec((of_helper, prop_oneof![Just(0u64), 1u64..60_000]), 0..12);
    (begin, more, inputs()).prop_map(|(mut all, more, rest)| {
        // What a host does and what is heard of the sessions, in turn.
        let mut more = more.into_iter();
        for input in rest {
            all.push(input);
            all.extend(more.next());
        }
        all.extend(more);
        all
    })
}

/// Of the helper's side, and not Start, which is of both.
fn is_the_helpers(screen: &Screen) -> bool {
    match screen {
        Screen::HelperRelay(_)
        | Screen::Prepare(_)
        | Screen::Connecting(_)
        | Screen::Code(_)
        | Screen::Work(_)
        | Screen::SessionEnding(_)
        | Screen::HelperEnded(_)
        | Screen::LeaveRunning(_) => true,
        Screen::Setup(_)
        | Screen::Settings(_)
        | Screen::Start(_)
        | Screen::Starting
        | Screen::Invite(_)
        | Screen::Approval(_)
        | Screen::Live(_)
        | Screen::Closing
        | Screen::Ended(_)
        | Screen::AlreadyOpen => false,
    }
}

fn ended_by(reason: EndReason) -> Input {
    let pick = ENDS.iter().position(|end| *end == reason);
    Input::Event(SESSION_ENDED, pick.unwrap())
}

fn spent_as(reason: SpendReason) -> Input {
    let pick = SPENT.iter().position(|spent| *spent == reason);
    Input::Event(INVITE_SPENT, pick.unwrap())
}

/// What an end screen says: whether a session is spoken of, why it ended or why
/// there was none, and whether there is a summary.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Says {
    session: bool,
    sentence: Text,
    summary: bool,
}

/// No session took place.
fn none(sentence: Text) -> Says {
    Says {
        session: false,
        sentence,
        summary: false,
    }
}

/// A session is spoken of, with its counts or without.
fn one(sentence: Text, summary: bool) -> Says {
    Says {
        session: true,
        sentence,
        summary,
    }
}

/// One kind of end: what comes before it, what is heard and done then, and what
/// the screen says if the driver fails after none, one, two of that and so on.
#[derive(Clone, Debug)]
struct KindOfEnd {
    base: Vec<Input>,
    steps: Vec<Input>,
    cells: Vec<Says>,
}

/// Every kind of end the host core and the app know, each as the driver brings
/// it: what is heard and done, in the order of the host core. The cells are
/// written out, so they check the order of the reasons by themselves.
fn kinds_of_end() -> Vec<KindOfEnd> {
    use Input::{Act as Does, Event, HostClosed, WindowIsFull};
    use Text::{
        EndDisconnectedHere, EndHelperEnded, EndLogFailed, EndNoLog, EndProgramError,
        EndWindowCouldNotShow, EndYouDisconnected, RelayNotReached, SpentConnectionLost,
        SpentExpired, SpentHelperLeft, SpentLogFailed, SpentRefused, SpentTooManyFailures,
        SpentWindowCouldNotShow, SpentWrongCode, SpentYouDisconnected, SpentYouRefused,
    };
    let help = || vec![Does(Act::GetHelp)];
    let invited = || vec![Does(Act::GetHelp), Event(INVITE_READY, 0)];
    let asked = || {
        let mut inputs = invited();
        inputs.extend([Event(REQUEST, 0), Does(Act::ClickInWindow)]);
        inputs
    };
    let allowed = || {
        let mut inputs = asked();
        inputs.extend([Does(Act::PasteCode("123456".to_owned())), Does(Act::Allow)]);
        inputs
    };
    let live = || {
        let mut inputs = allowed();
        // A command, and a file that came.
        inputs.extend([SESSION_ACTIVE, 8, 10, 11, 12].map(|kind| Event(kind, 0)));
        inputs
    };
    let mut kinds = Vec::new();
    let mut kind = |base: Vec<Input>, steps: &[&Input], cells: &[Says]| {
        assert_eq!(cells.len(), steps.len() + 1, "{steps:?}");
        kinds.push(KindOfEnd {
            base,
            steps: steps.iter().map(|step| (*step).clone()).collect(),
            cells: cells.to_vec(),
        });
    };
    let over = &spent_as(SpendReason::SessionEnded);
    let by_host = &ended_by(EndReason::HostDisconnected);
    let helper_left = &ended_by(EndReason::HelperDisconnected);
    let lost = &ended_by(EndReason::ConnectionLost);
    let log_failed = &ended_by(EndReason::AuditFailed);
    let not_taken = &ended_by(EndReason::HostClosed);
    let no_word = &spent_as(SpendReason::HostClosed);
    let refused = &spent_as(SpendReason::Denied);
    let wrong_code = &spent_as(SpendReason::WrongCode);
    let (request, active, no_log) = (
        &Event(REQUEST, 0),
        &Event(SESSION_ACTIVE, 0),
        &Event(NO_LOG, 0),
    );
    let (cancel, deny) = (&Does(Act::Cancel), &Does(Act::Deny));
    let (closed, full) = (&HostClosed(true), &WindowIsFull);
    // Nothing of how it ended: without a session, and with one there was or can
    // have been.
    let (error, unknown) = (none(EndProgramError), one(EndProgramError, false));

    kind(help(), &[], &[error]);
    kind(invited(), &[], &[error]);
    kind(asked(), &[], &[error]);
    kind(allowed(), &[], &[unknown]);
    kind(live(), &[], &[unknown]);
    // The relay, the invite, the helper.
    let relay = none(RelayNotReached);
    kind(
        help(),
        &[&Event(RELAY_FAILED, 0), no_word],
        &[error, relay, relay],
    );
    kind(
        invited(),
        &[&spent_as(SpendReason::Expired)],
        &[error, none(SpentExpired)],
    );
    kind(
        invited(),
        &[&spent_as(SpendReason::TooManyFailures)],
        &[error, none(SpentTooManyFailures)],
    );
    let left = none(SpentHelperLeft);
    kind(asked(), &[helper_left, over], &[error, left, left]);
    kind(allowed(), &[helper_left, over], &[unknown, left, left]);
    let cut = none(SpentConnectionLost);
    kind(allowed(), &[lost, over], &[unknown, cut, cut]);
    // The answer.
    kind(
        allowed(),
        &[by_host, wrong_code],
        &[unknown, none(SpentRefused), none(SpentWrongCode)],
    );
    kind(
        asked(),
        &[by_host, refused],
        &[error, none(SpentRefused), none(SpentRefused)],
    );
    let no = none(SpentYouRefused);
    kind(asked(), &[deny, by_host, refused], &[error, no, no, no]);
    kind(
        asked(),
        &[deny, deny, by_host, refused],
        &[error, no, no, no, no],
    );
    // The person.
    let bare = none(EndYouDisconnected);
    let yours = none(SpentYouDisconnected);
    let gone = one(EndYouDisconnected, false);
    let gone_after = one(EndYouDisconnected, true);
    kind(help(), &[cancel, closed], &[error, bare, bare]);
    kind(
        invited(),
        &[cancel, no_word, closed],
        &[error, yours, yours, yours],
    );
    kind(
        invited(),
        &[cancel, request, active, by_host, over, closed],
        &[
            error, yours, yours, gone, gone_after, gone_after, gone_after,
        ],
    );
    kind(
        allowed(),
        &[deny, by_host, refused],
        &[unknown, gone, yours, yours],
    );
    kind(
        allowed(),
        &[deny, active, by_host, over],
        &[unknown, gone, gone, gone_after, gone_after],
    );
    kind(
        allowed(),
        &[deny, by_host, wrong_code],
        &[unknown, gone, yours, none(SpentWrongCode)],
    );
    kind(
        live(),
        &[&Does(Act::Disconnect), by_host, over],
        &[unknown, gone, gone_after, gone_after],
    );
    // A window that could not show what happens.
    let hung = none(SpentWindowCouldNotShow);
    let hung_during = one(EndWindowCouldNotShow, false);
    let hung_after = one(EndWindowCouldNotShow, true);
    kind(invited(), &[full, no_word], &[error, hung, hung]);
    kind(
        asked(),
        &[full, by_host, refused],
        &[error, hung, hung, hung],
    );
    kind(
        allowed(),
        &[full, by_host, refused],
        &[unknown, hung_during, hung, hung],
    );
    kind(
        allowed(),
        &[full, active, by_host, over],
        &[unknown, hung_during, hung_during, hung_after, hung_after],
    );
    kind(
        live(),
        &[full, by_host, over],
        &[unknown, hung_during, hung_after, hung_after],
    );
    // Something else was the first cause known here, and the watch put up the
    // screen before the last word.
    kind(
        asked(),
        &[deny, full, helper_left, over],
        &[error, no, no, left, left],
    );
    kind(
        allowed(),
        &[by_host, full, wrong_code],
        &[
            unknown,
            none(SpentRefused),
            none(SpentRefused),
            none(SpentWrongCode),
        ],
    );
    kind(invited(), &[no_word], &[error, hung]);
    kind(asked(), &[not_taken, no_word], &[error, hung, hung]);
    kind(
        live(),
        &[not_taken, no_word],
        &[unknown, hung_after, hung_after],
    );
    // Events nobody took, whatever was pressed.
    kind(allowed(), &[deny, no_word], &[unknown, gone, hung]);
    // The watch over the window first, and then the host core names another cause.
    for (end, before, after) in [
        (helper_left, SpentHelperLeft, EndHelperEnded),
        (lost, SpentConnectionLost, Text::EndConnectionLost),
        (log_failed, SpentLogFailed, EndLogFailed),
    ] {
        let (before, after) = (none(before), one(after, true));
        kind(asked(), &[full, end, over], &[error, hung, before, before]);
        kind(
            allowed(),
            &[full, end, over],
            &[unknown, hung_during, before, before],
        );
        kind(
            allowed(),
            &[full, active, end, over],
            &[unknown, hung_during, hung_during, after, after],
        );
    }
    let unlogged = none(EndNoLog);
    kind(
        allowed(),
        &[full, no_log, log_failed, over],
        &[unknown, hung_during, unlogged, unlogged, unlogged],
    );
    // The audit log.
    kind(
        allowed(),
        &[no_log, log_failed, over],
        &[unknown, unlogged, unlogged, unlogged],
    );
    let no_record = none(SpentLogFailed);
    kind(asked(), &[log_failed, over], &[error, no_record, no_record]);
    let unfinished = one(EndLogFailed, true);
    kind(
        live(),
        &[log_failed, over],
        &[unknown, unfinished, unfinished],
    );
    // The host by itself.
    let helper_ended = one(EndHelperEnded, true);
    kind(
        live(),
        &[helper_left, over],
        &[unknown, helper_ended, helper_ended],
    );
    let here = one(EndDisconnectedHere, true);
    kind(live(), &[by_host, over], &[unknown, here, here]);
    kind(invited(), &[closed, closed], &[error, error, error]);
    kind(
        live(),
        &[closed, closed],
        // Of a host that is closed all events came.
        &[unknown, unknown, one(EndProgramError, true)],
    );
    kinds
}

/// One kind of end with a failure of the driver somewhere in it.
#[derive(Clone, Debug)]
struct End {
    inputs: Vec<(Input, u64)>,
    /// What the screen says right after the failure, if the table has it.
    says: Option<Says>,
}

/// One kind of end with a failure of the driver somewhere in it: before, between
/// or after what is heard of it. Then what can still come: that the host is
/// closed or is not, and what a person presses. Half of them have one input more,
/// anywhere, which the host core would not send there; for those the table has no
/// cell.
fn ends() -> impl Strategy<Value = End> {
    let stray = prop::option::of((input(), any::<prop::sample::Index>()));
    let last = prop_oneof![
        4 => any::<bool>().prop_map(Input::HostClosed),
        1 => Just(Input::Act(Act::CloseWindow)),
        1 => act().prop_map(Input::Act),
    ];
    (
        prop::sample::select(kinds_of_end()),
        any::<prop::sample::Index>(),
        stray,
        prop::collection::vec(last, 0..4),
    )
        .prop_map(|(kind, failure, stray, last)| {
            let (begin, whole) = (kind.base.len(), stray.is_none());
            let mut inputs = kind.base;
            inputs.extend(kind.steps);
            if let Some((input, at)) = stray {
                inputs.insert(at.index(inputs.len() + 1), input);
            }
            // As in `inputs`: after it only reports and actions come.
            let failure = failure.index(inputs.len() + 1);
            let says = failure
                .checked_sub(begin)
                .filter(|_| whole)
                .map(|done| kind.cells[done]);
            let mut after = inputs.split_off(failure);
            after.retain(|input| matches!(input, Input::Act(_) | Input::HostClosed(_)));
            inputs.push(Input::DriverFailed);
            inputs.extend(after);
            inputs.extend(last);
            End {
                inputs: inputs.into_iter().map(|input| (input, 0)).collect(),
                says,
            }
        })
}

/// The screen right after the failure is the one of the table, word for word.
fn says_what_the_table_has(inputs: &[(Input, u64)], says: Says) -> Result<(), TestCaseError> {
    let now = Instant::now();
    let mut app = app(now, false);
    for (input, _) in inputs {
        feed(&mut app, input, now);
        if matches!(input, Input::DriverFailed) {
            break;
        }
    }
    let Screen::Ended(ended) = app.screen() else {
        return Err(TestCaseError::fail(format!("{:?}", app.screen())));
    };
    let shown = Says {
        session: ended.heading == Text::EndedHeading,
        sentence: ended.sentence,
        summary: ended.summary.is_some(),
    };
    prop_assert_eq!(shown, says);
    prop_assert!(shown.session || ended.heading == Text::NoSessionHeading);
    Ok(())
}

/// Made up, and nobody's.
fn invite() -> Invite {
    Invite {
        relay: setup().relay,
        access_token: None,
        session_id: SessionId::from_bytes([1; 16]),
        host_key: HostKeyFingerprint([2; 32]),
        secret: OneTimeSecret::from_bytes([3; 32]),
    }
}

fn setup() -> RelaySetup {
    RelaySetup {
        relay: RelayUrl::parse("wss://relay.example").unwrap(),
        access_token: None,
    }
}

/// One that runs elevated shows no folder and has no restart to offer.
fn app(now: Instant, elevated: bool) -> App {
    let relay = Relay {
        host_and_port: Shown::new(),
        address: Shown::new(),
        has_token: false,
        source: Source::Stored,
    };
    App::new(
        Start {
            language: Language::En,
            setup: SetupAtStart::Ready(relay),
            beside: Vec::new(),
            elevated,
            can_elevate: true,
            shows_folder: if elevated {
                ShowsFolder::Elevated
            } else {
                ShowsFolder::Yes
            },
            log_folder: PathBuf::from("/logs"),
            command_line: command_line(),
            search_path: SearchPath::ByHand {
                line: "a line",
                note: Text::CommandLineAddLineMac,
            },
            version: "0.1.0",
            watch_frames: true,
            helper_name: None,
            program: Shipped::At(PathBuf::from("/a")),
            runtime_dir: None,
            default_label: "me@computer".to_owned(),
        },
        now,
    )
}

/// Something is there already, so that it can be removed too.
fn command_line() -> CommandLine {
    CommandLine::offered(Path::new("/a"), Path::new("/b"), true, true)
}

fn feed(app: &mut App, input: &Input, now: Instant) -> Vec<Effect> {
    let said = |fine: bool| if fine { Ok(()) } else { Err("why".to_owned()) };
    match input {
        Input::Event(kind, pick) => app.event(event(*kind, *pick), now),
        Input::Act(Act::Scrolled(at_end, row)) => {
            let row = app
                .view()
                .and_then(|view| view.copy_rows(*row..row + 1).pop());
            let (at_end, top) = (*at_end, row.map(|row| row.id));
            app.action(Action::Scrolled { at_end, top }, now)
        }
        Input::Act(act) => app.action(act.action(), now),
        Input::Tick => app.tick(now),
        Input::Drawn(behind, presence) => {
            app.drawn(app.revision().saturating_sub(*behind), *presence, now);
            Vec::new()
        }
        Input::Window(presence) => app.action(Action::Window(*presence), now),
        Input::WindowIsFull => app.window_is_full(now),
        Input::StartFailed => app.report(Report::StartFailed(HostError::Randomness), now),
        Input::HostClosed(in_time) => app.report(Report::HostClosed { in_time: *in_time }, now),
        Input::DriverFailed => {
            app.driver_has_failed(now);
            Vec::new()
        }
        Input::LanguageStored(fine) => app.report(Report::LanguageStored(said(*fine)), now),
        Input::FolderShown(fine) => app.report(Report::FolderShown(said(*fine)), now),
        Input::SetupStored(fine) => {
            let relay = said(*fine).map(|()| relay_of(&setup(), Source::Stored));
            app.report(Report::SetupStored(relay), now)
        }
        Input::SetupForgotten(fine) => {
            let relay = relay_of(&setup(), Source::Stored);
            let report = Report::SetupForgotten {
                failed: said(*fine).err(),
                setup: if *fine {
                    SetupAtStart::Missing
                } else {
                    SetupAtStart::Ready(relay)
                },
                beside: Vec::new(),
            };
            app.report(report, now)
        }
        Input::CommandLineSetUp(fine) => {
            let done = match fine {
                Some(fine) => said(*fine).map(|()| SetUp::Done),
                None => Ok(SetUp::FileCame),
            };
            app.report(Report::CommandLineSetUp(done), now)
        }
        Input::CommandLineRemoved(fine) => {
            let removed = match fine {
                Some(fine) => said(*fine).map(|()| Removed::Gone),
                None => Ok(Removed::OtherContent),
            };
            app.report(Report::CommandLineRemoved(removed), now)
        }
        Input::CommandLineIs(there) => {
            let found = match there {
                Some(there) => {
                    CommandLine::offered(Path::new("/a"), Path::new("/b"), *there, *there)
                }
                None => CommandLine::NotShipped,
            };
            app.report(Report::CommandLineIs(found), now)
        }
        Input::Elevation(answer) => {
            let elevation = match answer {
                Some(true) => Elevation::Started,
                Some(false) => Elevation::Failed("why".into()),
                None => Elevation::Refused,
            };
            app.report(Report::Elevation(elevation), now)
        }
        Input::Listed(found) => {
            let found = found.iter().map(|(which, state)| Listed {
                name: session(*which),
                state: *state,
            });
            app.helper(HelperReport::Listed(found.collect()), now)
        }
        &Input::Checked(number, outcome) => {
            app.helper(HelperReport::Checked { number, outcome }, now)
        }
        &Input::Started(number, which) => {
            let started = which.map(|which| (session(which), [1, 2, 3, 4, 5, 6]));
            let result = started.ok_or(StartFailed::Silent);
            app.helper(HelperReport::Started { number, result }, now)
        }
        &Input::Waited(which, outcome) => {
            let name = session(which);
            app.helper(HelperReport::Waited { name, outcome }, now)
        }
        &Input::State(which, state) => {
            let (name, code) = (session(which), Some([6, 5, 4, 3, 2, 1]));
            app.helper(HelperReport::State { name, state, code }, now)
        }
        Input::HelperNameStored(fine) => app.report(Report::HelperNameStored(said(*fine)), now),
        &Input::Log(which, found) => {
            let name = session(which);
            app.helper(HelperReport::Log { name, found }, now)
        }
        &Input::Records(which, from, n) => {
            let some = records().into_iter().enumerate().skip(from).take(n);
            let report = HelperReport::Records {
                name: session(which),
                records: some.map(|(at, record)| (at as u64, record)).collect(),
                now_ms: 5,
                caught_up: n % 2 == 0,
            };
            app.helper(report, now)
        }
        &Input::LogStops(which) => {
            let (name, path) = (session(which), Shown::new());
            app.helper(HelperReport::LogStops { name, path }, now)
        }
        &Input::EndAnswered(which, result) => {
            let name = session(which);
            app.helper(HelperReport::EndAnswered { name, result }, now)
        }
        &Input::Over(which, known) => {
            let why = known.map(|known| Why { known, line: None });
            let name = session(which);
            app.helper(HelperReport::Over { name, why }, now)
        }
    }
}

fn enabled(offers: &[Offer], control: Control) -> bool {
    offers.contains(&Offer {
        control,
        enabled: true,
    })
}

/// Whether the sentence is of the end of a session, or of there being none. None
/// if it stands under both headings.
fn speaks_of_a_session(sentence: Text) -> Option<bool> {
    match sentence {
        Text::EndYouDisconnected
        | Text::EndDisconnectedHere
        | Text::EndHelperEnded
        | Text::EndConnectionLost
        | Text::EndHelperStalled
        | Text::EndTooManyRefusals
        | Text::EndLogFailed
        | Text::EndWindowCouldNotShow => Some(true),
        Text::EndProgramError | Text::NotClosedInTime => None,
        _ => Some(false),
    }
}

/// What this side did first to end a host, as far as it can be the cause.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Cause {
    Refused,
    Person,
    Window,
}

/// Whether there is time left to answer, if there is a request. After it the host
/// core has refused by itself, and what is done then is not the cause.
fn in_time(app: &App) -> bool {
    !matches!(app.screen(), Screen::Approval(approval) if approval.left.is_zero())
}

/// What was heard of a host that says how it ended, or why there was no session.
#[derive(Clone, Copy, Default, Debug)]
struct Said {
    /// The last end of a connection.
    end: Option<EndReason>,
    spent: Option<SpendReason>,
    /// That the session has no audit log, and so does not become active.
    no_log: bool,
    /// Whether an invite was on the screen, or a request that came of one.
    invite: bool,
    /// Whether a helper asked. A host that closed after that did so because
    /// nobody took its events.
    asked: bool,
}

/// The reasons an end screen may give for what was heard and done, if it is made
/// of that alone. The first that applies:
///
/// 1. without a session, a spend reason that names the cause;
/// 2. an end reason that names the cause;
/// 3. without a session, a log that could not be made;
/// 4. without a session, a host that closed after a helper had asked;
/// 5. what was done here to end the host;
/// 6. what is left of the host core's words;
/// 7. an error of the program.
///
/// This is the order of `Heard::ended` once more. It finds a change of that order
/// and inputs for which the screen is not made of what was heard, but it does not
/// say that the order is right. The cells of `kinds_of_end` do: they are written
/// out and compared without this function.
///
/// Two only where the time decides, which this test does not keep.
fn reasons(said: Said, cause: Option<Cause>, session: bool) -> Vec<Text> {
    use EndReason as End;
    let named = match (said.end, session) {
        (Some(End::HelperDisconnected), true) => Some(Text::EndHelperEnded),
        (Some(End::HelperDisconnected), false) => Some(Text::SpentHelperLeft),
        (Some(End::ConnectionLost), true) => Some(Text::EndConnectionLost),
        (Some(End::ConnectionLost), false) => Some(Text::SpentConnectionLost),
        (Some(End::HostClosed), true) => Some(Text::EndWindowCouldNotShow),
        (Some(End::HostClosed), false) => Some(Text::SpentWindowCouldNotShow),
        (Some(End::AuditFailed), true) => Some(Text::EndLogFailed),
        (Some(End::AuditFailed), false) if said.no_log => Some(Text::EndNoLog),
        (Some(End::AuditFailed), false) => Some(Text::SpentLogFailed),
        (Some(End::TooManyRefusals), true) => Some(Text::EndTooManyRefusals),
        (Some(End::HelperStalled), true) => Some(Text::EndHelperStalled),
        (Some(End::HostFailed), _) | (Some(End::TooManyRefusals | End::HelperStalled), false) => {
            Some(Text::EndProgramError)
        }
        (Some(End::HostDisconnected) | None, _) => None,
    };
    if session {
        return vec![named.unwrap_or(match (cause, said.end) {
            (Some(Cause::Person), _) => Text::EndYouDisconnected,
            (Some(Cause::Window), _) => Text::EndWindowCouldNotShow,
            (_, Some(_)) => Text::EndDisconnectedHere,
            (_, None) => Text::EndProgramError,
        })];
    }
    // An invite nobody saw is not spoken of.
    let yours = if said.invite {
        Text::SpentYouDisconnected
    } else {
        Text::EndYouDisconnected
    };
    let done = match cause {
        Some(Cause::Person) => Some(yours),
        Some(Cause::Window) => Some(Text::SpentWindowCouldNotShow),
        Some(Cause::Refused) | None => None,
    };
    let refused = cause == Some(Cause::Refused);
    match said.spent {
        Some(SpendReason::WrongCode) => return vec![Text::SpentWrongCode],
        Some(SpendReason::TooManyFailures) => return vec![Text::SpentTooManyFailures],
        Some(SpendReason::Expired) => return vec![Text::SpentExpired],
        Some(SpendReason::Denied) if refused => return vec![Text::SpentYouRefused],
        Some(SpendReason::Denied) => {
            return done.map_or(vec![Text::SpentNotAnswered, Text::SpentRefused], |done| {
                vec![done]
            });
        }
        Some(SpendReason::SessionEnded | SpendReason::HostClosed) | None => {}
    }
    if let Some(named) = named {
        return vec![named];
    }
    if said.no_log && said.end.is_none() {
        return vec![Text::EndNoLog];
    }
    if said.end.is_none() && said.spent == Some(SpendReason::HostClosed) && said.asked {
        return vec![Text::SpentWindowCouldNotShow];
    }
    if let Some(done) = done {
        return vec![done];
    }
    vec![match (said.end, said.spent) {
        (_, None) if refused => Text::SpentYouRefused,
        (Some(_), None) => Text::SpentRefused,
        // A host nobody told to end closes if nobody takes its events.
        (None, Some(SpendReason::HostClosed)) => Text::SpentWindowCouldNotShow,
        _ => Text::EndProgramError,
    }]
}

/// Everything a window draws, with what `Debug` leaves out.
fn look(app: &App) -> String {
    let left_out = match app.screen() {
        Screen::Approval(approval) => format!("{:?}", *approval.digits),
        Screen::Code(code) => format!("{:?}", code.digits),
        Screen::Invite(screen) => match &screen.state {
            InviteState::Ready { invite, .. } => invite.to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    };
    let view = app.view().map(|view| {
        (
            view.copy_rows(0..view.rows()),
            view.follows_end(),
            view.top(),
        )
    });
    format!(
        "{:?} {view:?} {:?} {:?} {left_out}",
        app.screen(),
        app.offers(),
        app.language()
    )
}

/// "Nobody has access" is on the screen only once the host is over, a session
/// is spoken of only if there was one, and the person and the window are named
/// as the cause only if they can be.
///
/// After a failure of the driver it says only what was heard: a cause that was
/// known stays, and there is a summary only if the end was heard. One thing
/// nobody can know then, whether a session came of a code that was sent; the
/// screen does not say that there was none.
fn claims_only_what_is_known(inputs: &[(Input, u64)], elevated: bool) -> Result<(), TestCaseError> {
    let mut now = Instant::now();
    let mut app = app(now, elevated);
    // Judged by what went in, as above.
    let (mut told, mut over, mut closed, mut late) = (false, false, true, false);
    let mut session = false;
    // A session began although the host was said to be closed.
    let mut taken_back = false;
    // Who ended the host: the person, or a window that did not show it, by the
    // watch here or by what the host core says.
    let (mut person, mut window) = (false, false);
    let mut cause = None;
    // After a failure of the driver: whether something can be missing of what
    // the host said.
    let (mut failed, mut lost) = (false, false);
    // Whether the code was sent, of which a session can come.
    let mut sent = false;
    // The end of the connection, before which everything else was said.
    let mut end_said = false;
    // A start that was cancelled and then failed: there is no host either.
    let mut never_was = false;
    // What the host said of its end, and the reasons a screen may give that the
    // failure of the driver made of it.
    let mut said = Said::default();
    let mut known = None;
    // Whether the watch over the window put up the end screen, before the host
    // core said why.
    let mut early = false;
    // Whether the helper's side can know of a session, and whether any host was there.
    let (mut helps, mut had_host) = (false, false);
    // Whether anything is held of the last host, which is so until the next one begins,
    // and whether it has said anything. A start that failed without a word leaves nothing.
    let (mut held, mut has_spoken) = (false, false);
    // Whether the failure came with nothing held of any host, beside such a session, and
    // with no end screen up. Only then the screen may speak of no host, from then on.
    let mut of_no_host = false;
    for (input, wait) in inputs {
        now += Duration::from_millis(*wait);
        helps |= match input {
            Input::Listed(found) => !found.is_empty(),
            Input::Act(Act::Connect(_)) => true,
            _ => false,
        };
        match (input, app.screen()) {
            (Input::Event(SESSION_ENDED, pick), _) => {
                let reason = ENDS[pick % ENDS.len()];
                said.end = Some(reason);
                window |= reason == EndReason::HostClosed;
            }
            (Input::Event(INVITE_SPENT, pick), _) => said.spent = Some(SPENT[pick % SPENT.len()]),
            (Input::Event(NO_LOG, _), _) => said.no_log = true,
            (Input::Event(INVITE_READY, _), Screen::Starting | Screen::Invite(_))
            | (
                Input::Event(REQUEST, _),
                Screen::Starting | Screen::Invite(_) | Screen::Approval(_),
            ) => said.invite = true,
            _ => {}
        }
        said.asked |= matches!(input, Input::Event(REQUEST, _));
        if matches!(input, Input::Event(INVITE_SPENT | REQUEST, _)) {
            // A host the person told to end before a helper asked says the same,
            // and that is no word of the window.
            window |= said.spent == Some(SpendReason::HostClosed)
                && (cause != Some(Cause::Person) || said.asked);
        }
        end_said |= matches!(input, Input::Event(SESSION_ENDED, _));
        never_was |= matches!(
            (input, app.screen()),
            (Input::StartFailed, Screen::Start(_) | Screen::Closing)
        );
        match (input, app.screen()) {
            (Input::Event(INVITE_SPENT, _), _)
            | (Input::Event(RELAY_FAILED, _), Screen::Starting | Screen::Invite(_)) => over = true,
            (Input::StartFailed, Screen::Starting) => (over, closed) = (true, true),
            (Input::DriverFailed, _) => {
                // It has told the host to disconnect, if there is one.
                let gone = closed || never_was;
                lost = !(gone || over || end_said);
                (failed, told, over, closed) = (true, true, over || gone, gone);
                late &= !never_was;
            }
            (Input::HostClosed(true), _) if told || over => (over, closed) = (true, true),
            (Input::HostClosed(false), _) if (told || over) && !closed => late = true,
            (Input::Event(SESSION_ACTIVE, _), screen) if !session => {
                session = true;
                taken_back = matches!(screen, Screen::Ended(_));
            }
            _ => {}
        }
        let before = app.screen().clone();
        if matches!(input, Input::DriverFailed) && !of_no_host {
            let has_its_own = matches!(before, Screen::Ended(_) | Screen::Closing);
            of_no_host = !held && closed && helps && !has_its_own;
        }
        match (input, &before) {
            (Input::Event(..), _) => (held, has_spoken) = (true, true),
            (Input::StartFailed, Screen::Starting) => held = has_spoken,
            _ => {}
        }
        for effect in feed(&mut app, input, now) {
            if matches!(effect, Effect::StartHost) {
                (had_host, held, has_spoken) = (true, true, false);
            }
            match effect {
                Effect::Decide(Decision::Code(_)) => sent = true,
                // Another request, which has its own answer.
                Effect::RaiseWindow => cause = None,
                // What is done once the connection is over did not end it.
                Effect::Decide(Decision::Deny) if in_time(&app) && !end_said => {
                    cause = cause.or(Some(Cause::Refused));
                }
                Effect::StartHost => {
                    (sent, end_said, never_was) = (false, false, false);
                    (said, cause) = (Said::default(), None);
                    (told, over, closed, late) = (false, false, false, false);
                    (session, taken_back) = (false, false);
                    (person, window) = (false, false);
                    early = false;
                }
                Effect::Disconnect => {
                    match input {
                        Input::Act(_) => person = true,
                        Input::Tick | Input::WindowIsFull => {
                            prop_assert!(!told, "told twice by the watch");
                            window = true;
                            early = !matches!(before, Screen::Live(_) | Screen::Ended(_));
                        }
                        _ => {}
                    }
                    // Closing the window ends the host too, and is no reason any
                    // screen gives.
                    let done = match input {
                        Input::Act(Act::Cancel | Act::Deny | Act::Disconnect) => {
                            Some(Cause::Person)
                        }
                        Input::Tick | Input::WindowIsFull => Some(Cause::Window),
                        _ => None,
                    };
                    cause = match &before {
                        // The end has its reason already.
                        _ if end_said => cause,
                        Screen::Ended(_) => cause,
                        // Of a request only the first counts, and only in time.
                        Screen::Approval(_) if cause.is_some() || !in_time(&app) => cause,
                        _ => done.or(cause),
                    };
                    told = true;
                }
                _ => {}
            }
        }
        // Back on Start the host is closed, if late. All else that was heard of it stays
        // true until the next one begins.
        if matches!(before, Screen::Ended(_)) && matches!(app.screen(), Screen::Start(_)) {
            prop_assert!(closed && !failed, "Start before the host was closed");
            late = false;
        }
        if failed {
            prop_assert!(matches!(app.screen(), Screen::Ended(_) | Screen::Closing));
            prop_assert!(!enabled(&app.offers(), Control::NewInvite));
        }
        // Without a failure exactly if there was one. After one that lost
        // something also if one can have come of the code: with a log that could
        // not be made none did.
        let spoken_of = session || (lost && sent && !said.no_log);
        let mut kept = false;
        if matches!(input, Input::DriverFailed) {
            // An end screen that was made of the end stays as it is, also one the
            // watch over the window put up: it is made again with every cause that
            // is heard. Any other is made of what was heard, and of that alone.
            kept = !lost && matches!(before, Screen::Ended(_) | Screen::Closing);
            known = (!kept).then(|| reasons(said, cause, spoken_of));
        }
        // The screen the watch put up says what was heard since, with the last word
        // of the host core or without it, for as long as it was not waited for in
        // vain.
        if early
            && !late
            && !failed
            && !closed
            && let Screen::Ended(ended) = app.screen()
        {
            let may = reasons(said, cause, spoken_of);
            prop_assert!(
                may.contains(&ended.sentence),
                "{:?} for {:?}, {:?}: {:?}",
                ended.sentence,
                said,
                cause,
                may
            );
        }
        if let Screen::Ended(ended) = app.screen() {
            // On every end screen after a failure, and on none without. Never as
            // the cause.
            let line = failed.then_some(Text::NoOtherInvite);
            prop_assert_eq!(ended.no_other_invite, line);
            prop_assert_ne!(ended.sentence, Text::NoOtherInvite);
            prop_assert_ne!(ended.reason, Some(Text::NoOtherInvite));
            // Nothing is held of a host, and there is a session of the helper that must not
            // be denied.
            if ended.heading == Text::Title {
                prop_assert!(failed && of_no_host, "in the place of the end of a host");
                prop_assert!(!kept && !held && over && closed && !late);
                prop_assert!(matches!(
                    ended.sentence,
                    Text::EndProgramError | Text::SessionNotEnded
                ));
                prop_assert!(ended.summary.is_none() && ended.detail.is_empty());
                // That nobody had any is true only if no host was ever started.
                let access = if had_host {
                    Text::NobodyHasAccess
                } else {
                    Text::NobodyHadAccess
                };
                prop_assert_eq!(ended.access, Some(access));
                continue;
            }
            if matches!(input, Input::DriverFailed)
                && let Screen::Ended(before) = &before
            {
                if kept {
                    // But for the line that comes with the failure.
                    let mut before = before.clone();
                    before.no_other_invite = Some(Text::NoOtherInvite);
                    prop_assert_eq!(format!("{before:?}"), format!("{ended:?}"));
                }
                // What the person asked for stays on any of them.
                let (had, has) = (&before.folder, &ended.folder);
                prop_assert_eq!(format!("{had:?}"), format!("{has:?}"));
            }
            prop_assert_eq!(ended.summary.is_some(), session && !lost);
            // After a failure "You disconnected." stands also where there was no
            // session, if no invite was on the screen that could be spoken of.
            let bare = failed && !said.invite && ended.sentence == Text::EndYouDisconnected;
            if let Some(speaks) = speaks_of_a_session(ended.sentence)
                && !bare
            {
                prop_assert_eq!(speaks, spoken_of, "{:?}", ended.sentence);
            }
            match ended.sentence {
                Text::EndYouDisconnected | Text::SpentYouDisconnected => {
                    prop_assert!(person);
                }
                Text::EndWindowCouldNotShow | Text::SpentWindowCouldNotShow => {
                    prop_assert!(window);
                }
                _ => {}
            }
            let (heading, nobody) = if spoken_of {
                (Text::EndedHeading, Text::NobodyHasAccess)
            } else {
                (Text::NoSessionHeading, Text::NobodyHadAccess)
            };
            if late {
                prop_assert_eq!(ended.heading, Text::NotClosedHeading);
                prop_assert_eq!(ended.sentence, Text::NotClosedInTime);
                prop_assert_eq!(ended.access, None);
            } else {
                prop_assert_eq!(ended.heading, heading);
                if let Some(access) = ended.access {
                    prop_assert_eq!(access, nobody);
                    prop_assert!(over, "a host that may still be there");
                }
                prop_assert!(ended.access.is_some() || !closed || taken_back);
                if let Some(known) = &known {
                    prop_assert_eq!(ended.access, closed.then_some(nobody));
                    prop_assert!(
                        known.contains(&ended.sentence),
                        "{:?} for {:?}, {:?}: {:?}",
                        ended.sentence,
                        said,
                        cause,
                        known
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn the_numbers_name_every_event_once() {
    let kinds: Vec<_> = (0..EVENTS)
        .map(|kind| std::mem::discriminant(&event(kind, 0)))
        .collect();
    for (at, kind) in kinds.iter().enumerate() {
        assert!(!kinds[..at].contains(kind), "{:?}", event(at, 0));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1536))]

    #[test]
    fn invariant_5_a_host_starts_only_from_a_drawn_screen(inputs in inputs(), elevated in any::<bool>()) {
        let mut now = Instant::now();
        let mut app = app(now, elevated);
        let mut failed = false;
        // The prompt of Windows is there, or the other app is: two that run at once
        // could each have a host.
        let mut elevating = false;
        for (input, wait) in &inputs {
            now += Duration::from_millis(*wait);
            failed |= matches!(input, Input::DriverFailed);
            elevating &= !matches!(input, Input::Elevation(None | Some(false)));
            let offers = app.offers();
            let effects = feed(&mut app, input, now);
            let starts = effects
                .iter()
                .filter(|effect| matches!(effect, Effect::StartHost))
                .count();
            prop_assert!(starts == 0 || !elevating, "a host beside the prompt");
            if effects.iter().any(|effect| matches!(effect, Effect::RestartElevated)) {
                prop_assert!(!elevated && !elevating, "a second prompt");
                elevating = true;
            }
            prop_assert!(starts == 0 || !failed, "a host nobody watches");
            if starts > 0 {
                prop_assert_eq!(starts, 1);
                let control = match input {
                    Input::Act(Act::GetHelp) => Control::GetHelp,
                    Input::Act(Act::NewInvite) => Control::NewInvite,
                    other => return Err(TestCaseError::fail(format!("{other:?}"))),
                };
                prop_assert!(enabled(&offers, control));
                prop_assert!(matches!(app.screen(), Screen::Starting));
            }
        }
    }

    #[test]
    fn invariant_5_disconnect_is_offered_wherever_a_helper_is_connected(inputs in inputs(), elevated in any::<bool>()) {
        let mut now = Instant::now();
        let mut app = app(now, elevated);
        // A host that was started and not told to disconnect, and that nothing
        // said is over. Judged by what went in, never by the screen that came of
        // it: a screen that is wrong must not excuse itself.
        let mut runs = false;
        for (input, wait) in &inputs {
            now += Duration::from_millis(*wait);
            let ends = matches!(
(input, app.screen()),
                (Input::Event(INVITE_SPENT, _) | Input::HostClosed(true) | Input::DriverFailed, _)
                | (Input::StartFailed, Screen::Starting)
                | (Input::Event(RELAY_FAILED, _), Screen::Starting | Screen::Invite(_))
);
            let effects = feed(&mut app, input, now);
            runs &= !ends;
            for effect in &effects {
                match effect {
                    Effect::StartHost => runs = true,
                    Effect::Disconnect => runs = false,
                    _ => {}
                }
            }
            let offers = app.offers();
            match app.screen() {
                Screen::Starting | Screen::Invite(_) => {
                    prop_assert!(enabled(&offers, Control::Cancel));
                }
                Screen::Approval(_) => prop_assert!(enabled(&offers, Control::Deny)),
                Screen::Live(live) => {
                    prop_assert_eq!(enabled(&offers, Control::Disconnect), !live.disconnecting);
                    // Only a disconnect takes the control away.
                    prop_assert!(!(runs && live.disconnecting));
                }
                other => prop_assert!(!runs, "a host behind {:?}", other),
            }
        }
    }

    /// Judged by what went in and what was ordered, not by what the model thinks of its
    /// host. Besides, nothing but that press leads from the end to Start, and the
    /// helper's side looks for sessions only while there is no host.
    #[test]
    fn invariant_5_back_to_start_only_when_the_host_is_closed(inputs in inputs(), elevated in any::<bool>()) {
        let mut now = Instant::now();
        let mut app = app(now, elevated);
        // Whether a host was started that nothing has said is closed.
        let mut open = false;
        let mut polls = true;
        for (input, wait) in &inputs {
            now += Duration::from_millis(*wait);
            let at_end = matches!(app.screen(), Screen::Ended(_));
            open &= !matches!(
                (input, app.screen()),
                (Input::HostClosed(true), _)
                    | (Input::StartFailed, Screen::Starting | Screen::Start(_) | Screen::Closing)
            );
            for effect in feed(&mut app, input, now) {
                match effect {
                    Effect::StartHost => open = true,
                    Effect::Helper(HelperOrder::Polls(on)) => polls = on,
                    _ => {}
                }
            }
            if at_end && matches!(app.screen(), Screen::Start(_)) {
                prop_assert!(matches!(input, Input::Act(Act::BackToStart)), "{:?}", input);
                prop_assert!(!open, "a host behind Start");
            }
            prop_assert!(!(open && polls), "it looks for sessions beside a host");
            if !open && matches!(app.screen(), Screen::Start(_)) {
                prop_assert!(polls, "nobody looks for sessions");
            }
        }
    }

    /// One role at a time: nothing of the helper's stands in front of a host. Whether
    /// there is one is judged by what went in and came out.
    #[test]
    fn invariant_5_no_helper_screen_while_there_is_a_host(
        inputs in inputs_with_helper(),
        elevated in any::<bool>(),
    ) {
        let mut now = Instant::now();
        let mut app = app(now, elevated);
        let mut host = false;
        for (input, wait) in &inputs {
            now += Duration::from_millis(*wait);
            host &= !matches!(
                (input, app.screen()),
                (Input::HostClosed(true), _)
                    | (Input::StartFailed, Screen::Starting | Screen::Start(_) | Screen::Closing)
            );
            for effect in feed(&mut app, input, now) {
                // A host that is told to end is there until it is closed.
                host |= matches!(effect, Effect::StartHost | Effect::Disconnect);
            }
            prop_assert!(!(host && is_the_helpers(app.screen())), "{:?}", app.screen());
        }
    }

    #[test]
    fn an_end_screen_claims_only_what_is_known(inputs in inputs(), elevated in any::<bool>()) {
        claims_only_what_is_known(&inputs, elevated)?;
    }

    /// Nor does a host start while it is not known which relay is the next one's.
    #[test]
    fn the_relay_changes_only_while_there_is_no_host(inputs in inputs(), elevated in any::<bool>()) {
        let mut now = Instant::now();
        let mut app = app(now, elevated);
        // Judged by what went in: whether a host can be there, and what the disk was
        // asked for and has not answered.
        let mut host = false;
        let mut asked: Option<&str> = None;
        let mut can_start = true;
        // The relay that is being asked for a helper.
        let mut checks: Option<u64> = None;
        // Whether the disk stores what a helper entered: nobody leaves that screen then.
        let mut for_helper = false;
        for (input, wait) in &inputs {
            now += Duration::from_millis(*wait);
            match input {
                // What the relay let in is stored without another order, if the disk has
                // nothing to answer.
                Input::Checked(number, outcome) if checks == Some(*number) => {
                    checks = None;
                    if *outcome == Checked::Registered && asked.is_none() {
                        prop_assert!(!host);
                        (asked, for_helper) = (Some("store"), true);
                    }
                }
                Input::DriverFailed => (checks, for_helper) = (None, false),
                Input::HostClosed(true) => host = false,
                Input::StartFailed if !matches!(
                    app.screen(),
                    Screen::Ended(_) | Screen::Invite(_) | Screen::Approval(_) | Screen::Live(_)
                ) => host = false,
                Input::SetupStored(fine) if asked == Some("store") => {
                    (asked, can_start) = (None, can_start || *fine);
                    for_helper = false;
                }
                Input::SetupForgotten(fine) if asked == Some("forget") => {
                    (asked, can_start) = (None, can_start && !*fine);
                }
                Input::CommandLineSetUp(_) if asked == Some("set up") => asked = None,
                Input::CommandLineRemoved(_) if asked == Some("remove") => asked = None,
                _ => {}
            }
            for effect in feed(&mut app, input, now) {
                match effect {
                    Effect::StartHost => {
                        prop_assert!(!host && asked.is_none() && can_start);
                        host = true;
                    }
                    Effect::StoreSetup(text) => {
                        prop_assert!(!host && asked.is_none());
                        prop_assert!(*text == *setup().encode(), "another text");
                        asked = Some("store");
                    }
                    Effect::ForgetSetup => {
                        prop_assert!(!host && asked.is_none() && can_start);
                        asked = Some("forget");
                    }
                    Effect::SetUpCommandLine { .. } => {
                        prop_assert!(!host && asked.is_none());
                        asked = Some("set up");
                    }
                    Effect::RemoveCommandLine { .. } => {
                        prop_assert!(!host && asked.is_none());
                        asked = Some("remove");
                    }
                    Effect::Helper(
                        HelperOrder::StoreNow { .. } | HelperOrder::StoreUnchecked { .. },
                    ) => {
                        prop_assert!(!host && asked.is_none());
                        (asked, for_helper) = (Some("store"), true);
                    }
                    Effect::Helper(
                        HelperOrder::Check { number, .. } | HelperOrder::Again { number },
                    ) => checks = Some(number),
                    Effect::Helper(HelperOrder::Drop { .. }) => checks = None,
                    _ => {}
                }
            }
            prop_assert!(!for_helper || matches!(app.screen(), Screen::HelperRelay(_)));
        }
    }

    #[test]
    fn an_action_that_is_not_offered_has_no_effect(inputs in inputs(), elevated in any::<bool>()) {
        let mut now = Instant::now();
        let mut app = app(now, elevated);
        for (input, wait) in &inputs {
            now += Duration::from_millis(*wait);
            // Time alone changes what is offered.
            app.tick(now);
            let (offers, before) = (app.offers(), look(&app));
            let effects = feed(&mut app, input, now);
            if let Input::Act(act) = input
                && let Some(control) = act.control()
                && !enabled(&offers, control)
            {
                prop_assert!(effects.is_empty(), "{:?}: {:?}", act, effects);
                prop_assert_eq!(look(&app), before);
            }
        }
    }

    #[test]
    fn a_code_is_sent_only_by_allow_and_is_what_was_typed(inputs in inputs(), elevated in any::<bool>()) {
        let mut now = Instant::now();
        let mut app = app(now, elevated);
        // Kept by this test: the digits typed since the request that is open.
        let mut typed = String::new();
        let mut decisions = 0;
        for (input, wait) in &inputs {
            now += Duration::from_millis(*wait);
            app.tick(now);
            let boxes = enabled(&app.offers(), Control::CodeBoxes);
            let asked = matches!(app.screen(), Screen::Approval(_));
            for effect in feed(&mut app, input, now) {
                match effect {
                    Effect::Decide(decision) => {
                        prop_assert!(asked);
                        decisions += 1;
                        prop_assert_eq!(decisions, 1, "more than one for a request");
                        match (decision, input) {
                            (Decision::Code(code), Input::Act(Act::Allow)) => {
                                prop_assert_eq!(code.to_string(), typed.clone());
                            }
                            (Decision::Deny, Input::Act(Act::Deny)) => {}
                            other => return Err(TestCaseError::fail(format!("{other:?}"))),
                        }
                    }
                    // For a helper whose session was approved, which is no request here.
                    Effect::RaiseWindow if matches!(app.screen(), Screen::Work(_)) => {
                        let said = matches!(input, Input::Waited(..) | Input::State(..));
                        prop_assert!(said, "{:?}", input);
                    }
                    Effect::RaiseWindow => {
                        prop_assert!(matches!(input, Input::Event(6, _)));
                        typed.clear();
                        decisions = 0;
                    }
                    _ => {}
                }
            }
            match input {
                Input::Act(Act::Digit(digit)) if boxes && *digit < 10 && typed.len() < 6 => {
                    typed.push_str(&digit.to_string());
                }
                Input::Act(Act::EraseDigit) if boxes => drop(typed.pop()),
                Input::Act(Act::PasteCode(text)) if boxes && !text.contains('a') => {
                    let digits = text.replace([' ', '-'], "");
                    if digits.len() == 6 {
                        typed = digits;
                    }
                }
                _ => {}
            }
        }
    }

    /// Otherwise the window would go on showing what is no longer so.
    #[test]
    fn whatever_changes_the_screen_raises_the_revision(inputs in inputs(), elevated in any::<bool>()) {
        let mut now = Instant::now();
        let mut app = app(now, elevated);
        for (input, wait) in &inputs {
            now += Duration::from_millis(*wait);
            let (before, revision) = (look(&app), app.revision());
            feed(&mut app, input, now);
            if look(&app) != before || matches!(input, Input::Event(..)) {
                prop_assert!(app.revision() > revision, "{:?}", input);
            }
        }
    }

    #[test]
    fn a_second_start_never_does_anything_but_close(inputs in inputs()) {
        let mut app = App::already_open(Language::En);
        let offers = app.offers();
        for (input, _) in &inputs {
            for effect in feed(&mut app, input, Instant::now()) {
                prop_assert!(matches!(effect, Effect::Exit), "{:?}", effect);
            }
            prop_assert!(matches!(app.screen(), Screen::AlreadyOpen));
            prop_assert_eq!(app.offers(), offers.clone());
        }
    }
}

proptest! {
    // Many, since each is short and a cell of the table is one in some hundreds.
    #![proptest_config(ProptestConfig::with_cases(4096))]

    /// The same, where the driver fails in the middle of each kind of end.
    #[test]
    fn an_end_screen_claims_only_what_is_known_wherever_the_driver_fails(end in ends()) {
        if let Some(says) = end.says {
            says_what_the_table_has(&end.inputs, says)?;
        }
        claims_only_what_is_known(&end.inputs, false)?;
    }
}

/// What happens to one of the places a session has for commands.
#[derive(Clone, Debug)]
enum Step {
    Command(usize, String),
    /// Chunks of one byte, on standard output and standard error in turn.
    Bytes(usize, u8, usize),
    /// One chunk.
    Chunk(usize, usize),
    End(usize),
    Info,
}

/// Mostly up to 4 KiB, sometimes as long as a command can be. No marks: a row
/// that begins with one shows a sign for it, and the tests of the view look at
/// those in the text itself.
fn command_text() -> impl Strategy<Value = String> {
    let unit = prop::sample::select(vec![
        "\r", "\t", "\n", "\n\t", "\r\n", "x", "\u{1b}", "\u{20ac}",
    ]);
    let few = (unit.clone(), 0usize..1400).prop_map(|(unit, n)| unit.repeat(n));
    prop_oneof![
        30 => prop::collection::vec(few, 0..3).prop_map(|runs| runs.concat()),
        1 => unit.prop_map(|unit| unit.repeat(MAX_COMMAND_LEN / unit.len())),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    let place = 0..MAX_CONCURRENT_COMMANDS;
    let byte = prop::sample::select(b"\t\n\rx\xe2".to_vec());
    prop_oneof![
        6 => (place.clone(), command_text()).prop_map(|(at, text)| Step::Command(at, text)),
        4 => (place.clone(), byte, 0usize..1000).prop_map(|(at, byte, n)| Step::Bytes(at, byte, n)),
        1 => (place.clone(), 0usize..300 * 1024).prop_map(|(at, n)| Step::Chunk(at, n)),
        3 => place.prop_map(Step::End),
        1 => Just(Step::Info),
    ]
}

/// The lines of a command's text as they are to be shown, each with how it
/// begins.
fn lines_of(text: &str) -> Vec<(Margin, String)> {
    let mut pieces = Vec::new();
    let mut step = LineStep::new(Kind::CommandText);
    step.push(text, &mut pieces);
    step.finish(&mut pieces);
    let mut lines: Vec<(Margin, String)> = Vec::new();
    for piece in pieces {
        match piece {
            Piece::Begin(Begin::Line) => lines.push((Margin::Text, String::new())),
            Piece::Begin(Begin::Return) => lines.push((Margin::Return, String::new())),
            Piece::Run(run) => lines.last_mut().unwrap().1.push_str(run.as_str()),
        }
    }
    lines
}

/// The texts of all commands in the view, by the number in their heads, read as
/// a window does: a few hundred rows at a time.
fn texts(view: &View) -> Vec<(u64, Vec<(Margin, String)>)> {
    let mut texts: Vec<(u64, Vec<(Margin, String)>)> = Vec::new();
    for from in (0..view.rows()).step_by(512) {
        for Row {
            margin, of, text, ..
        } in view.copy_rows(from..from + 512)
        {
            match (text, of) {
                (RowText::Program((Text::CommandHead, values)), _) => {
                    let Some((_, reach_app::Value::Number(seq))) = values.first() else {
                        panic!("a head without its number: {values:?}");
                    };
                    texts.push((*seq, Vec::new()));
                }
                (RowText::Foreign(line), Margin::Text) => {
                    let lines = &mut texts.last_mut().unwrap().1;
                    if margin == Margin::Rest {
                        lines.last_mut().unwrap().1.push_str(line.as_str());
                    } else {
                        lines.push((margin, line.as_str().to_owned()));
                    }
                }
                _ => {}
            }
        }
    }
    texts
}

proptest! {
    // Few, for the length of the texts. That entries go, and which, is in the
    // tests of the view: 96 MiB would take minutes here.
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn the_live_view_is_bounded_and_has_every_running_command_whole(
        steps in prop::collection::vec(step(), 0..25),
    ) {
        let now = Instant::now();
        let mut app = app(now, false);
        app.action(Action::GetHelp, now);
        app.event(event(6, 0), now);
        app.event(event(SESSION_ACTIVE, 0), now);
        let mut places: [Option<(u64, String)>; MAX_CONCURRENT_COMMANDS] = Default::default();
        for (seq, step) in (1..).zip(steps) {
            let output = |seq, stderr, bytes: Vec<u8>| HostEvent::CommandOutput {
                seq,
                stderr,
                bytes: bytes.into(),
            };
            match step {
                Step::Command(at, text) if places[at].is_none() => {
                    let shell = Shell::Bash;
                    app.event(HostEvent::CommandStarted { seq, shell, text: text.clone() }, now);
                    places[at] = Some((seq, text));
                }
                Step::Bytes(at, byte, n) => {
                    if let Some((seq, _)) = &places[at] {
                        for i in 0..n {
                            app.event(output(*seq, i % 2 == 1, vec![byte]), now);
                        }
                    }
                }
                Step::Chunk(at, n) => {
                    if let Some((seq, _)) = &places[at] {
                        app.event(output(*seq, false, vec![b'\t'; n]), now);
                    }
                }
                Step::End(at) => {
                    if let Some((seq, _)) = places[at].take() {
                        let (exit, output_skipped) = (Exit::Code(0), 0);
                        app.event(HostEvent::CommandFinished { seq, exit, output_skipped }, now);
                    }
                }
                Step::Info => drop(app.event(HostEvent::InfoSent { seq }, now)),
                Step::Command(..) => {}
            }
            prop_assert!(app.view().unwrap().kept_bytes() <= VIEW_KEPT_BYTES);
        }
        let shown = texts(app.view().unwrap());
        for (seq, text) in places.into_iter().flatten() {
            let found = shown.iter().find(|(shown, _)| *shown == seq);
            prop_assert!(found.is_some_and(|(_, lines)| *lines == lines_of(&text)), "#{seq}");
        }
    }
}

/// A record of a log, by how it is made: one that fails is printed, and its text
/// can have millions of letters.
#[derive(Clone, Debug)]
enum Made {
    /// The number, the letters of the text, and how long it is.
    Command(u64, &'static str, usize),
    Transfer(u64, &'static str, usize),
    /// The number, and the bytes of each stream.
    CommandEnd(u64, usize, usize),
    TransferEnd(u64),
    Info,
    Closed,
}

impl Made {
    fn record(&self) -> Record {
        let text = |letters: &str, bytes: usize| letters.repeat(bytes / letters.len());
        match *self {
            Self::Command(seq, letters, bytes) => Record::CommandStarted {
                seq,
                shell: "bash".into(),
                text: text(letters, bytes),
                text_sha256: String::new(),
            },
            Self::Transfer(seq, letters, bytes) => Record::TransferStarted {
                seq,
                direction: Direction::FromHost,
                path: text(letters, bytes),
                force: false,
            },
            Self::CommandEnd(seq, stdout, stderr) => {
                let kept = |bytes| {
                    let mut digest = OutputDigest::new();
                    digest.update(&vec![b'\t'; bytes]);
                    digest.finish().1
                };
                Record::CommandFinished {
                    seq,
                    exit: Exit::Code(0),
                    stdout_sha256: String::new(),
                    stderr_sha256: String::new(),
                    stdout: kept(stdout),
                    stderr: kept(stderr),
                    truncated: false,
                }
            }
            Self::TransferEnd(seq) => Record::TransferFinished {
                seq,
                result: TransferResult::Done,
                size: 1,
                sha256: String::new(),
            },
            Self::Info => Record::InfoSent { seq: 0 },
            Self::Closed => Record::SessionClosed { reason: "r".into() },
        }
    }
}

/// Starts without ends, ends without starts, and numbers that come again. What a
/// text is made of is a carriage return most of the time: no byte costs more.
fn any_records() -> impl Strategy<Value = Vec<Made>> {
    let seq = || 0..48u64;
    let letters = || {
        prop_oneof![
            4 => Just("\r"),
            1 => prop::sample::select(vec!["\n", "x", "\u{20ac}"]),
        ]
    };
    let record = move |longest: usize| {
        let bytes = prop_oneof![1 => 0..longest + 1, 2 => Just(longest)];
        let path = prop_oneof![9 => 0..MAX_TRANSFER_PATH_LEN + 1, 1 => 0..longest + 1];
        let output = || prop_oneof![9 => 0usize..1000, 1 => Just(AUDIT_OUTPUT_CAP)];
        prop_oneof![
            12 => (seq(), letters(), bytes).prop_map(|(seq, c, n)| Made::Command(seq, c, n)),
            2 => (seq(), letters(), path).prop_map(|(seq, c, n)| Made::Transfer(seq, c, n)),
            3 => (seq(), output(), output()).prop_map(|(seq, a, b)| Made::CommandEnd(seq, a, b)),
            1 => seq().prop_map(Made::TransferEnd),
            1 => Just(Made::Info),
            1 => Just(Made::Closed),
        ]
    };
    prop_oneof![
        3 => prop::collection::vec(record(MAX_COMMAND_LEN), 0..40),
        // Few of those that only a forged log has: the test holds them all at once.
        2 => prop::collection::vec(record(MAX_LINE_LEN / 2), 0..10),
        1 => prop::collection::vec(record(MAX_LINE_LEN), 0..6),
    ]
}

proptest! {
    // Few, for the length of the texts.
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn the_work_view_stays_within_its_bound_for_any_records(records in any_records()) {
        let records: Vec<_> = records.iter().map(|made| (0, made.record())).collect();
        prop_assert!(work_view_keeps(&records) <= VIEW_KEPT_BYTES);
    }
}
