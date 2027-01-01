//! The German sentences. They say *du*, call the relay *Relay*, the invite
//! *Einladung*, the setup text *Einrichtungs-Text*, the helper *Helfer*, the
//! session *Sitzung*, the audit log *Protokoll* and the device fingerprint
//! *Geräte-Kennung*.

use super::Text;

/// One arm for each sentence and none for the rest, so that a new one does not
/// compile before it has its words here.
// The first is for a wildcard that hides several sentences, the second for one.
#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub(super) fn de(text: Text) -> &'static str {
    match text {
        // The titles of the window.
        Text::Title => "reachshell",
        Text::TitleRequest => "reachshell · jemand möchte sich verbinden",
        Text::TitleSession => "reachshell · Sitzung aktiv",

        // On every screen.
        Text::LanguageEn => "EN",
        Text::LanguageDe => "DE",
        Text::AlreadyOpen => "reachshell ist bereits geöffnet.",

        // Setup.
        Text::SetupHeading => "Einrichtung",
        Text::SetupIntro => {
            "Die Person, die dir helfen will, hat dir einen Einrichtungs-Text geschickt. Füge \
             ihn hier ein. Das ist nur einmal nötig."
        }
        Text::SetupFieldHint => "Einrichtungs-Text hier einfügen (beginnt mit rss1.)",
        Text::PasteFromClipboard => "Aus Zwischenablage einfügen",
        Text::Continue => "Weiter",
        Text::SetupNote => {
            "Der Text sagt dem Programm, über welches Relay die Verbindung läuft. Er erlaubt \
             noch niemandem den Zugriff auf diesen Computer."
        }

        // What is wrong with a pasted setup text.
        Text::SetupAnInvite => {
            "Das ist eine Einladung, kein Einrichtungs-Text. Frage die Person, die dir hilft, \
             nach dem Einrichtungs-Text. Er beginnt mit rss1."
        }
        Text::SetupNotOne => {
            "Das ist kein Einrichtungs-Text. Ein Einrichtungs-Text beginnt mit rss1."
        }
        Text::SetupDamaged => {
            "Der Einrichtungs-Text ist beschädigt. Kopiere den ganzen Text und füge ihn noch \
             einmal ein."
        }
        Text::SetupNewer => {
            "Dieser Einrichtungs-Text wurde mit einer neueren Version von reachshell erstellt. \
             Besorge dir die aktuelle Version dieses Programms."
        }
        Text::SetupTooLong => "Dieser Text ist zu lang für einen Einrichtungs-Text.",
        Text::SetupBadRelay => {
            "Der Einrichtungs-Text nennt eine Relay-Adresse, die dieses Programm nicht annimmt. \
             Frage die Person, die dir hilft, nach einem neuen."
        }

        // Why a file with a setup text is not used.
        Text::SettingNotYours => {
            "Diese Datei gehört einem anderen Benutzer dieses Computers und wird nicht verwendet. \
             Füge deinen Einrichtungs-Text noch einmal ein."
        }
        Text::SettingOpenToOthers => {
            "Andere Benutzer dieses Computers haben Zugriff auf diese Datei, deshalb wird sie \
             nicht verwendet. Füge deinen Einrichtungs-Text noch einmal ein."
        }
        Text::SettingUtf16 => {
            "Diese Datei ist als UTF-16 gespeichert. Speichere sie als UTF-8 oder erstelle sie \
             mit „reachshell setup-text --output“."
        }
        Text::SettingNotText => "Diese Datei ist keine Textdatei.",
        Text::SettingNotAFile => {
            "Das ist eine Verknüpfung oder ein Ordner und keine Datei. Sie wird nicht verwendet."
        }
        Text::SettingNotRead => "Diese Datei konnte nicht gelesen werden. Hier ist der Grund:",
        Text::SetupNotStored => {
            "Der Einrichtungs-Text konnte nicht gespeichert werden. Hier ist der Grund:"
        }
        Text::SetupNotForgotten => {
            "Der Einrichtungs-Text konnte nicht vollständig entfernt werden. Hier ist der Grund:"
        }
        Text::DiskIsLate => {
            "Der Datenträger hat noch nicht geantwortet. Sobald er antwortet, geht es hier weiter."
        }

        // The settings file beside the program.
        Text::BesideUnusable => {
            "Die Einstellungsdatei neben dem Programm kann nicht verwendet werden:"
        }
        Text::BesideCanBeRead => {
            "Andere können die Einstellungsdatei neben dem Programm lesen, auch einen \
             Zugangsschlüssel darin."
        }
        Text::BesideCanBeChanged => {
            "Andere können die Einstellungsdatei neben dem Programm ändern und damit das Relay."
        }

        // Settings, and the relay on Start.
        Text::FramesNotWatched => {
            "Auf diesem System kann das Programm nicht erkennen, ob sein Fenster noch gezeichnet \
             wird. Wenn es hängt, wird eine Sitzung nicht von selbst beendet."
        }
        Text::Relay => "Relay",
        Text::WithToken => "mit Zugangsschlüssel",
        Text::WithoutToken => "ohne Zugangsschlüssel",
        Text::FromSetupText => "aus deinem Einrichtungs-Text",
        Text::FromBesideProgram => "aus der Datei neben dem Programm",
        Text::Back => "Zurück",
        Text::ReplaceSetup => "Einrichtungs-Text ersetzen",
        Text::Forget => "Vergessen",
        Text::AuditLogs => "Protokolle",
        Text::Version => "Version",

        // Start.
        Text::StartHeading => "Was möchtest du tun?",
        Text::GetHelp => "Hilfe bekommen",
        Text::GetHelpAbout => {
            "Jemand, den du kennst, soll mit seinem KI-Assistenten auf diesem Computer Befehle \
             ausführen dürfen. Du siehst alles mit und kannst jederzeit trennen."
        }
        Text::RunningAsUser => "Läuft ohne Administratorrechte",
        Text::RunningAsAdministrator => "Läuft mit Administratorrechten",
        Text::Settings => "Einstellungen",
        Text::RestartAsAdministrator => "Als Administrator neu starten",
        Text::RestartFailed => {
            "Dieses Programm konnte nicht als Administrator neu gestartet werden."
        }

        // Before the invite.
        Text::Starting => "Wird gestartet …",
        Text::Cancel => "Abbrechen",
        Text::ConnectingToRelay => "Verbindung zum Relay wird hergestellt:",
        Text::StillTrying => "Weitere Versuche laufen",

        // Why the relay cannot be used.
        Text::TroubleNameNotFound => {
            "Die Adresse des Relays wurde nicht gefunden. Vielleicht ist dieser Computer \
             offline. Wenn er online ist, stimmt vielleicht die Adresse nicht."
        }
        Text::TroubleCertificateNotTrusted => {
            "Dem Zertifikat des Relays wird nicht vertraut, deshalb wird keine Verbindung \
             hergestellt. Vielleicht geht die Uhr dieses Computers falsch, oder etwas anderes \
             antwortet an Stelle des Relays. Prüfe Datum und Uhrzeit. Wenn sie stimmen, sage der \
             Person Bescheid, die dir hilft."
        }
        Text::TroubleNotARelay => {
            "Unter der Adresse des Relays hat etwas geantwortet, aber nicht wie ein Relay. \
             Vielleicht stimmt die Adresse nicht. Frage die Person, die dir hilft."
        }
        Text::TroubleNoConnection => {
            "Es gibt keine Verbindung zum Relay. Vielleicht ist dieser Computer offline, oder \
             das Relay ist überlastet oder läuft nicht."
        }
        Text::TroubleNoAnswer => {
            "Das Relay antwortet nicht. Wenn das so bleibt, frage die Person, die dir hilft, ob \
             die Adresse stimmt."
        }
        Text::TroubleTooManyConnections => "Das Relay hat im Moment zu viele Verbindungen.",
        Text::TroubleOther => "Das Relay kann im Moment nicht benutzt werden.",
        Text::RelayConflict => "Das Relay hat noch eine andere Verbindung für diese Einladung.",
        Text::RelayClosed => "Es können keine weiteren Verbindungen hergestellt werden.",

        // The invite.
        Text::Warning => {
            "Nur fortfahren, wenn du die Person kennst, die dir hilft, und selbst um diese Hilfe \
             gebeten hast."
        }
        Text::WarningAbout => {
            "Wer diese Einladung bekommt und von dir bestätigt wird, kann auf diesem Computer \
             Befehle ausführen und Dateien übertragen."
        }
        Text::InviteHeading => "Deine Einladung",
        Text::CopyInvite => "Einladung kopieren",
        Text::Copied => "Kopiert",
        Text::InviteValid => "Gültig noch {time} Minuten · nur einmal verwendbar",
        Text::InviteWhatToDo => {
            "Schicke die Einladung an die Person, die dir hilft. Danach wartest du hier, bis sie \
             sich verbindet."
        }
        Text::WaitingForHelper => "Warte auf den Helfer …",

        // Files of earlier commands: on the invite screen and in the live view.
        Text::LeftoversRemain => {
            "Einige Dateien früherer Befehle konnten nicht entfernt werden. Hier stehen ihr \
             Ordner, die erste dieser Dateien und der Grund:"
        }
        Text::CleanUpUnavailable => {
            "Dateien früherer Befehle werden nicht aufgeräumt, weil das Dateisystem keine \
             Dateien sperren kann:"
        }

        // The approval.
        Text::ApprovalHeading => "Jemand möchte sich verbinden",
        Text::CallsThemselves => "Nennt sich",
        Text::NotVerified => "nicht überprüft",
        Text::DeviceFingerprint => "Geräte-Kennung",
        Text::RightsOfProgram => "Rechte dieses Programms",
        Text::UserRights => "normale Benutzerrechte",
        Text::NotAnAdministrator => "kein Administrator",
        Text::AdministratorRights => {
            "Administratorrechte: Der Helfer kann alles auf diesem Computer ändern"
        }
        Text::AiNotice => {
            "Was auf diesem Computer ausgegeben wird, geht an den KI-Dienst, den dein Helfer \
             benutzt."
        }
        Text::AskForCode => {
            "Frage deinen Helfer nach seinem sechsstelligen Code und tippe ihn hier ein."
        }
        Text::ClickTheBoxes => "Klicke in die Felder und tippe dann den Code ein.",
        Text::WrongCodeNote => {
            "Ein falscher Code lehnt die Verbindung ab und verbraucht die Einladung."
        }
        Text::TimeToAnswer => "Noch {time} Minuten Zeit für die Antwort",
        Text::Deny => "Ablehnen",
        Text::AllowConnection => "Verbindung erlauben",

        // The bar of the live view, and what stands below the view.
        Text::ConnectedTo => "Verbunden mit",
        Text::ConnectedFor => "Dauer: {time}",
        Text::OneCommand => "1 Befehl",
        Text::Commands => "{n} Befehle",
        Text::OneFile => "1 Datei",
        Text::Files => "{n} Dateien",
        Text::Disconnect => "Trennen",
        Text::Disconnecting => "Wird getrennt …",
        Text::RecordedInLog => {
            "Jeder Befehl und jede Dateiübertragung wird in einem Protokoll auf diesem Computer \
             festgehalten."
        }
        Text::ShowLogFolder => "Protokoll-Ordner anzeigen",
        Text::NewActivity => "Neues weiter unten",
        Text::OutputAbove => "Neue Ausgabe weiter oben, von Befehl #{n}",
        Text::RowsOfSession => "Was in dieser Sitzung passiert",

        // Rows of the live view: commands.
        Text::CommandHead => "#{n} · {shell}",
        Text::LongCommandAhead => {
            "Der nächste Befehl ist ungewöhnlich lang (Bytes: {bytes}, Zeilen: {lines}). Lies \
             ihn bis zum Ende."
        }
        Text::LongCommandBehind => {
            "Das war das Ende von Befehl #{n} (Bytes: {bytes}, Zeilen: {lines})."
        }
        Text::CommandRunning => "läuft seit {n} s …",
        Text::CommandEnded => "beendet mit Code {code} · {time}",
        Text::CommandTimedOut => "abgebrochen, weil es zu lange gedauert hat",
        Text::CommandStopped => "abgebrochen",
        Text::OutputNotShown => "der Rest der Ausgabe wird hier nicht gezeigt",
        Text::OutputHidden => "weitere Bytes der Ausgabe, die nicht gezeigt werden: {n}",
        Text::OutputMissing => {
            "Bytes der Ausgabe, die oben fehlen, weil dieses Fenster nicht hinterherkam: {n}"
        }
        Text::EarlierNotShown => {
            "Frühere Einträge, die hier nicht mehr gezeigt werden: {n}. Sie stehen im Protokoll."
        }

        // Rows of the live view: transfers and information.
        Text::FileToThisComputer => "#{n} · Datei auf diesen Computer ({size})",
        Text::FileToThisComputerMayReplace => {
            "#{n} · Datei auf diesen Computer ({size}), ersetzt vielleicht eine vorhandene Datei"
        }
        Text::FileFromThisComputer => "#{n} · Datei von diesem Computer",
        Text::FileWritten => "geschrieben",
        Text::FileReplaced => "hat die vorhandene Datei ersetzt",
        Text::FileSent => "{size} gesendet",
        Text::FailedExists => "fehlgeschlagen: dort ist schon eine Datei",
        Text::FailedNotFound => "fehlgeschlagen: diese Datei gibt es nicht",
        Text::FailedNotAFile => "fehlgeschlagen: keine gewöhnliche Datei",
        Text::FailedIsADirectory => "fehlgeschlagen: dort ist ein Ordner",
        Text::FailedTooLarge => "fehlgeschlagen: die Datei ist größer als 512 MiB",
        Text::FailedNoParent => "fehlgeschlagen: den Ordner darüber gibt es nicht",
        Text::FailedDenied => "fehlgeschlagen: keine Berechtigung",
        Text::FailedNoSpace => "fehlgeschlagen: kein Speicherplatz mehr frei",
        Text::FailedMismatch => {
            "fehlgeschlagen: die Übertragung wurde abgebrochen, oder der Inhalt ist nicht der \
             angekündigte"
        }
        Text::FailedOverrun => "fehlgeschlagen: es wurde mehr gesendet als bestätigt",
        Text::FailedStalled => "fehlgeschlagen: 60 Sekunden lang hat sich nichts bewegt",
        Text::FailedIo => "fehlgeschlagen: die Datei konnte nicht gelesen oder geschrieben werden",
        Text::FileMayHaveLeft => {
            "Der Inhalt dieser Datei kann diesen Computer ganz oder teilweise verlassen haben."
        }
        Text::FileEndNotSaid => {
            "Die Sitzung war vorbei, bevor das Ende dieser Übertragung gemeldet wurde."
        }
        Text::InfoAsked => "Der Helfer hat gefragt, was für ein Computer das ist.",

        // The end.
        Text::EndingTheSession => {
            "Die Sitzung wird beendet … Alles, was der Helfer gestartet hat, wird gestoppt."
        }
        Text::EndedHeading => "Die Sitzung ist beendet",
        Text::NobodyHasAccess => "Über reachshell hat niemand mehr Zugriff auf diesen Computer.",
        Text::NoSessionHeading => "Es gab keine Sitzung",
        Text::NobodyHadAccess => "Niemand hatte Zugriff auf diesen Computer.",
        Text::NotClosedHeading => "Das Beenden hat zu lange gedauert",
        Text::SummaryHelper => "Helfer",
        Text::SummaryDuration => "Dauer",
        Text::UnderOneMinute => "weniger als eine Minute",
        Text::OneMinute => "1 Minute",
        Text::Minutes => "{n} Minuten",
        Text::SummaryCommands => "Befehle",
        Text::CommandsStopped => "{n}, davon {stopped} abgebrochen",
        Text::SummaryFiles => "Dateien",
        Text::FilesSentAndReceived => "{sent} von diesem Computer gesendet, {received} empfangen",
        Text::FilesBrokenOff => {
            "Beim Senden abgebrochen: {n}. Der Inhalt dieser Dateien kann diesen Computer \
             ganz oder teilweise verlassen haben."
        }
        Text::SummaryLog => "Protokoll",
        Text::Close => "Schließen",
        Text::NewInvite => "Neue Einladung",

        // Why a session ended.
        Text::EndYouDisconnected => "Du hast die Verbindung getrennt.",
        Text::EndDisconnectedHere => "Die Verbindung wurde auf diesem Computer beendet.",
        Text::EndHelperEnded => "Der Helfer hat die Sitzung beendet.",
        Text::EndConnectionLost => "Die Verbindung zum Helfer ist abgebrochen.",
        Text::EndHelperStalled => "Der Helfer hat nicht mehr reagiert.",
        Text::EndTooManyRefusals => {
            "Die Sitzung wurde beendet, weil zu viele Befehle des Helfers abgelehnt wurden."
        }
        Text::EndNoLog => {
            "Die Sitzung hat nicht begonnen, weil ihr Protokoll nicht angelegt werden konnte."
        }
        Text::EndLogFailed => {
            "Die Sitzung ist beendet. Ihr Protokoll konnte nicht vollständig geschrieben werden."
        }
        Text::EndWindowCouldNotShow => {
            "Die Sitzung wurde beendet, weil dieses Fenster nicht mehr zeigen konnte, was passiert."
        }
        Text::EndProgramError => "Der Grund ist ein Fehler in diesem Programm.",

        // Why there was no session.
        Text::SpentYouRefused => {
            "Du hast die Verbindung abgelehnt. Die Einladung kann nicht noch einmal verwendet \
             werden."
        }
        Text::SpentYouDisconnected => {
            "Du hast die Verbindung getrennt. Die Einladung kann nicht noch einmal verwendet \
             werden."
        }
        Text::SpentNotAnswered => {
            "Die Anfrage wurde nicht rechtzeitig beantwortet. Die Einladung kann nicht noch \
             einmal verwendet werden."
        }
        Text::SpentRefused => {
            "Die Verbindung wurde abgelehnt. Die Einladung kann nicht noch einmal verwendet werden."
        }
        Text::SpentWrongCode => {
            "Der Code hat nicht gestimmt. Die Verbindung wurde abgelehnt, und die Einladung kann \
             nicht noch einmal verwendet werden."
        }
        Text::SpentTooManyFailures => {
            "Zu viele fehlgeschlagene Verbindungsversuche. Die Einladung kann nicht noch einmal \
             verwendet werden."
        }
        Text::SpentExpired => "Die Einladung ist abgelaufen. Niemand hat sich verbunden.",
        Text::SpentHelperLeft => {
            "Der Helfer ist gegangen, bevor eine Sitzung begonnen hat. Die Einladung kann nicht \
             noch einmal verwendet werden."
        }
        Text::SpentConnectionLost => {
            "Die Verbindung zum Helfer ist abgebrochen, bevor eine Sitzung begonnen hat. Die \
             Einladung kann nicht noch einmal verwendet werden."
        }
        Text::SpentLogFailed => {
            "Es hat keine Sitzung begonnen, und das Protokoll konnte nicht vollständig geschrieben \
             werden."
        }
        Text::SpentWindowCouldNotShow => {
            "Es hat keine Sitzung begonnen, weil dieses Fenster nicht mehr zeigen konnte, was \
             passiert."
        }

        // Why there was no invite, and an end that took too long.
        Text::RelayRefusedAccess => {
            "Das Relay hat dieses Programm nicht angenommen. Frage die Person, die dir hilft, \
             nach einem neuen Einrichtungs-Text."
        }
        Text::RelayNotReached => "Die Verbindung zum Relay konnte nicht hergestellt werden.",
        Text::StartAuditDir => "Der Ordner für das Protokoll kann nicht benutzt werden.",
        Text::StartRunner => "Der Ordner für die Befehle des Helfers kann nicht benutzt werden.",
        Text::StartRandomness => {
            "Dieser Computer hat keine Zufallszahlen geliefert; es kann keine Einladung erstellt \
             werden."
        }
        Text::NotClosedInTime => {
            "Dieses Programm wurde mit dem Beenden nicht rechtzeitig fertig. Prüfe, ob noch \
             etwas läuft, das der Helfer gestartet hat."
        }
        Text::NoOtherInvite => {
            "In diesem Programm ist ein Fehler aufgetreten. Es kann keine neue Einladung mehr \
             erstellen. Schließe es und öffne es neu."
        }

        // After "Show log folder".
        Text::FolderNotShown => {
            "Der Ordner konnte nicht angezeigt werden. Hier stehen sein Ort und der Grund:"
        }
        Text::FolderNotOpenedElevated => {
            "Dieses Programm läuft mit Administratorrechten und öffnet den Ordner deshalb nicht. Du \
             findest ihn hier:"
        }
        Text::CopyPath => "Pfad kopieren",

        // Set up command line.
        Text::SetUpCommandLine => "Befehlszeile einrichten",
        Text::CommandLineNotShipped => {
            "Das Befehlszeilen-Programm liegt nicht neben diesem Programm. Entpacke den ganzen \
             Download und starte dieses Programm von dort."
        }
        Text::CommandLineCopyFrom => "Diese Datei wird kopiert:",
        Text::CommandLineCopyTo => "Die Kopie wird hier angelegt:",
        Text::CommandLineReplaces => {
            "Dort gibt es schon etwas mit diesem Namen. Ist es eine Datei, wird sie ersetzt."
        }
        Text::CommandLineChangesPath => {
            "Der Ordner der Kopie wird am Ende deines Suchpfads eingetragen, damit ein Terminal \
             reachshell findet. Administratorrechte sind nicht nötig."
        }
        Text::CommandLineChangesNoFiles => "Es wird keine andere Datei geändert.",
        Text::SetUp => "Einrichten",
        Text::CommandLineDone => "Das Befehlszeilen-Programm wurde kopiert.",
        Text::CommandLineOpenTerminal => "Öffne ein neues Terminal und tippe reachshell.",
        Text::CommandLineAddLineMac => {
            "Ein Schritt fehlt noch, falls du ihn nicht schon gemacht hast: Trage diese Zeile in \
             die Datei ~/.zprofile ein. Öffne dann ein neues Terminal und tippe reachshell."
        }
        Text::CommandLineAddLineLinux => {
            "Melde dich ab und wieder an, öffne ein Terminal und tippe reachshell. Wenn es nicht \
             gefunden wird, trage diese Zeile in die Startdatei deiner Shell ein:"
        }
        Text::CopyLine => "Kopieren",
        Text::CommandLineFailed => {
            "Das Befehlszeilen-Programm konnte nicht eingerichtet werden. Ein Grund kann sein, \
             dass reachshell gerade in einem Terminal läuft: Beende es dort und versuche es noch \
             einmal."
        }
        Text::RemoveCommandLine => "Befehlszeile entfernen",
        Text::CommandLineOtherContent => {
            "Diese Datei ist nicht die, die mit diesem Programm kam. Vielleicht stammt sie von \
             woanders. Trotzdem entfernen?"
        }
        Text::Remove => "Entfernen",
        Text::CommandLineRemoved => "Das Befehlszeilen-Programm wurde entfernt.",
        Text::CommandLineNotRemoved => {
            "Das Befehlszeilen-Programm konnte nicht entfernt werden. Ein Grund kann sein, dass \
             reachshell gerade in einem Terminal läuft: Beende es dort und versuche es noch \
             einmal."
        }
    }
}
