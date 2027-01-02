//! What each screen has to say, sentence by sentence in the order of reading. The
//! table is written from the design ("Screens"), not from the drawing: a sentence
//! that is left out, put elsewhere or added makes it fail.

use std::time::{Duration, Instant};

use reach_app::{Frame, Language, Problem, Screen, SessionName, Text, Value, fill};

use crate::draw::scripted::{
    DENIED, LINE, OWN_RELAY, SESSION, SHIPPED, TARGET, UNUSABLE_FILE, ask, connecting, ended,
    every_screen, files_stay, invite_ends, invited, live, longest_labels, relay_fails, started,
    with_digits,
};
use crate::draw::testing::{LANGUAGES, Window, frame_of};

/// One text of a screen: a sentence, one with something filled in, or what is no
/// sentence of the program.
enum Says {
    S(Text),
    F(Text, Vec<(&'static str, Value)>),
    /// Several in one line, as the time and the counts of the bar.
    Bar(Vec<(Text, Vec<(&'static str, Value)>)>),
    Is(&'static str),
}
use Says::{Bar, F, Is, S};

fn n(count: u64) -> Vec<(&'static str, Value)> {
    vec![("n", Value::Count(count))]
}

fn time(seconds: u64) -> Vec<(&'static str, Value)> {
    vec![("time", Value::Clock(Duration::from_secs(seconds)))]
}

const FINGERPRINT: &str =
    "bkbk-bkbk-bkbk-bkbk-bkbk-bkbk-bkbk-bkbk-bkbk-bkbk-bkbk-bkbk-bkbk-bkbk-bkbk-bkbk";
const LOG: &str = "/logs/2026-12-31/one.jsonl";
const INVITE_LEFT: u64 = 582;
const ANSWER_LEFT: u64 = 271;
const SINCE: u64 = 252;

/// The frame with times of the test's own, so that none depends on the clock.
fn at_known_times(mut frame: Frame) -> Frame {
    match &mut frame.screen {
        Screen::Invite(invite) => {
            if let reach_app::InviteState::Ready { left, .. } = &mut invite.state {
                *left = Duration::from_secs(INVITE_LEFT);
            }
        }
        Screen::Approval(approval) => approval.left = Duration::from_secs(ANSWER_LEFT),
        Screen::Live(live) => {
            live.since = Duration::from_secs(SINCE);
            live.commands = 3;
            live.files = 1;
        }
        _ => {}
    }
    frame
}

fn invite(trouble: bool, copy: Text) -> Vec<Says> {
    let mut says = vec![S(Text::Warning), S(Text::WarningAbout)];
    if trouble {
        says.extend([S(Text::TroubleCertificateNotTrusted), S(Text::StillTrying)]);
    }
    says.extend([
        S(Text::InviteHeading),
        Is("the invite"),
        S(copy),
        F(Text::InviteValid, time(INVITE_LEFT)),
        S(Text::InviteWhatToDo),
        S(Text::WaitingForHelper),
        S(Text::Cancel),
    ]);
    says
}

fn approval(elevated: bool, digits: &'static [&'static str], hint: bool) -> Vec<Says> {
    let mut says = vec![
        S(Text::ApprovalHeading),
        S(Text::CallsThemselves),
        Is("anna"),
        S(Text::NotVerified),
        S(Text::DeviceFingerprint),
        // It goes on in a second line.
        Is("+"),
        Is(FINGERPRINT),
        S(Text::RightsOfProgram),
    ];
    if elevated {
        says.push(S(Text::AdministratorRights));
    } else {
        says.extend([S(Text::UserRights), S(Text::NotAnAdministrator)]);
    }
    says.extend([S(Text::AiNotice), S(Text::AskForCode)]);
    says.extend(digits.iter().map(|digit| Is(digit)));
    if hint {
        says.push(S(Text::ClickTheBoxes));
    }
    says.extend([
        S(Text::WrongCodeNote),
        F(Text::TimeToAnswer, time(ANSWER_LEFT)),
        S(Text::Deny),
        S(Text::AllowConnection),
    ]);
    says
}

fn session(disconnect: Text, news: bool) -> Vec<Says> {
    let mut says = vec![
        S(disconnect),
        S(Text::ConnectedTo),
        Is("anna"),
        S(Text::NotVerified),
        Bar(vec![
            (Text::ConnectedFor, time(SINCE)),
            (Text::Commands, n(3)),
            (Text::OneFile, vec![]),
        ]),
        S(Text::RecordedInLog),
    ];
    if news {
        says.push(S(Text::NewActivity));
    }
    says.push(S(Text::ShowLogFolder));
    says
}

fn end(first: Vec<Says>, commands: Says, broken_off: bool, no_other: bool) -> Vec<Says> {
    let mut says = first;
    says.extend([
        S(Text::SummaryHelper),
        Is("anna"),
        S(Text::NotVerified),
        S(Text::SummaryDuration),
        S(Text::UnderOneMinute),
        S(Text::SummaryCommands),
        commands,
        S(Text::SummaryFiles),
        F(
            Text::FilesSentAndReceived,
            vec![("sent", Value::Count(0)), ("received", Value::Count(0))],
        ),
    ]);
    if broken_off {
        says.push(F(Text::FilesBrokenOff, n(1)));
    }
    says.extend([S(Text::SummaryLog), Is(LOG)]);
    if no_other {
        says.push(S(Text::NoOtherInvite));
    }
    says.extend([S(Text::ShowLogFolder), S(Text::BackToStart)]);
    says.extend([S(Text::Close), S(Text::NewInvite)]);
    says
}

fn no_folder() -> [Says; 4] {
    [
        S(Text::FolderNotShown),
        Is("/logs"),
        Is("it is gone"),
        S(Text::CopyPath),
    ]
}

fn not_opened() -> [Says; 3] {
    [
        S(Text::FolderNotOpenedElevated),
        Is("/logs"),
        S(Text::CopyPath),
    ]
}

fn helper_ended() -> Vec<Says> {
    vec![
        S(Text::EndedHeading),
        S(Text::EndHelperEnded),
        S(Text::NobodyHasAccess),
    ]
}

fn one_stopped() -> Says {
    let counts = vec![("n", Value::Count(1)), ("stopped", Value::Count(1))];
    F(Text::CommandsStopped, counts)
}

/// Screens with what is seldom there.
fn with_more_to_say(language: Language) -> [(&'static str, Frame); 3] {
    let mut start = frame_of(&started(language, false));
    if let Screen::Start(screen) = &mut start.screen {
        screen.problems.push(Problem {
            of: None,
            sentence: Text::StartRunner,
            rows: Vec::new(),
        });
    }
    let [session, mut end] = [live(language, "anna"), ended(language, "anna")].map(|mut app| {
        let said = Err("it is gone".to_owned());
        app.report(reach_app::Report::FolderShown(said), Instant::now());
        frame_of(&app)
    });
    if let Screen::Ended(screen) = &mut end.screen {
        screen.detail = screen.folder.as_ref().unwrap().rows.clone();
    }
    [
        ("Start, a problem", start),
        ("Live, no folder", session),
        ("Ended, a detail and no folder", end),
    ]
}

/// A command and a transfer. What stands before a foreign text is drawn by the
/// program: whose row it is, and whether it goes on from the one above.
fn rows() -> Vec<Says> {
    let numbered = |number| ("n", Value::Number(number));
    let shell = ("shell", Value::Shell(reach_proto::exec::Shell::Bash));
    let mut says = vec![F(Text::CommandHead, vec![numbered(1), shell])];
    says.extend([Is(">"), Is("ls -l\u{fffd}"), Is(">"), Is("^"), Is("x")]);
    says.push(Is("one"));
    says.extend([Is("!"), Is("no such file")]);
    says.extend([Is("!"), Is("^"), Is("two")]);
    says.push(S(Text::CommandStopped));
    says.push(F(Text::FileFromThisComputer, vec![numbered(2)]));
    says.extend([Is(">"), Is("/home/anna/a")]);
    says.extend([S(Text::FileEndNotSaid), S(Text::FileMayHaveLeft)]);
    says
}

/// Which relay a host would use, and how.
fn relay(host_and_port: &'static str, access: Text, source: Text) -> [Says; 3] {
    let how = vec![(access, vec![]), (source, vec![])];
    [S(Text::Relay), Is(host_and_port), Bar(how)]
}

fn usual_relay() -> [Says; 3] {
    let source = Text::FromSetupText;
    relay("relay.example.org", Text::WithToken, source)
}

fn start(rights: Text) -> Vec<Says> {
    start_with(usual_relay().into(), rights, vec![])
}

/// Start with this said of the relay, and this below the cards.
fn start_with(relay: Vec<Says>, rights: Text, sessions: Vec<Says>) -> Vec<Says> {
    let mut says = vec![S(Text::StartHeading)];
    says.extend(relay);
    says.extend([S(Text::GetHelp), S(Text::GetHelpAbout), S(Text::GetHelp)]);
    says.push(S(Text::GiveHelp));
    if rights == Text::RunningAsAdministrator {
        says.push(S(Text::GiveHelpElevated));
    } else {
        says.extend([S(Text::GiveHelpAbout), S(Text::GiveHelp)]);
    }
    says.extend(sessions);
    says.extend([S(rights), S(Text::Settings)]);
    says
}

/// The same with one session, which is so, and these buttons beside it.
fn start_with_a_session(rights: Text, state: Text, buttons: &[Text]) -> Vec<Says> {
    let mut sessions = vec![S(Text::SessionsHeading), Is(SESSION), S(state)];
    sessions.extend(buttons.iter().map(|button| S(*button)));
    start_with(usual_relay().into(), rights, sessions)
}

fn can_restart() -> Vec<Says> {
    let mut says = start(Text::RunningAsUser);
    says.insert(says.len() - 1, S(Text::RestartAsAdministrator));
    says
}

fn setup() -> Vec<Says> {
    vec![
        S(Text::SetupHeading),
        S(Text::SetupIntro),
        S(Text::SetupFieldHint),
        S(Text::PasteFromClipboard),
        S(Text::SetupNote),
        S(Text::Back),
        S(Text::Continue),
    ]
}

fn settings(relay: [Says; 3], stored: bool) -> Vec<Says> {
    let mut says = vec![S(Text::Settings)];
    says.extend(relay);
    says.push(S(Text::ReplaceSetup));
    if stored {
        says.push(S(Text::Forget));
    }
    says.extend([
        S(Text::AuditLogs),
        Is("/logs"),
        S(Text::CopyPath),
        S(Text::ShowLogFolder),
        S(Text::SetUpCommandLine),
        S(Text::Back),
        Is("Version 0.1.0"),
    ]);
    says
}

/// This screen, while an answer of the disk is late: that is said below its heading.
fn late(mut says: Vec<Says>) -> Vec<Says> {
    says.insert(1, S(Text::DiskIsLate));
    says
}

/// A panel for the command line: its heading, what it says, and its buttons.
fn panel(heading: Text, says: Vec<Says>, buttons: &[Text]) -> Vec<Says> {
    let buttons = buttons.iter().map(|button| S(*button));
    std::iter::once(S(heading))
        .chain(says)
        .chain(buttons)
        .collect()
}

/// What is to be done, before it is.
fn asking(replaces: bool, changes: Text) -> Vec<Says> {
    let mut says = vec![S(Text::CommandLineCopyFrom), Is(SHIPPED)];
    says.extend([S(Text::CommandLineCopyTo), Is(TARGET)]);
    if replaces {
        says.push(S(Text::CommandLineReplaces));
    }
    says.push(S(changes));
    panel(Text::SetUpCommandLine, says, &[Text::Cancel, Text::SetUp])
}

fn is_set_up(copy: Text) -> Vec<Says> {
    let says = vec![
        S(Text::CommandLineDone),
        S(Text::CommandLineAddLineMac),
        Is(LINE),
    ];
    panel(Text::SetUpCommandLine, says, &[copy, Text::Back])
}

/// Not the design's table yet: until the screen is drawn it is its title and its
/// controls.
fn own_relay(address: &'static str, not_asked: bool) -> Vec<Says> {
    let mut says = vec![S(Text::YourRelay), Is(address), S(Text::AccessToken)];
    says.extend([S(Text::PasteFromClipboard), S(Text::HaveSetupText)]);
    if not_asked {
        says.extend([S(Text::TryAgain), S(Text::StoreAnyway)]);
    }
    says.extend([S(Text::Back), S(Text::Continue)]);
    says
}

/// Nor these.
fn prepare() -> Vec<Says> {
    let says = [
        Text::PrepareHeading,
        Text::CopySetupText,
        Text::WhoYouHelp,
        Text::InviteFieldHint,
        Text::PasteFromClipboard,
        Text::YourName,
        Text::ChangeRelay,
        Text::Back,
        Text::Connect,
    ];
    says.map(S).into()
}

fn code(toggle: Text) -> Vec<Says> {
    [Text::TellCode, toggle, Text::Cancel, Text::Back]
        .map(S)
        .into()
}

/// The table.
fn has_to_say(name: &str) -> Vec<Says> {
    match name {
        "Setup" | "Setup, replacing" | "Setup, the disk is asked" => setup(),
        "Setup, the disk is late" => late(setup()),
        "Your relay, being asked" | "Your relay, being stored" => {
            vec![S(Text::YourRelay), S(Text::Cancel)]
        }
        "Your relay" => own_relay(reach_app::PROJECT_RELAY, false),
        "Your relay, not asked" | "Your relay, stored all the same" => own_relay(OWN_RELAY, true),
        "Your relay, not a token" | "Your relay, refused" | "Your relay, not stored" => {
            own_relay(OWN_RELAY, false)
        }
        "Prepare" | "Prepare, without its program" => prepare(),
        "Connecting" => vec![S(Text::ConnectingToHost), S(Text::Cancel)],
        "Code" => code(Text::HideCode),
        "Code, hidden" => code(Text::ShowCode),
        "Work" => {
            let name = Value::Session(SessionName::parse(SESSION).unwrap());
            let title = F(Text::ConnectedSession, vec![("name", name)]);
            let mut says = vec![title];
            says.extend(
                [
                    Text::CopySentence,
                    Text::Disconnect,
                    Text::ShowLogFolder,
                    Text::Back,
                ]
                .map(S),
            );
            says
        }
        "A helper's session is over" => [
            Text::HelpEndedNoApproval,
            Text::ShowLogFolder,
            Text::NewSession,
            Text::Close,
        ]
        .map(S)
        .into(),
        "A session being ended" => vec![S(Text::HelpBeingEnded)],
        "A session that did not end" => vec![S(Text::SessionNotEnded), S(Text::Back)],
        "The question at closing" => [
            Text::ClosingHeading,
            Text::EndAndClose,
            Text::LetGoOnAndClose,
            Text::Back,
        ]
        .map(S)
        .into(),
        "Settings" | "Settings, the disk is asked" => settings(usual_relay(), true),
        "Settings, the disk is late" => late(settings(usual_relay(), true)),
        "Settings, beside" => {
            let source = Text::FromBesideProgram;
            let relay = relay("relay.example.org:8443", Text::WithoutToken, source);
            settings(relay, false)
        }
        "Settings, frames not watched" => {
            let mut says = settings(usual_relay(), true);
            says.insert(1, S(Text::FramesNotWatched));
            says
        }
        "Command line, not shipped" => {
            let mut says = settings(usual_relay(), true);
            says.insert(says.len() - 2, S(Text::CommandLineNotShipped));
            says
        }
        "Command line, there" => {
            let mut says = settings(usual_relay(), true);
            says.insert(says.len() - 2, S(Text::RemoveCommandLine));
            says
        }
        "Command line, asking" => asking(false, Text::CommandLineChangesNoFiles),
        "Command line, replacing" => asking(true, Text::CommandLineChangesPath),
        "Command line, the disk is asked" => asking(true, Text::CommandLineChangesNoFiles),
        "Command line, the disk is late" => late(asking(true, Text::CommandLineChangesNoFiles)),
        "Command line, done" => is_set_up(Text::CopyLine),
        "Command line, copy pressed" => is_set_up(Text::Copied),
        "Command line, done on Windows" => panel(
            Text::SetUpCommandLine,
            vec![S(Text::CommandLineDone), S(Text::CommandLineOpenTerminal)],
            &[Text::Back],
        ),
        // Not that it was copied.
        "Command line, was there" => panel(
            Text::SetUpCommandLine,
            vec![S(Text::CommandLineAddLineMac), Is(LINE)],
            &[Text::CopyLine, Text::Back],
        ),
        "Command line, was there on Windows" => panel(
            Text::SetUpCommandLine,
            vec![S(Text::CommandLineOpenTerminal)],
            &[Text::Back],
        ),
        "Command line, failed" => panel(
            Text::SetUpCommandLine,
            vec![S(Text::CommandLineFailed), Is(DENIED)],
            &[Text::Back],
        ),
        "Command line, other" => panel(
            Text::RemoveCommandLine,
            vec![Is(TARGET), S(Text::CommandLineOtherContent)],
            &[Text::Cancel, Text::Remove],
        ),
        "Command line, removed" => panel(
            Text::RemoveCommandLine,
            vec![S(Text::CommandLineRemoved)],
            &[Text::Back],
        ),
        "Command line, not removed" => panel(
            Text::RemoveCommandLine,
            vec![S(Text::CommandLineNotRemoved), Is(DENIED)],
            &[Text::Back],
        ),
        "Start" => start(Text::RunningAsUser),
        "Start, the disk is late" => late(start(Text::RunningAsUser)),
        "Start, elevated" => start(Text::RunningAsAdministrator),
        "Start, can be restarted" | "Start, being restarted" => can_restart(),
        "Start, not restarted" => {
            let mut says = can_restart();
            says.splice(1..1, [S(Text::RestartFailed), Is(DENIED)]);
            says
        }
        "Start, no relay" => start_with(vec![S(Text::NoRelayYet)], Text::RunningAsUser, vec![]),
        "Start, an unusable file" => {
            let file = vec![
                Is(UNUSABLE_FILE),
                S(Text::SettingNotRead),
                Is("permission denied"),
            ];
            start_with(file, Text::RunningAsUser, vec![])
        }
        "Start, a session" => start_with_a_session(
            Text::RunningAsUser,
            Text::SessionConnected,
            &[Text::ShowSession, Text::Disconnect],
        ),
        "Start, a session that waits" => start_with_a_session(
            Text::RunningAsUser,
            Text::SessionWaits,
            &[Text::ShowSession, Text::Disconnect],
        ),
        "Start, a silent session" => start_with_a_session(
            Text::RunningAsUser,
            Text::SessionSilent,
            &[Text::Disconnect],
        ),
        "Start, an elevated session" => {
            start_with_a_session(Text::RunningAsUser, Text::SessionElevated, &[])
        }
        "Start, a session being ended" => start_with_a_session(
            Text::RunningAsUser,
            Text::SessionBeingEnded,
            &[Text::ShowSession, Text::Disconnect],
        ),
        "Start, elevated, a session" => start_with_a_session(
            Text::RunningAsAdministrator,
            Text::SessionConnected,
            &[Text::Disconnect],
        ),
        "Start, a problem" => {
            let mut says = start(Text::RunningAsUser);
            says.insert(1, S(Text::StartRunner));
            says
        }
        "Starting" => vec![S(Text::Starting), S(Text::Cancel)],
        "Invite, connecting" => vec![
            S(Text::ConnectingToRelay),
            Is("relay.example:443"),
            S(Text::Cancel),
        ],
        "Invite, unreachable" => vec![
            S(Text::TroubleCertificateNotTrusted),
            S(Text::StillTrying),
            S(Text::Cancel),
        ],
        "Invite, ready" => invite(false, Text::CopyInvite),
        "Invite, ready, and trouble" => invite(true, Text::CopyInvite),
        "Invite, copied" => invite(false, Text::Copied),
        // They take no key yet.
        "Approval, just asked" => approval(false, &[], false),
        "Approval, no digit" => approval(false, &[], true),
        "Approval, elevated" => approval(true, &[], false),
        "Approval, five digits" => approval(false, &["1", "2", "3", "4", "5"], true),
        "Approval, six digits" | "Approval, answered" => {
            approval(false, &["1", "2", "3", "4", "5", "6"], false)
        }
        "Live" => session(Text::Disconnect, false),
        "Live, with rows" => {
            let mut says = session(Text::Disconnect, false);
            says.splice(5..5, rows());
            says
        }
        "Live, something new" => session(Text::Disconnect, true),
        "Live, no folder" => {
            let mut says = session(Text::Disconnect, false);
            says.splice(5..5, no_folder());
            says
        }
        "Live, output above" => {
            let mut says = session(Text::Disconnect, false);
            let line = F(Text::OutputAbove, vec![("n", Value::Number(1))]);
            says.insert(6, line);
            says.splice(5..5, [Is("x"), F(Text::CommandRunning, n(0))]);
            says
        }
        "Live, elevated" => {
            let mut says = session(Text::Disconnect, false);
            says.splice(5..5, not_opened());
            says
        }
        "Live, disconnecting" => session(Text::Disconnecting, false),
        "Closing" => vec![S(Text::EndingTheSession)],
        "Ended" => end(helper_ended(), one_stopped(), true, false),
        "Ended, elevated" => {
            let mut says = end(helper_ended(), one_stopped(), true, false);
            let buttons = says.len() - 4;
            says.splice(buttons..buttons, not_opened());
            says
        }
        "Ended, the driver failed" => end(helper_ended(), one_stopped(), true, true),
        "Ended, a detail and no folder" => {
            let mut first = helper_ended();
            first.splice(2..2, [Is("/logs"), Is("it is gone")]);
            let mut says = end(first, one_stopped(), true, false);
            let buttons = says.len() - 4;
            says.splice(buttons..buttons, no_folder());
            says
        }
        "Ended, not closed in time" => end(
            vec![S(Text::NotClosedHeading), S(Text::NotClosedInTime)],
            F(Text::Commands, n(0)),
            false,
            false,
        ),
        "Ended, no session" => vec![
            S(Text::NoSessionHeading),
            S(Text::SpentExpired),
            S(Text::NobodyHadAccess),
            S(Text::ShowLogFolder),
            S(Text::BackToStart),
            S(Text::Close),
            S(Text::NewInvite),
        ],
        "Ended, the relay refused" => vec![
            S(Text::NoSessionHeading),
            S(Text::RelayRefusedAccess),
            S(Text::NobodyHadAccess),
            S(Text::ShowLogFolder),
            S(Text::Settings),
            S(Text::BackToStart),
            S(Text::Close),
            S(Text::NewInvite),
        ],
        "Already open" => vec![S(Text::AlreadyOpen), S(Text::Close)],
        "Invite, connecting, with files" => vec![
            S(Text::ConnectingToRelay),
            Is("relay.example:443"),
            S(Text::LeftoversRemain),
            Is("/run"),
            Is("/run"),
            Is("/run"),
            S(Text::Cancel),
        ],
        other => panic!("no row for {other}"),
    }
}

/// What a failure says of two lists that differ: neither an invite nor a digit of
/// the code, though here they are nobody's.
fn masked(said: &[String], expected: &[String]) -> String {
    let mask = |texts: &[String]| -> Vec<String> {
        let texts = texts.iter().map(|text| match text.as_bytes() {
            [b'0'..=b'9'] => "a digit",
            [b'r', b's', b'1', b'.', ..] => "the invite",
            _ => text,
        });
        texts.map(ToOwned::to_owned).collect()
    };
    format!("{:?} and not {:?}", mask(said), mask(expected))
}

#[test]
fn a_failure_of_the_table_shows_neither_an_invite_nor_a_digit() {
    let list = |texts: &[&str]| {
        texts
            .iter()
            .map(|&text| text.to_owned())
            .collect::<Vec<_>>()
    };
    let shown = masked(
        &list(&["rs1.abc", "4", "7", "Deny"]),
        &list(&["8", "6 commands"]),
    );
    assert_eq!(
        shown,
        r#"["the invite", "a digit", "a digit", "Deny"] and not ["a digit", "6 commands"]"#
    );
}

#[test]
fn every_screen_says_what_it_has_to_and_nothing_else() {
    let now = Instant::now();
    for language in LANGUAGES {
        let mut elevated = invited(language);
        ask(&mut elevated, "anna", true, now);
        let mut no_session = invited(language);
        invite_ends(&mut no_session, now);
        let mut files = connecting(language);
        files_stay(&mut files, "/run", now);
        let mut screens = every_screen(language);
        screens.extend([
            ("Approval, elevated", elevated),
            ("Ended, no session", no_session),
            ("Invite, connecting, with files", files),
        ]);
        let mut frames: Vec<_> = screens
            .iter()
            .map(|(name, app)| (*name, frame_of(app)))
            .collect();
        frames.extend(with_more_to_say(language));
        for (name, frame) in frames {
            let frame = at_known_times(frame);
            let mut expected = Vec::new();
            if name != "Already open" {
                expected.extend(["EN".to_owned(), "DE".to_owned()]);
            }
            expected.extend(has_to_say(name).into_iter().map(|says| match says {
                S(text) => text.in_language(language).to_owned(),
                F(text, values) => fill(&(text, values), language),
                Bar(all) => {
                    let all = all.iter().map(|one| fill(one, language));
                    all.collect::<Vec<_>>().join(" · ")
                }
                Is(what) => what.to_owned(),
            }));
            let window = Window::tall(frame);
            let said = window.painted().into_iter().map(|painted| painted.text);
            // The invite is as long as one is, and compared by its beginning.
            let said = said.map(|text| match text.strip_prefix("rs1.") {
                Some(_) => "the invite".to_owned(),
                None => text,
            });
            let mut said: Vec<_> = said.collect();
            // How many of these rows have room is not what the table is about.
            said.dedup_by(|one, before| one == "x" && before == "x");
            assert!(said == expected, "{name}: {}", masked(&said, &expected));
        }
    }
}

/// The counts have words of their own for one, and each cause of an end is said.
#[test]
fn the_counts_and_the_reason_are_said_as_they_are() {
    for language in LANGUAGES {
        let mut frame = at_known_times(frame_of(&live(language, "anna")));
        let Screen::Live(screen) = &mut frame.screen else {
            panic!("not the session");
        };
        (screen.commands, screen.files) = (1, 2);
        let line = [
            fill(&(Text::ConnectedFor, time(SINCE)), language),
            fill(&(Text::OneCommand, vec![]), language),
            fill(&(Text::Files, n(2)), language),
        ];
        assert!(Window::of(frame).has_text(&line.join(" · ")));

        for (minutes, commands, duration, count) in [
            (1, 1, (Text::OneMinute, vec![]), (Text::OneCommand, vec![])),
            (12, 4, (Text::Minutes, n(12)), (Text::Commands, n(4))),
        ] {
            let mut frame = frame_of(&ended(language, "anna"));
            let Screen::Ended(screen) = &mut frame.screen else {
                panic!("not the end");
            };
            screen.reason = Some(Text::RelayConflict);
            let summary = screen.summary.as_mut().unwrap();
            summary.duration = Duration::from_secs(minutes * 60 + 30);
            (summary.commands, summary.stopped) = (commands, 0);
            let window = Window::tall(frame);
            for said in [duration, count, (Text::RelayConflict, vec![])] {
                assert!(window.has_text(&fill(&said, language)), "{:?}", said.0);
            }
        }
    }
}

/// What a person has to have seen before they go on is in sight at the smallest
/// size without scrolling, whatever the helper calls itself.
#[test]
fn what_protects_the_person_is_in_sight_without_scrolling() {
    let now = Instant::now();
    let in_sight = |window: &Window, words: &str, language: Language| {
        let painted = window.text(words);
        let sight = painted.clip.intersect(Window::window_rect());
        assert!(
            sight.contains_rect(painted.rect),
            "{words}, {language:?}: {:?} in {sight:?}",
            painted.rect
        );
    };
    for language in LANGUAGES {
        let mut trouble = invited(language);
        relay_fails(&mut trouble, now);
        for app in [invited(language), trouble] {
            let window = Window::of_app(app);
            for text in [Text::Warning, Text::WarningAbout] {
                in_sight(&window, text.in_language(language), language);
            }
        }
        for label in longest_labels() {
            for elevated in [false, true] {
                let mut app = invited(language);
                ask(&mut app, &label, elevated, now);
                app.tick(now + reach_app::KEYS_AFTER);
                let window = Window::of_app(with_digits(app, 6));
                let rights = if elevated {
                    Text::AdministratorRights
                } else {
                    Text::UserRights
                };
                for text in [
                    Text::ApprovalHeading,
                    Text::NotVerified,
                    Text::DeviceFingerprint,
                    Text::RightsOfProgram,
                    rights,
                    Text::AiNotice,
                    Text::AskForCode,
                    Text::WrongCodeNote,
                ] {
                    in_sight(&window, text.in_language(language), language);
                }
                in_sight(&window, FINGERPRINT, language);
            }
        }
    }
}
