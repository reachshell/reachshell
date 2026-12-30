//! What holds for the app's model after any sequence of events, actions, ticks
//! and reports, whether the host core would send them in that order or not.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use proptest::prelude::*;
use reach_app::{
    Action, App, Control, Effect, InviteState, Language, Offer, Relay, Report, Screen,
    SetupAtStart, Shown, Source, Start, Text,
};
use reach_audit::{Exit, TransferResult};
use reach_host::{ConnectorError, Decision, EndReason, HostError, HostEvent, SpendReason, Trouble};
use reach_proto::exec::Shell;
use reach_proto::ids::DeviceKeyFingerprint;
use reach_proto::transfer::Direction;

const EVENTS: usize = 18;
const RELAY_FAILED: usize = 14;
const INVITE_SPENT: usize = 17;
const SESSION_ACTIVE: usize = 7;

const ENDS: [EndReason; 7] = [
    EndReason::HostDisconnected,
    EndReason::HelperDisconnected,
    EndReason::ConnectionLost,
    EndReason::HostClosed,
    EndReason::AuditFailed,
    EndReason::TooManyRefusals,
    EndReason::HelperStalled,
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
        5 => HostEvent::InviteReady {
            invite: "rs1.invite".to_owned().into(),
            expires_in: Duration::from_secs(600),
        },
        6 => HostEvent::ApprovalRequested {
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
        15 => HostEvent::AuditLogUnavailable {
            reason: "why".into(),
        },
        16 => HostEvent::SessionEnded {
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
    StartFailed,
    HostClosed(bool),
    LanguageStored(bool),
    FolderShown(bool),
}

/// An action whose `Debug` says what it is, for a failing case to be read.
#[derive(Clone, Debug)]
enum Act {
    GetHelp,
    NewInvite,
    Cancel,
    CopyInvite,
    Digit(u8),
    EraseDigit,
    PasteCode(String),
    ClickInWindow,
    Allow,
    Deny,
    Disconnect,
    CloseWindow,
    Close,
    ShowLogFolder,
    SetLanguage(Language),
}

impl Act {
    fn action(&self) -> Action {
        match self.clone() {
            Self::GetHelp => Action::GetHelp,
            Self::NewInvite => Action::NewInvite,
            Self::Cancel => Action::Cancel,
            Self::CopyInvite => Action::CopyInvite,
            Self::Digit(digit) => Action::Digit(digit),
            Self::EraseDigit => Action::EraseDigit,
            Self::PasteCode(text) => Action::PasteCode(text),
            Self::ClickInWindow => Action::ClickInWindow,
            Self::Allow => Action::Allow,
            Self::Deny => Action::Deny,
            Self::Disconnect => Action::Disconnect,
            Self::CloseWindow => Action::CloseWindow,
            Self::Close => Action::Close,
            Self::ShowLogFolder => Action::ShowLogFolder,
            Self::SetLanguage(language) => Action::SetLanguage(language),
        }
    }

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
            Self::ShowLogFolder => Control::ShowLogFolder,
            Self::SetLanguage(_) => Control::LanguageSwitch,
            Self::ClickInWindow | Self::CloseWindow => return None,
        })
    }
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        3 => Just(Act::GetHelp),
        3 => Just(Act::NewInvite),
        1 => Just(Act::Cancel),
        1 => Just(Act::CopyInvite),
        12 => (0u8..=11).prop_map(Act::Digit),
        1 => Just(Act::EraseDigit),
        4 => "[0-9]{3}[ -]?[0-9]{3}".prop_map(Act::PasteCode),
        2 => "[0-9 a-]{0,8}".prop_map(Act::PasteCode),
        4 => Just(Act::ClickInWindow),
        6 => Just(Act::Allow),
        2 => Just(Act::Deny),
        1 => Just(Act::Disconnect),
        1 => Just(Act::CloseWindow),
        1 => Just(Act::Close),
        1 => Just(Act::ShowLogFolder),
        1 => prop::sample::select(vec![Language::En, Language::De]).prop_map(Act::SetLanguage),
    ]
}

fn input() -> impl Strategy<Value = Input> {
    prop_oneof![
        6 => (0..EVENTS, 0..PICKS).prop_map(|(kind, pick)| Input::Event(kind, pick)),
        // Where a decision and a session are.
        3 => prop::sample::select(vec![5usize, 6, 7]).prop_map(|kind| Input::Event(kind, 0)),
        14 => act().prop_map(Input::Act),
        2 => Just(Input::Tick),
        1 => Just(Input::StartFailed),
        2 => any::<bool>().prop_map(Input::HostClosed),
        1 => any::<bool>().prop_map(Input::LanguageStored),
        1 => any::<bool>().prop_map(Input::FolderShown),
    ]
}

/// Inputs with the milliseconds before each. Most begin as a person does.
fn inputs() -> impl Strategy<Value = Vec<(Input, u64)>> {
    let step = (
        input(),
        prop_oneof![Just(0u64), 1u64..1500, Just(400_000u64)],
    );
    let begin = prop_oneof![
        1 => Just(vec![]),
        1 => Just(vec![(Input::Act(Act::GetHelp), 0)]),
        2 => Just(vec![
            (Input::Act(Act::GetHelp), 0),
            (Input::Event(5, 0), 0),
            (Input::Event(6, 0), 0),
            (Input::Act(Act::ClickInWindow), 0),
        ]),
    ];
    (begin, prop::collection::vec(step, 0..60)).prop_map(|(mut begin, rest)| {
        begin.extend(rest);
        begin
    })
}

fn app(now: Instant) -> App {
    let relay = Relay {
        host_and_port: Shown::new(),
        has_token: false,
        source: Source::Stored,
    };
    App::new(
        Start {
            language: Language::En,
            setup: SetupAtStart::Ready(relay),
            beside_note: None,
            elevated: false,
            can_elevate: true,
            can_show_folder: true,
            log_folder: PathBuf::from("/logs"),
            version: "0.1.0",
        },
        now,
    )
}

fn feed(app: &mut App, input: &Input, now: Instant) -> Vec<Effect> {
    let said = |fine: bool| if fine { Ok(()) } else { Err("why".to_owned()) };
    match input {
        Input::Event(kind, pick) => app.event(event(*kind, *pick), now),
        Input::Act(act) => app.action(act.action(), now),
        Input::Tick => app.tick(now),
        Input::StartFailed => app.report(Report::StartFailed(HostError::Randomness), now),
        Input::HostClosed(in_time) => app.report(Report::HostClosed { in_time: *in_time }, now),
        Input::LanguageStored(fine) => app.report(Report::LanguageStored(said(*fine)), now),
        Input::FolderShown(fine) => app.report(Report::FolderShown(said(*fine)), now),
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

/// Everything a window draws, with what `Debug` leaves out.
fn look(app: &App) -> String {
    let left_out = match app.screen() {
        Screen::Approval(approval) => format!("{:?}", *approval.digits),
        Screen::Invite(screen) => match &screen.state {
            InviteState::Ready { invite, .. } => invite.to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    };
    format!(
        "{:?} {:?} {:?} {left_out}",
        app.screen(),
        app.offers(),
        app.language()
    )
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
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn invariant_5_a_host_starts_only_from_a_drawn_screen(inputs in inputs()) {
        let mut now = Instant::now();
        let mut app = app(now);
        for (input, wait) in &inputs {
            now += Duration::from_millis(*wait);
            let offers = app.offers();
            let starts = feed(&mut app, input, now)
                .iter()
                .filter(|effect| matches!(effect, Effect::StartHost))
                .count();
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
    fn invariant_5_disconnect_is_offered_wherever_a_helper_is_connected(inputs in inputs()) {
        let mut now = Instant::now();
        let mut app = app(now);
        // A host that was started and not told to disconnect, and that nothing
        // said is over. Judged by what went in, never by the screen that came of
        // it: a screen that is wrong must not excuse itself.
        let mut runs = false;
        for (input, wait) in &inputs {
            now += Duration::from_millis(*wait);
            let ends = matches!(
(input, app.screen()),
                (Input::Event(INVITE_SPENT, _) | Input::HostClosed(true), _)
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

    /// "Nobody has access" is on the screen only once the host is over, and a
    /// session is spoken of only if there was one.
    #[test]
    fn an_end_screen_claims_only_what_is_known(inputs in inputs()) {
        let mut now = Instant::now();
        let mut app = app(now);
        // Judged by what went in, as above.
        let (mut told, mut over, mut closed, mut late) = (false, false, true, false);
        let mut session = false;
        // A session began although the host was said to be closed.
        let mut taken_back = false;
        for (input, wait) in &inputs {
            now += Duration::from_millis(*wait);
            match (input, app.screen()) {
                (Input::Event(INVITE_SPENT, _), _)
                | (Input::Event(RELAY_FAILED, _), Screen::Starting | Screen::Invite(_)) => over = true,
                (Input::StartFailed, Screen::Starting) => (over, closed) = (true, true),
                (Input::HostClosed(true), _) if told || over => (over, closed) = (true, true),
                (Input::HostClosed(false), _) if (told || over) && !closed => late = true,
                (Input::Event(SESSION_ACTIVE, _), screen) if !session => {
                    session = true;
                    taken_back = matches!(screen, Screen::Ended(_));
                }
                _ => {}
            }
            for effect in feed(&mut app, input, now) {
                match effect {
                    Effect::StartHost => {
                        (told, over, closed, late) = (false, false, false, false);
                        (session, taken_back) = (false, false);
                    }
                    Effect::Disconnect => told = true,
                    _ => {}
                }
            }
            if let Screen::Ended(ended) = app.screen() {
                    prop_assert_eq!(ended.summary.is_some(), session);
                    if let Some(spoken_of) = speaks_of_a_session(ended.sentence) {
                        prop_assert_eq!(spoken_of, session, "{:?}", ended.sentence);
                    }
                    let (heading, nobody) = if session {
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
                    }
            }
        }
    }

    #[test]
    fn an_action_that_is_not_offered_has_no_effect(inputs in inputs()) {
        let mut now = Instant::now();
        let mut app = app(now);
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
    fn a_code_is_sent_only_by_allow_and_is_what_was_typed(inputs in inputs()) {
        let mut now = Instant::now();
        let mut app = app(now);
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
    fn whatever_changes_the_screen_raises_the_revision(inputs in inputs()) {
        let mut now = Instant::now();
        let mut app = app(now);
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
