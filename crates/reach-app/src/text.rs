//! The sentences of the app.
//!
//! Every sentence is a constant. The only things put into one are the program's
//! own [`Value`](crate::Value)s; what comes from outside stands beside it, as a
//! [`Shown`](reach_text::Shown) of its own.

mod de;
mod en;

/// A language the app speaks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Language {
    /// English.
    En,
    /// German.
    De,
}

impl Language {
    /// The language for a tag of the system, such as `de-AT` or `de_DE.UTF-8`:
    /// German for German, English for everything else.
    #[must_use]
    pub fn from_tag(tag: &str) -> Self {
        let language = tag.split(|c: char| !c.is_ascii_alphanumeric()).next();
        if language.is_some_and(|language| language.eq_ignore_ascii_case("de")) {
            Self::De
        } else {
            Self::En
        }
    }

    /// The name of the language as it is stored.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::De => "de",
        }
    }

    /// Reads what [`code`](Self::code) gave back from a file, which may end with
    /// one line end. Nothing else is accepted.
    #[must_use]
    pub fn parse(file: &str) -> Option<Self> {
        match file.strip_suffix('\n').unwrap_or(file) {
            "en" => Some(Self::En),
            "de" => Some(Self::De),
            _ => None,
        }
    }
}

/// Declares [`Text`] and the list of all of it from one source, so that the list
/// cannot miss a sentence. What stands behind the `@` is in a list of its own too,
/// which a test compares with the design.
macro_rules! texts {
    (
        $($(#[$doc:meta])* $name:ident,)+
        @from_the_design_of_the_helpers_side
        $($(#[$helper_doc:meta])* $helper_name:ident,)*
    ) => {
        /// One sentence, label or title of the app. Its words are in `text/en.rs`
        /// and `text/de.rs`; a name in braces there is filled in by
        /// [`fill`](crate::fill).
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum Text {
            $($(#[$doc])* $name,)+
            $($(#[$helper_doc])* $helper_name,)*
        }

        impl Text {
            /// Every one there is.
            pub const ALL: &[Self] = &[$(Self::$name,)+ $(Self::$helper_name,)*];

            /// Those that the design of the helper's side has in its tables.
            #[cfg(test)]
            const FROM_THE_DESIGN: &[Self] = &[$(Self::$helper_name,)*];
        }
    };
}

texts! {
    // The titles of the window.
    /// The title while nothing waits and no session is active.
    Title,
    TitleRequest,
    TitleSession,

    // On every screen.
    LanguageEn,
    LanguageDe,
    AlreadyOpen,

    // Setup.
    SetupHeading,
    SetupIntro,
    SetupFieldHint,
    PasteFromClipboard,
    Continue,
    SetupNote,

    // What is wrong with a pasted setup text.
    SetupAnInvite,
    SetupNotOne,
    SetupDamaged,
    SetupNewer,
    SetupTooLong,
    SetupBadRelay,

    // Why a file with a setup text is not used. Above it stands which file it is.
    SettingNotYours,
    SettingOpenToOthers,
    SettingUtf16,
    SettingNotText,
    SettingNotAFile,
    /// What the system said is on a row of its own, as after the next two.
    SettingNotRead,
    SetupNotStored,
    SetupNotForgotten,
    /// As long as an answer of the disk is late and something waits for it.
    DiskIsLate,

    // The settings file beside the program.
    /// Above the sentence that says why.
    BesideUnusable,
    BesideCanBeRead,
    BesideCanBeChanged,

    // Settings, and the relay on Start.
    /// Where [`App::watches_frames`](crate::App::watches_frames) is false.
    FramesNotWatched,
    /// The relay's host and port stand beside it, and then the next ones.
    Relay,
    WithToken,
    WithoutToken,
    FromSetupText,
    FromBesideProgram,
    Back,
    ReplaceSetup,
    Forget,
    /// The path of their folder stands beside it.
    AuditLogs,
    Version,

    // Start.
    StartHeading,
    /// The heading of the card and its button.
    GetHelp,
    GetHelpAbout,
    RunningAsUser,
    /// Marked red.
    RunningAsAdministrator,
    Settings,
    RestartAsAdministrator,
    /// What the system said is on a row of its own.
    RestartFailed,

    // Before the invite.
    Starting,
    Cancel,
    /// The relay's host and port stand beside it, in a widget of their own.
    ConnectingToRelay,
    /// Beside a `Trouble…` sentence while the host goes on trying. Those do not say
    /// it themselves: they also stand where nothing is tried any more.
    StillTrying,

    // Why the relay cannot be used.
    /// One for each `reach_host::Trouble`.
    TroubleNameNotFound,
    /// Offers no way around the check: this is what someone in between produces.
    TroubleCertificateNotTrusted,
    TroubleNotARelay,
    TroubleNoConnection,
    TroubleNoAnswer,
    TroubleTooManyConnections,
    TroubleOther,
    /// The other errors of a relay that have no `Trouble`: this and the next one.
    RelayConflict,
    RelayClosed,

    // The invite.
    Warning,
    WarningAbout,
    InviteHeading,
    CopyInvite,
    /// What [`CopyInvite`](Self::CopyInvite) says for a moment after it was
    /// pressed.
    Copied,
    InviteValid,
    InviteWhatToDo,
    WaitingForHelper,

    // Files of earlier commands: on the invite screen and in the live view.
    /// Followed by three rows: the folder, the first entry, the reason.
    LeftoversRemain,
    /// Followed by the folder on a row of its own.
    CleanUpUnavailable,

    // The approval.
    ApprovalHeading,
    CallsThemselves,
    /// Beside the helper's label, wherever that is shown.
    NotVerified,
    DeviceFingerprint,
    RightsOfProgram,
    UserRights,
    NotAnAdministrator,
    /// Marked red.
    AdministratorRights,
    AiNotice,
    AskForCode,
    /// Beside the code boxes, while they could be typed into and do not have the
    /// focus.
    ClickTheBoxes,
    WrongCodeNote,
    TimeToAnswer,
    Deny,
    AllowConnection,

    // The bar of the live view, and what stands below the view.
    /// The helper's label stands beside it, in a widget of its own.
    ConnectedTo,
    ConnectedFor,
    OneCommand,
    Commands,
    OneFile,
    Files,
    Disconnect,
    Disconnecting,
    RecordedInLog,
    ShowLogFolder,
    NewActivity,

    /// A line and no control. `n` is the command whose output came last of what is
    /// above.
    OutputAbove,
    /// The name of the rows for whoever has the screen read out. Not drawn.
    RowsOfSession,

    // Rows of the live view: commands.
    CommandHead,
    /// In the work view, of a command that was sent without naming a shell.
    CommandHeadNoShell,
    LongCommandAhead,
    LongCommandBehind,
    /// `n` is a count of whole seconds.
    CommandRunning,
    CommandEnded,
    CommandTimedOut,
    CommandStopped,
    /// At the first byte over what is shown of one command.
    OutputNotShown,
    OutputHidden,
    OutputMissing,
    EarlierNotShown,

    // Rows of the live view: transfers and information.
    FileToThisComputer,
    FileToThisComputerMayReplace,
    FileFromThisComputer,
    /// The SHA-256 of a finished transfer is on a row of its own.
    FileWritten,
    FileReplaced,
    FileSent,
    /// A failed transfer: one for each `reach_proto::transfer::Failure`.
    FailedExists,
    FailedNotFound,
    FailedNotAFile,
    FailedIsADirectory,
    FailedTooLarge,
    FailedNoParent,
    FailedDenied,
    FailedNoSpace,
    FailedMismatch,
    FailedOverrun,
    FailedStalled,
    FailedIo,
    /// Below a [`FileFromThisComputer`](Self::FileFromThisComputer) that failed or
    /// has no end, if it can be so.
    FileMayHaveLeft,
    /// In place of an end, of a transfer that the end of the session cut off from
    /// it. It can have been a success.
    FileEndNotSaid,
    InfoAsked,

    // The end.
    EndingTheSession,
    /// Over the end of a session that was active.
    EndedHeading,
    NobodyHasAccess,
    /// The heading where no session became active, whatever the reason.
    NoSessionHeading,
    /// With [`NoSessionHeading`](Self::NoSessionHeading), in place of
    /// [`NobodyHasAccess`](Self::NobodyHasAccess).
    NobodyHadAccess,
    /// The heading over [`NotClosedInTime`](Self::NotClosedInTime), whether there
    /// was a session or not. No line about access stands with it.
    NotClosedHeading,
    SummaryHelper,
    SummaryDuration,
    UnderOneMinute,
    OneMinute,
    Minutes,
    SummaryCommands,
    CommandsStopped,
    SummaryFiles,
    FilesSentAndReceived,
    /// Below it, if there are any.
    FilesBrokenOff,
    /// The path of the audit log stands beside it.
    SummaryLog,
    Close,
    NewInvite,

    // Why a session ended.
    /// Also where there was no session and no invite on the screen, in place of
    /// [`SpentYouDisconnected`](Self::SpentYouDisconnected).
    EndYouDisconnected,
    /// This side disconnected and nobody pressed anything.
    EndDisconnectedHere,
    EndHelperEnded,
    EndConnectionLost,
    EndHelperStalled,
    EndTooManyRefusals,
    /// What the system said is on a row of its own.
    EndNoLog,
    /// Not a reason: the host core says this in place of the one there was.
    EndLogFailed,
    EndWindowCouldNotShow,
    /// For an end the host core gave no reason for that can be true. Stands under
    /// both headings.
    EndProgramError,

    // Why there was no session.
    SpentYouRefused,
    SpentYouDisconnected,
    SpentNotAnswered,
    /// For a cause nobody here is known to have given.
    SpentRefused,
    SpentWrongCode,
    SpentTooManyFailures,
    SpentExpired,
    /// What [`EndHelperEnded`](Self::EndHelperEnded),
    /// [`EndConnectionLost`](Self::EndConnectionLost),
    /// [`EndLogFailed`](Self::EndLogFailed) and
    /// [`EndWindowCouldNotShow`](Self::EndWindowCouldNotShow) are called where no
    /// session became active: this and the next three.
    SpentHelperLeft,
    SpentConnectionLost,
    SpentLogFailed,
    SpentWindowCouldNotShow,

    // Why there was no invite, and an end that took too long.
    RelayRefusedAccess,
    /// The reason is a sentence of its own below it.
    RelayNotReached,
    /// The folder and what the system said are on rows of their own.
    StartAuditDir,
    /// What the system said is on a row of its own.
    StartRunner,
    StartRandomness,
    NotClosedInTime,
    /// Below an end screen once the app has failed, in addition to why the host
    /// ended.
    NoOtherInvite,

    // After "Show log folder".
    /// Followed by two rows: the folder and what the system said.
    FolderNotShown,
    /// Below a disabled "Show log folder", and followed by the folder.
    FolderNotOpenedElevated,
    /// Beside the path of the folder. For a moment after a press it says
    /// [`Copied`](Self::Copied).
    CopyPath,

    // Set up command line.
    SetUpCommandLine,
    /// Why the button is disabled.
    CommandLineNotShipped,
    /// The path is on a row of its own, as after the next one.
    CommandLineCopyFrom,
    CommandLineCopyTo,
    CommandLineReplaces,
    /// Windows only.
    CommandLineChangesPath,
    /// macOS and Linux only.
    CommandLineChangesNoFiles,
    SetUp,
    /// What is left to do is in one of the next three.
    CommandLineDone,
    /// Windows.
    CommandLineOpenTerminal,
    /// macOS. The line is on a row of its own.
    CommandLineAddLineMac,
    /// Linux. The line is on a row of its own.
    CommandLineAddLineLinux,
    CopyLine,
    /// What the system said is on a row of its own.
    CommandLineFailed,
    RemoveCommandLine,
    /// The path is on a row of its own.
    CommandLineOtherContent,
    /// The answer to [`CommandLineOtherContent`](Self::CommandLineOtherContent).
    Remove,
    CommandLineRemoved,
    /// What the system said is on a row of its own.
    CommandLineNotRemoved,

    // The helper's side: each row of the two tables under "Sentences" in
    // docs/superpowers/specs/2027-01-01-reachshell-helper-side-of-the-app-design.md
    // and nothing else. A sentence that those tables do not have belongs above this
    // line.
    @from_the_design_of_the_helpers_side

    // Giving help: the card on Start.
    /// The heading of the card and its button.
    GiveHelp,
    GiveHelpAbout,
    /// Why the button is disabled.
    GiveHelpElevated,
    NoRelayYet,

    // The list of running sessions on Start.
    SessionsHeading,
    SessionWaits,
    SessionConnected,
    SessionSilent,
    SessionElevated,
    SessionBeingEnded,
    ShowSession,
    MoreSessions,

    // The helper's relay.
    YourRelay,
    YourRelayAbout,
    RelayAddress,
    AccessToken,
    AccessTokenFrom,
    AccessTokenStored,
    HaveSetupText,

    // What is wrong with what was entered there.
    RelayNotAnAddress,
    RelayNeedsToken,
    NotAnAccessToken,
    /// Names the button [`HaveSetupText`](Self::HaveSetupText).
    RelayIsASetupText,
    RelayIsAnInvite,

    // The check of the relay, and storing it.
    CheckingRelay,
    CheckTokenRefused,
    /// This and the next two are for a helper, whom nobody is helping. A host person
    /// reads [`TroubleNotARelay`](Self::TroubleNotARelay),
    /// [`TroubleCertificateNotTrusted`](Self::TroubleCertificateNotTrusted) and
    /// [`TroubleNoAnswer`](Self::TroubleNoAnswer).
    CheckNotARelay,
    CheckCertificateNotTrusted,
    CheckNoAnswer,
    NothingStored,
    TryAgain,
    StoreAnyway,
    StoreAnywayAbout,
    /// What the system said is on a row of its own.
    RelayNotStored,

    // Preparing a session.
    PrepareHeading,
    RelayWasChecked,
    RelayNotChecked,
    PrepareSendSetup,
    CopySetupText,
    CopySetupTextAbout,
    PreparePasteInvite,
    InviteFieldHint,
    WhoYouHelp,
    /// The name stands beside it.
    SessionWillBeCalled,
    YourName,
    /// The label stands beside it.
    OtherPersonSees,
    Connect,
    ChangeRelay,
    /// macOS only.
    MoveToApplications,

    // What is wrong with a pasted invite.
    InviteNotOne,
    InviteASetupText,
    InviteDamaged,
    InviteNewer,
    InviteTooLong,
    InviteBadRelay,

    // Connecting to the host.
    ConnectingToHost,
    ConnectCancelled,
    /// The reason is on a row of its own.
    ConnectFailed,
    ConnectOtherVersion,
    ConnectNoReason,
    /// Names the field [`WhoYouHelp`](Self::WhoYouHelp).
    ConnectNameInUse,

    // The verification code.
    TellCode,
    TellCodeHow,
    CodeTimeLeft,
    HideCode,
    ShowCode,

    // The work view: its bar and the sentence for the agent.
    /// `name` is a checked session name.
    ConnectedSession,
    GiveAgentSentence,
    CopySentence,
    AgentRunsHere,
    NoAgentSentence,
    /// What the helper's agent is told. `name` is a checked session name, `program` a
    /// checked path.
    ForAgent,
    /// Follows [`ForAgent`](Self::ForAgent) on macOS and Linux. `directory` is a checked
    /// path.
    ForAgentRuntimeDir,

    // The work view: its rows and its log.
    NothingDoneYet,
    OutputWhenEnded,
    ErrorOutput,
    FileToOtherComputer,
    FileFromOtherComputer,
    FileTransferred,
    AgentAskedInfo,
    ReadingLog,
    LogNotFound,
    LogNotClear,
    LogDamaged,
    LogIsOverview,
    RestOfCommandNotShown,
    CommandsNotShown,
    LogLacksOutput,

    // Ending a session.
    /// Of the session in view; [`SessionBeingEnded`](Self::SessionBeingEnded) is its
    /// state in the list.
    HelpBeingEnded,
    SessionNotEnded,
    SessionOfOtherVersion,

    // Why a session of the helper ended.
    HelpEndedThere,
    HelpEndedConnectionLost,
    HelpEndedHere,
    HelpEndedLogFailed,
    /// The reason is on a row of its own.
    HelpEndedWithReason,
    HelpEndedUnknown,
    HelpEndedNoApproval,
    NewSession,
    /// On the end screen of a host.
    BackToStart,

    // The question at closing the window.
    ClosingHeading,
    ClosingAbout,
    ClosingHeadingSeveral,
    EndAndClose,
    LetGoOnAndClose,
}

impl Text {
    /// The words, with the names of what is still to be filled in.
    #[must_use]
    pub fn in_language(self, language: Language) -> &'static str {
        match language {
            Language::En => en::en(self),
            Language::De => de::de(self),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use reach_host::Trouble;
    use reach_proto::transfer::Failure;

    use super::*;

    /// The names a sentence has to fill in.
    fn names(sentence: &str) -> BTreeSet<&str> {
        sentence
            .split('{')
            .skip(1)
            .map(|part| part.split_once('}').expect("a brace that closes").0)
            .collect()
    }

    #[test]
    fn every_sentence_is_there_in_both_languages() {
        assert!(!Text::ALL.is_empty());
        for text in Text::ALL {
            for language in [Language::En, Language::De] {
                let sentence = text.in_language(language);
                assert!(!sentence.trim().is_empty(), "{text:?} {language:?}");
                assert_eq!(sentence, sentence.trim(), "{text:?} {language:?}");
            }
        }
    }

    #[test]
    fn both_languages_fill_in_the_same_names() {
        for text in Text::ALL {
            assert_eq!(
                names(text.in_language(Language::En)),
                names(text.in_language(Language::De)),
                "{text:?}"
            );
        }
    }

    /// The rows of each table under "Sentences" in the design of the helper's side:
    /// the English and the German.
    fn tables_of_the_design() -> Vec<Vec<(&'static str, &'static str)>> {
        const DESIGN: &str = include_str!(
            "../../../docs/superpowers/specs/2027-01-01-reachshell-helper-side-of-the-app-design.md"
        );
        let mut tables = Vec::new();
        let lines = DESIGN.lines().skip_while(|line| *line != "## Sentences");
        for line in lines.skip(1).take_while(|line| !line.starts_with("## ")) {
            if line == "| Where | English | German |" {
                tables.push(Vec::new());
            } else if line.starts_with('|') && line != "|---|---|---|" {
                let cells = line.strip_prefix("| ").and_then(|l| l.strip_suffix(" |"));
                let cells: Vec<_> = cells.expect("a row").split(" | ").collect();
                let [_, english, german] = cells[..] else {
                    panic!("not three cells: {line}");
                };
                tables
                    .last_mut()
                    .expect("a heading")
                    .push((english, german));
            }
        }
        tables
    }

    #[test]
    fn every_approved_sentence_of_the_helpers_side_is_there_word_for_word() {
        let tables = tables_of_the_design();
        let lengths: Vec<_> = tables.iter().map(Vec::len).collect();
        assert_eq!(lengths, [86, 19], "a table has moved or changed");
        let rows = tables.concat();
        let words = |text: &Text| {
            (
                text.in_language(Language::En),
                text.in_language(Language::De),
            )
        };
        for row in &rows {
            assert!(
                Text::ALL.iter().any(|text| words(text) == *row),
                "no sentence has exactly the words of the row {row:?}"
            );
        }
        for text in Text::FROM_THE_DESIGN {
            let words = words(text);
            assert!(
                rows.contains(&words),
                "{text:?} has the words of no row: {words:?}"
            );
        }
    }

    #[test]
    fn german_calls_the_relay_relay() {
        for text in Text::ALL {
            let sentence = text.in_language(Language::De);
            assert!(!sentence.contains("Vermittlungsserver"), "{text:?}");
        }
    }

    #[test]
    fn few_sentences_are_the_same_in_both() {
        // The last two are the heads of a command: a number, and a shell if one is
        // known.
        const SAME: &[&str] = &[
            "Relay",
            "OK",
            "EN",
            "DE",
            "Version",
            "reachshell",
            "#{n} · {shell}",
            "#{n}",
        ];
        for text in Text::ALL {
            let english = text.in_language(Language::En);
            if english == text.in_language(Language::De) {
                assert!(SAME.contains(&english), "{text:?}: {english}");
            }
        }
    }

    #[test]
    fn the_warning_has_its_second_half() {
        let warning = |language| Text::Warning.in_language(language);
        assert!(warning(Language::En).contains("and asked for this help yourself"));
        assert!(warning(Language::De).contains("und selbst um diese Hilfe gebeten hast"));
    }

    /// The match does not compile while a kind of trouble has no sentence.
    #[test]
    fn every_trouble_has_a_sentence_of_its_own() {
        let sentence = |trouble| match trouble {
            Trouble::NameNotFound => Text::TroubleNameNotFound,
            Trouble::CertificateNotTrusted => Text::TroubleCertificateNotTrusted,
            Trouble::NotARelay => Text::TroubleNotARelay,
            Trouble::NoConnection => Text::TroubleNoConnection,
            Trouble::NoAnswer => Text::TroubleNoAnswer,
            Trouble::TooManyConnections => Text::TroubleTooManyConnections,
            Trouble::Other => Text::TroubleOther,
        };
        for language in [Language::En, Language::De] {
            for trouble in [Trouble::NameNotFound, Trouble::NoConnection] {
                let words = sentence(trouble).in_language(language);
                assert!(words.contains("offline"), "{words}");
            }
        }
    }

    /// Whether a sentence has one of these words, in either case.
    fn has_one_of<'a>(sentence: &str, words: &[&'a str]) -> Option<&'a str> {
        let sentence = sentence.to_lowercase();
        words.iter().copied().find(|word| sentence.contains(word))
    }

    #[test]
    fn a_certificate_that_is_not_trusted_has_its_causes_and_no_way_around() {
        const WAYS_AROUND: &[&str] = &[
            "ignor",
            "install",
            "ws://",
            "http://",
            "anyway",
            "accept",
            "all the same",
            "warning",
            "trotzdem",
            "akzeptier",
            "annehmen",
            "warnung",
        ];
        for (language, clock, someone_else) in [
            (
                Language::En,
                "clock of this computer",
                "something else is answering",
            ),
            (
                Language::De,
                "Uhr dieses Computers",
                "etwas anderes antwortet",
            ),
        ] {
            let sentence = Text::TroubleCertificateNotTrusted.in_language(language);
            assert!(sentence.contains(clock), "{sentence}");
            assert!(sentence.contains(someone_else), "{sentence}");
            assert_eq!(has_one_of(sentence, WAYS_AROUND), None, "{sentence}");
        }
    }

    #[test]
    fn a_relay_that_does_not_answer_is_not_blamed_on_this_computer() {
        const THIS_SIDE: &[&str] = &[
            "offline", "network", "internet", "computer", "your ", "netz", "dein",
        ];
        for language in [Language::En, Language::De] {
            let sentence = Text::TroubleNoAnswer.in_language(language);
            assert_eq!(has_one_of(sentence, THIS_SIDE), None, "{sentence}");
        }
    }

    #[test]
    fn a_heading_has_no_full_stop() {
        for heading in [
            Text::SetupHeading,
            Text::StartHeading,
            Text::InviteHeading,
            Text::ApprovalHeading,
            Text::EndedHeading,
            Text::NoSessionHeading,
            Text::NotClosedHeading,
        ] {
            for language in [Language::En, Language::De] {
                let words = heading.in_language(language);
                assert!(!words.ends_with('.'), "{words}");
            }
        }
    }

    #[test]
    fn an_end_without_a_session_does_not_speak_of_one_that_was() {
        let both = |text: Text| [Language::En, Language::De].map(|l| text.in_language(l));
        assert_eq!(
            both(Text::NoSessionHeading),
            ["No session took place", "Es gab keine Sitzung"]
        );
        assert_eq!(
            both(Text::NobodyHadAccess),
            [
                "Nobody had access to this computer.",
                "Niemand hatte Zugriff auf diesen Computer."
            ]
        );
    }

    /// A command can have left a program or an account behind (threat 12).
    #[test]
    fn the_end_speaks_only_of_the_access_through_reachshell() {
        let access = |language| Text::NobodyHasAccess.in_language(language);
        assert_eq!(
            access(Language::En),
            "Nobody has access to this computer through reachshell any more."
        );
        assert_eq!(
            access(Language::De),
            "Über reachshell hat niemand mehr Zugriff auf diesen Computer."
        );
    }

    #[test]
    fn a_failed_transfer_has_the_words_of_the_core() {
        for failure in Failure::ALL {
            let (text, why) = match failure {
                Failure::Exists => (Text::FailedExists, failure.line()),
                Failure::NotFound => (Text::FailedNotFound, failure.line()),
                Failure::NotAFile => (Text::FailedNotAFile, failure.line()),
                Failure::IsADirectory => (Text::FailedIsADirectory, failure.line()),
                Failure::TooLarge => (Text::FailedTooLarge, failure.line()),
                Failure::NoParent => (Text::FailedNoParent, failure.line()),
                Failure::Denied => (Text::FailedDenied, failure.line()),
                Failure::NoSpace => (Text::FailedNoSpace, failure.line()),
                Failure::Mismatch => (
                    Text::FailedMismatch,
                    "it was cut short, or the content is not what was announced",
                ),
                Failure::Overrun => (Text::FailedOverrun, failure.line()),
                Failure::Stalled => (Text::FailedStalled, failure.line()),
                Failure::Io => (Text::FailedIo, failure.line()),
            };
            assert_eq!(text.in_language(Language::En), format!("failed: {why}"));
        }
    }

    #[test]
    fn the_first_language_follows_the_system_tag() {
        for tag in ["de", "de-AT", "DE_de", "de_DE.UTF-8"] {
            assert_eq!(Language::from_tag(tag), Language::De, "{tag}");
        }
        // `den` is a language of its own.
        for tag in ["en", "en-DE", "fr", "den", "C", ""] {
            assert_eq!(Language::from_tag(tag), Language::En, "{tag}");
        }
    }

    #[test]
    fn a_stored_language_is_read_strictly() {
        for language in [Language::En, Language::De] {
            let code = language.code();
            assert_eq!(Language::parse(code), Some(language));
            assert_eq!(Language::parse(&format!("{code}\n")), Some(language));
        }
        for file in ["", "\n", "DE", "de ", " de", "de\n\n", "de\r\n", "de-AT"] {
            assert_eq!(Language::parse(file), None, "{file:?}");
        }
    }
}
