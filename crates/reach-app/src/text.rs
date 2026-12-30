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
/// cannot miss a sentence.
macro_rules! texts {
    ($($(#[$doc:meta])* $name:ident,)+) => {
        /// One sentence, label or title of the app. Its words are in `text/en.rs`
        /// and `text/de.rs`; a name in braces there is filled in by
        /// [`fill`](crate::fill).
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum Text {
            $($(#[$doc])* $name,)+
        }

        impl Text {
            /// Every one there is.
            pub const ALL: &[Self] = &[$(Self::$name),+];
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
    /// One for each [`Trouble`](reach_host::Trouble).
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

    // Rows of the live view: commands.
    CommandHead,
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
    InfoAsked,

    // The end.
    EndingTheSession,
    EndedHeading,
    NobodyHasAccess,
    SummaryHelper,
    SummaryDuration,
    UnderOneMinute,
    OneMinute,
    Minutes,
    SummaryCommands,
    CommandsStopped,
    SummaryFiles,
    FilesSentAndReceived,
    /// The path of the audit log stands beside it.
    SummaryLog,
    Close,
    NewInvite,

    // Why a session ended.
    EndYouDisconnected,
    EndHelperEnded,
    EndConnectionLost,
    EndHelperStalled,
    EndTooManyRefusals,
    /// What the system said is on a row of its own.
    EndNoLog,
    EndLogFailed,
    EndWindowCouldNotShow,

    // Why an invite was spent without a session.
    SpentYouRefused,
    SpentYouDisconnected,
    SpentNotAnswered,
    /// For a cause nobody here is known to have given.
    SpentRefused,
    SpentWrongCode,
    SpentTooManyFailures,
    SpentExpired,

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
    CommandLineDone,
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

    #[test]
    fn german_calls_the_relay_relay() {
        for text in Text::ALL {
            let sentence = text.in_language(Language::De);
            assert!(!sentence.contains("Vermittlungsserver"), "{text:?}");
        }
    }

    #[test]
    fn few_sentences_are_the_same_in_both() {
        // The last one is the head of a command: a number and a shell.
        const SAME: &[&str] = &["Relay", "OK", "EN", "DE", "reachshell", "#{n} · {shell}"];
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
        let offline = |trouble, language| {
            let words = sentence(trouble).in_language(language);
            words.contains("offline")
        };
        for language in [Language::En, Language::De] {
            assert!(offline(Trouble::NameNotFound, language));
            assert!(offline(Trouble::NoConnection, language));
            // The person's own network is not what is wrong there.
            assert!(!offline(Trouble::NoAnswer, language));
        }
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
