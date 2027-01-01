//! The English sentences.

use super::Text;

/// One arm for each sentence and none for the rest, so that a new one does not
/// compile before it has its words here.
// The first is for a wildcard that hides several sentences, the second for one.
#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub(super) fn en(text: Text) -> &'static str {
    match text {
        // The titles of the window.
        Text::Title => "reachshell",
        Text::TitleRequest => "reachshell · someone wants to connect",
        Text::TitleSession => "reachshell · session active",

        // On every screen.
        Text::LanguageEn => "EN",
        Text::LanguageDe => "DE",
        Text::AlreadyOpen => "reachshell is already open.",

        // Setup.
        Text::SetupHeading => "Setup",
        Text::SetupIntro => {
            "The person who wants to help you has sent you a setup text. Paste it here. This is \
             needed only once."
        }
        Text::SetupFieldHint => "Paste the setup text here (it starts with rss1.)",
        Text::PasteFromClipboard => "Paste from clipboard",
        Text::Continue => "Continue",
        Text::SetupNote => {
            "The text tells this program which relay the connection goes through. It does not \
             yet let anyone onto this computer."
        }

        // What is wrong with a pasted setup text.
        Text::SetupAnInvite => {
            "This is an invite, not a setup text. Ask the person helping you for the setup text. \
             It starts with rss1."
        }
        Text::SetupNotOne => "This is not a setup text. A setup text starts with rss1.",
        Text::SetupDamaged => "The setup text is damaged. Copy the whole text and paste it again.",
        Text::SetupNewer => {
            "This setup text was made by a newer version of reachshell. Get the current version \
             of this program."
        }
        Text::SetupTooLong => "This text is too long to be a setup text.",
        Text::SetupBadRelay => {
            "The setup text names a relay address this program does not accept. Ask the person \
             helping you for a new one."
        }

        // Why a file with a setup text is not used.
        Text::SettingNotYours => {
            "This file belongs to another user of this computer and is not used. Paste your setup \
             text again."
        }
        Text::SettingOpenToOthers => {
            "Other users of this computer have access to this file, so it is not used. Paste your \
             setup text again."
        }
        Text::SettingUtf16 => {
            "This file is saved as UTF-16. Save it as UTF-8, or make it with \"reachshell \
             setup-text --output\"."
        }
        Text::SettingNotText => "This file is not a text file.",
        Text::SettingNotAFile => "This is a link or a folder, not a file, and is not used.",
        Text::SettingNotRead => "This file could not be read. Here is the reason:",
        Text::SetupNotStored => "The setup text could not be stored. Here is the reason:",
        Text::SetupNotForgotten => {
            "The setup text could not be removed completely. Here is the reason:"
        }
        Text::DiskIsLate => "The disk has not answered yet. You can go on here as soon as it does.",

        // The settings file beside the program.
        Text::BesideUnusable => "The settings file beside the program cannot be used:",
        Text::BesideCanBeRead => {
            "Others can read the settings file beside the program, and an access token that is in \
             it."
        }
        Text::BesideCanBeChanged => {
            "Others can change the settings file beside the program, and with it the relay."
        }

        // Settings, and the relay on Start.
        Text::FramesNotWatched => {
            "On this system the program cannot tell whether its window is still being drawn. If \
             it hangs, a session is not ended by itself."
        }
        Text::Relay => "Relay",
        Text::WithToken => "with access token",
        Text::WithoutToken => "without access token",
        Text::FromSetupText => "from your setup text",
        Text::FromBesideProgram => "from the file beside the program",
        Text::Back => "Back",
        Text::ReplaceSetup => "Replace setup text",
        Text::Forget => "Forget",
        Text::AuditLogs => "Audit logs",
        Text::Version => "Version",

        // Start.
        Text::StartHeading => "What would you like to do?",
        Text::GetHelp => "Get help",
        Text::GetHelpAbout => {
            "Someone you know will be able to run commands on this computer with their AI agent. \
             You see everything and can disconnect at any time."
        }
        Text::RunningAsUser => "Running without administrator rights",
        Text::RunningAsAdministrator => "Running with administrator rights",
        Text::Settings => "Settings",
        Text::RestartAsAdministrator => "Restart as administrator",
        Text::RestartFailed => "This program could not be restarted as administrator.",

        // Before the invite.
        Text::Starting => "Starting …",
        Text::Cancel => "Cancel",
        Text::ConnectingToRelay => "Connecting to the relay",
        Text::StillTrying => "Still trying",

        // Why the relay cannot be used.
        Text::TroubleNameNotFound => {
            "The address of the relay was not found. This computer may be offline. If it is \
             online, the address may be wrong."
        }
        Text::TroubleCertificateNotTrusted => {
            "The relay's certificate is not trusted, so no connection is made. The clock of this \
             computer may be wrong, or something else is answering in the relay's place. Check \
             the date and the time. If they are right, tell the person helping you."
        }
        Text::TroubleNotARelay => {
            "Something answered at the address of the relay, but not as a relay does. The \
             address may be wrong. Ask the person helping you."
        }
        Text::TroubleNoConnection => {
            "There is no connection to the relay. This computer may be offline, or the relay may \
             be busy or not running."
        }
        Text::TroubleNoAnswer => {
            "The relay is not answering. If this stays so, ask the person helping you whether \
             its address is right."
        }
        Text::TroubleTooManyConnections => "The relay has too many connections at the moment.",
        Text::TroubleOther => "The relay cannot be used at the moment.",
        Text::RelayConflict => "The relay still has another connection for this invite.",
        Text::RelayClosed => "No further connections can be made.",

        // The invite.
        Text::Warning => {
            "Only continue if you know the person helping you and asked for this help yourself."
        }
        Text::WarningAbout => {
            "Whoever gets this invite and is approved by you can run commands and transfer files \
             on this computer."
        }
        Text::InviteHeading => "Your invite",
        Text::CopyInvite => "Copy invite",
        Text::Copied => "Copied",
        Text::InviteValid => "Valid for another {time} minutes · works once",
        Text::InviteWhatToDo => {
            "Send the invite to the person helping you. Then wait here until they connect."
        }
        Text::WaitingForHelper => "Waiting for the helper …",

        // Files of earlier commands: on the invite screen and in the live view.
        Text::LeftoversRemain => {
            "Some files of earlier commands could not be removed. Below are their folder, the \
             first of them and the reason:"
        }
        Text::CleanUpUnavailable => {
            "Files of earlier commands are not cleared away, because the file system cannot lock \
             files:"
        }

        // The approval.
        Text::ApprovalHeading => "Someone wants to connect",
        Text::CallsThemselves => "Calls themselves",
        Text::NotVerified => "not verified",
        Text::DeviceFingerprint => "Device fingerprint",
        Text::RightsOfProgram => "Rights of this program",
        Text::UserRights => "normal user rights",
        Text::NotAnAdministrator => "not an administrator",
        Text::AdministratorRights => {
            "administrator rights: the helper can change anything on this computer"
        }
        Text::AiNotice => "What this computer outputs goes to the AI service your helper uses.",
        Text::AskForCode => "Ask your helper for their six-digit code and type it here.",
        Text::ClickTheBoxes => "Click the boxes, then type the code.",
        Text::WrongCodeNote => "A wrong code refuses the connection and uses up the invite.",
        Text::TimeToAnswer => "{time} minutes left to answer",
        Text::Deny => "Deny",
        Text::AllowConnection => "Allow connection",

        // The bar of the live view, and what stands below the view.
        Text::ConnectedTo => "Connected to",
        Text::ConnectedFor => "for {time}",
        Text::OneCommand => "1 command",
        Text::Commands => "{n} commands",
        Text::OneFile => "1 file",
        Text::Files => "{n} files",
        Text::Disconnect => "Disconnect",
        Text::Disconnecting => "Disconnecting …",
        Text::RecordedInLog => {
            "Every command and every file transfer is recorded in a log on this computer."
        }
        Text::ShowLogFolder => "Show log folder",
        Text::NewActivity => "New activity below",
        Text::OutputAbove => "New output above, from command #{n}",
        Text::RowsOfSession => "What happens in this session",

        // Rows of the live view: commands.
        Text::CommandHead => "#{n} · {shell}",
        Text::LongCommandAhead => {
            "The next command is unusually long (bytes: {bytes}, lines: {lines}). Read it to the \
             end."
        }
        Text::LongCommandBehind => {
            "That was the end of command #{n} (bytes: {bytes}, lines: {lines})."
        }
        Text::CommandRunning => "running for {n} s …",
        Text::CommandEnded => "ended with code {code} · {time}",
        Text::CommandTimedOut => "stopped because it took too long",
        Text::CommandStopped => "stopped",
        Text::OutputNotShown => "the rest of its output is not shown here",
        Text::OutputHidden => "further bytes of output that are not shown: {n}",
        Text::OutputMissing => {
            "bytes of output missing above, because this window could not keep up: {n}"
        }
        Text::EarlierNotShown => {
            "Earlier entries that are no longer shown here: {n}. The log has them."
        }

        // Rows of the live view: transfers and information.
        Text::FileToThisComputer => "#{n} · File to this computer ({size})",
        Text::FileToThisComputerMayReplace => {
            "#{n} · File to this computer ({size}), may replace a file that is there"
        }
        Text::FileFromThisComputer => "#{n} · File from this computer",
        Text::FileWritten => "written",
        Text::FileReplaced => "replaced the file that was there",
        Text::FileSent => "sent {size}",
        Text::FailedExists => "failed: a file is already there",
        Text::FailedNotFound => "failed: no such file",
        Text::FailedNotAFile => "failed: not a regular file",
        Text::FailedIsADirectory => "failed: a directory is there",
        Text::FailedTooLarge => "failed: the file is larger than 512 MiB",
        Text::FailedNoParent => "failed: the directory above does not exist",
        Text::FailedDenied => "failed: no permission",
        Text::FailedNoSpace => "failed: no space left",
        Text::FailedMismatch => {
            "failed: it was cut short, or the content is not what was announced"
        }
        Text::FailedOverrun => "failed: more was sent than was acknowledged",
        Text::FailedStalled => "failed: nothing moved for 60 seconds",
        Text::FailedIo => "failed: the file could not be read or written",
        Text::FileMayHaveLeft => "Some or all of its content may have left this computer.",
        Text::FileEndNotSaid => {
            "The session was over before the end of this transfer was reported."
        }
        Text::InfoAsked => "The helper asked what kind of computer this is.",

        // The end.
        Text::EndingTheSession => {
            "Ending the session … Everything the helper started is being stopped."
        }
        Text::EndedHeading => "The session has ended",
        Text::NobodyHasAccess => "Nobody has access to this computer through reachshell any more.",
        Text::NoSessionHeading => "No session took place",
        Text::NobodyHadAccess => "Nobody had access to this computer.",
        Text::NotClosedHeading => "Closing took too long",
        Text::SummaryHelper => "Helper",
        Text::SummaryDuration => "Duration",
        Text::UnderOneMinute => "less than a minute",
        Text::OneMinute => "1 minute",
        Text::Minutes => "{n} minutes",
        Text::SummaryCommands => "Commands",
        Text::CommandsStopped => "{n}, {stopped} of them stopped",
        Text::SummaryFiles => "Files",
        Text::FilesSentAndReceived => "{sent} sent from this computer, {received} received",
        Text::FilesBrokenOff => {
            "Broken off while being sent: {n}. Some or all of their content may have left this \
             computer."
        }
        Text::SummaryLog => "Log",
        Text::Close => "Close",
        Text::NewInvite => "New invite",

        // Why a session ended.
        Text::EndYouDisconnected => "You disconnected.",
        Text::EndDisconnectedHere => "The connection was ended on this computer.",
        Text::EndHelperEnded => "The helper ended the session.",
        Text::EndConnectionLost => "The connection to the helper was lost.",
        Text::EndHelperStalled => "The helper stopped responding.",
        Text::EndTooManyRefusals => {
            "The session ended because too many of the helper's commands were refused."
        }
        Text::EndNoLog => "The session did not begin because its log could not be made.",
        Text::EndLogFailed => "The session has ended. Its log could not be completed.",
        Text::EndWindowCouldNotShow => {
            "The session ended because this window could no longer show what happens."
        }
        Text::EndProgramError => "The reason is an error in this program.",

        // Why there was no session.
        Text::SpentYouRefused => "You refused the connection. The invite cannot be used again.",
        Text::SpentYouDisconnected => "You disconnected. The invite cannot be used again.",
        Text::SpentNotAnswered => {
            "The request was not answered in time. The invite cannot be used again."
        }
        Text::SpentRefused => "The connection was refused. The invite cannot be used again.",
        Text::SpentWrongCode => {
            "The code did not match. The connection was refused and the invite cannot be used \
             again."
        }
        Text::SpentTooManyFailures => {
            "Too many failed attempts to connect. The invite cannot be used again."
        }
        Text::SpentExpired => "The invite has expired. Nobody connected.",
        Text::SpentHelperLeft => {
            "The helper left before a session began. The invite cannot be used again."
        }
        Text::SpentConnectionLost => {
            "The connection to the helper was lost before a session began. The invite cannot be \
             used again."
        }
        Text::SpentLogFailed => "No session began, and the log could not be completed.",
        Text::SpentWindowCouldNotShow => {
            "No session began because this window could no longer show what happens."
        }

        // Why there was no invite, and an end that took too long.
        Text::RelayRefusedAccess => {
            "The relay did not accept this program. Ask the person helping you for a new setup \
             text."
        }
        Text::RelayNotReached => "The connection to the relay could not be made.",
        Text::StartAuditDir => "The folder for the log cannot be used.",
        Text::StartRunner => "The folder for the helper's commands cannot be used.",
        Text::StartRandomness => "This computer gave no random numbers, so no invite can be made.",
        Text::NotClosedInTime => {
            "This program did not finish closing in time. Check that nothing the helper started \
             is still running."
        }
        Text::NoOtherInvite => {
            "This program has had an error and cannot create another invite. Close it and open it \
             again."
        }

        // After "Show log folder".
        Text::FolderNotShown => "The folder could not be shown. Here are its place and the reason:",
        Text::FolderNotOpenedElevated => {
            "This program runs with administrator rights, so it does not open the folder. You find it \
             here:"
        }
        Text::CopyPath => "Copy path",

        // Set up command line.
        Text::SetUpCommandLine => "Set up command line",
        Text::CommandLineNotShipped => {
            "The command-line program is not beside this program. Unpack the whole download and \
             start this program from there."
        }
        Text::CommandLineCopyFrom => "This file is copied:",
        Text::CommandLineCopyTo => "The copy is written here:",
        Text::CommandLineReplaces => {
            "There is already something with this name. If it is a file, it will be replaced."
        }
        Text::CommandLineChangesPath => {
            "The folder of the copy is added at the end of your search path, so that a terminal \
             finds reachshell. Administrator rights are not needed."
        }
        Text::CommandLineChangesNoFiles => "No other file is changed.",
        Text::SetUp => "Set up",
        Text::CommandLineDone => "The command-line program has been copied.",
        Text::CommandLineOpenTerminal => "Open a new terminal and type reachshell.",
        Text::CommandLineAddLineMac => {
            "One step is left, unless you have done it before: add this line to the file \
             ~/.zprofile. Then open a new terminal and type reachshell."
        }
        Text::CommandLineAddLineLinux => {
            "Sign out and in again, open a terminal and type reachshell. If it is not found, add \
             this line to the start file of your shell:"
        }
        Text::CopyLine => "Copy",
        Text::CommandLineFailed => {
            "The command-line program could not be set up. One reason can be that reachshell is \
             running in a terminal: end it there and try again."
        }
        Text::RemoveCommandLine => "Remove command line",
        Text::CommandLineOtherContent => {
            "This file is not the one that came with this program. Something else may have put \
             it there. Remove it all the same?"
        }
        Text::Remove => "Remove",
        Text::CommandLineRemoved => "The command-line program has been removed.",
        Text::CommandLineNotRemoved => {
            "The command-line program could not be removed. One reason can be that reachshell is \
             running in a terminal: end it there and try again."
        }
    }
}
