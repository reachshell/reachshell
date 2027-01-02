//! The session processes, notes and logs of this user as they are.

use std::ffi::OsString;
use std::future::poll_fn;
use std::io;
use std::path::{Path, PathBuf};

use reach_audit::{FollowError, Record};
use reach_client::ipc::frame::{ErrorKind, Reply, Request, State};
use reach_client::ipc::{IpcError, LocalSockets};
use reach_client::places::{Places, usual_places};
use reach_client::start::{StartError, StartRequest, Withheld, start_session};
use reach_client::{Checked, blocking, check_relay};
use reach_proto::setup::RelaySetup;
use zeroize::Zeroizing;

use super::helpers::{Helpers, LogAnswer, NamedLog, Wanted};
use super::which_log::LogFile;
use super::{SessionName, own_label};
use crate::platform;

/// The variables of the command-line program that name its places, and the token of a
/// relay among others: what this program was started with is not for its children.
const OUR_VARIABLES: &str = "REACHSHELL_";

/// What the host calls a helper without a name of its own.
const NO_LABEL: &str = "unknown";

/// The sessions of this user, over the command-line program that came with the app.
pub struct RealHelpers {
    /// Where that program is.
    program: Option<PathBuf>,
    /// Or why there are none.
    places: Result<Places, String>,
    /// Where a session process starts.
    home: Option<PathBuf>,
    /// Whether the app has administrator rights. Whoever can write the files of this user
    /// may not have them, so such an app reads no log and no note.
    elevated: bool,
    /// For its children. Empty outside tests.
    given: Vec<(OsString, OsString)>,
}

impl RealHelpers {
    /// Over `program`, which is the full path of the command-line program: no other is
    /// started, and none is searched for. The directories are those that
    /// [`config_dir`](reach_host::config_dir) and [`state_dir`](reach_host::state_dir)
    /// give.
    ///
    /// Whatever of it is missing, there is a value: it then finds no session and no log,
    /// and a start says why there is none.
    #[must_use]
    pub fn new(
        program: Option<PathBuf>,
        config_dir: Option<&Path>,
        state_dir: Option<&Path>,
        home: Option<PathBuf>,
        elevated: bool,
    ) -> Self {
        let places = match (config_dir, state_dir) {
            (Some(config), Some(state)) => {
                usual_places(config, state).map_err(|error| error.to_string())
            }
            _ => Err("the system does not say where the home directory is".to_owned()),
        };
        Self {
            program,
            places,
            home,
            elevated,
            given: Vec::new(),
        }
    }

    /// Over places of the test's own, which a session process is told by its variables:
    /// the one place where the app gives a child one of them.
    #[doc(hidden)]
    #[must_use]
    pub fn for_tests(
        program: PathBuf,
        runtime_dir: &Path,
        device_key: &Path,
        audit_dir: &Path,
    ) -> Self {
        let given = [
            ("REACHSHELL_RUNTIME_DIR", runtime_dir),
            ("REACHSHELL_DEVICE_KEY", device_key),
            ("REACHSHELL_AUDIT_DIR", audit_dir),
        ];
        Self {
            program: Some(program),
            places: Ok(Places {
                device_key: device_key.to_owned(),
                audit_dir: audit_dir.to_owned(),
                sockets: LocalSockets::at(runtime_dir),
            }),
            home: None,
            elevated: false,
            given: given.map(|(name, path)| (name.into(), path.into())).into(),
        }
    }

    /// What a session process is started with, and where its socket will be.
    fn to_start<'a>(
        &'a self,
        name: &'a SessionName,
        label: &'a str,
    ) -> io::Result<(StartRequest<'a>, &'a LocalSockets)> {
        let places = self
            .places
            .as_ref()
            .map_err(|why| io::Error::other(why.clone()))?;
        let program = self.program.as_deref().ok_or(io::ErrorKind::NotFound)?;
        // The system would search for a name alone in the directories of `PATH`.
        if !program.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let request = StartRequest {
            program,
            name: name.as_str(),
            label,
            withheld: Withheld::Prefix(OUR_VARIABLES),
            directory: self.home.as_deref(),
            given: &self.given,
        };
        Ok((request, &places.sockets))
    }

    /// The one answer of a session process to a request that has one, for which it has all
    /// the time it takes.
    async fn ask(&self, name: SessionName, request: Request) -> Result<Reply, IpcError> {
        // Without its places there is none that could be asked.
        let places = self.places.as_ref().map_err(|_| IpcError::NoSession)?;
        let replies = places.sockets.request_unlimited(name.as_str(), request);
        let mut replies = replies.await?;
        poll_fn(|cx| replies.as_mut().poll_next(cx))
            .await
            .unwrap_or(Err(IpcError::Lost))
    }

    /// Where notes and logs are, unless they are not to be read.
    fn readable(&self) -> Option<&Places> {
        self.places.as_ref().ok().filter(|_| !self.elevated)
    }
}

impl Helpers for RealHelpers {
    type Log = LogFile;

    async fn list(&self, known: &[SessionName]) -> Vec<SessionName> {
        let Ok(places) = &self.places else {
            return Vec::new();
        };
        let sockets = places.sockets.clone();
        let known: Vec<_> = known.iter().map(|one| one.as_str().to_owned()).collect();
        let listed = blocking(move || sockets.list_other_sessions(&known)).await;
        let names = listed.ok().and_then(Result::ok).unwrap_or_default();
        names.iter().filter_map(|n| SessionName::parse(n)).collect()
    }

    async fn check(&self, setup: &RelaySetup) -> Checked {
        check_relay(setup).await
    }

    async fn start(
        &self,
        name: SessionName,
        label: Option<&str>,
        invite: &Zeroizing<String>,
    ) -> Result<[u8; 6], StartError> {
        let label = label_of(label);
        let (request, sockets) = self.to_start(&name, &label).map_err(StartError::Program)?;
        let started = start_session(&request, invite, sockets).await?;
        code(&started.code.to_string()).ok_or(StartError::Silent)
    }

    async fn status(&self, name: SessionName) -> Result<(State, [u8; 6]), IpcError> {
        status_in(self.ask(name, Request::Status).await?)
    }

    async fn wait(&self, name: SessionName) -> Result<(), (ErrorKind, String)> {
        approval_in(self.ask(name, Request::Wait).await)
    }

    async fn end(&self, name: SessionName) -> Result<(), IpcError> {
        match self.ask(name, Request::Disconnect).await? {
            Reply::Done => Ok(()),
            _ => Err(IpcError::Protocol),
        }
    }

    fn read_note(&self, name: SessionName) -> Option<(ErrorKind, String)> {
        self.readable()?.sockets.read_note(name.as_str())
    }

    async fn named_log(&self, name: SessionName) -> LogAnswer {
        // What is not to be read needs no name.
        if self.readable().is_none() {
            return LogAnswer::None;
        }
        named_in(self.ask(name, Request::Log).await)
    }

    fn open_log(&self, named: &NamedLog, wanted: &Wanted) -> Option<LogFile> {
        self.readable()?;
        LogFile::open(named, wanted)
    }

    fn read_log(
        &self,
        log: &mut LogFile,
        named: &NamedLog,
        out: &mut Vec<(u64, Record)>,
    ) -> Result<bool, FollowError> {
        log.read(named, out)
    }

    fn log_path(&self, log: &LogFile) -> PathBuf {
        log.path().to_owned()
    }
}

/// What the helper is called, by the host's rule.
fn label_of(label: Option<&str>) -> String {
    label
        .and_then(own_label)
        .or_else(|| own_label(&crate::default_label()))
        .unwrap_or_else(|| NO_LABEL.to_owned())
}

/// A verification code as it is told. None if it is none.
fn code(text: &str) -> Option<[u8; 6]> {
    let code: [u8; 6] = text.as_bytes().try_into().ok()?;
    code.iter().all(u8::is_ascii_digit).then_some(code)
}

fn status_in(reply: Reply) -> Result<(State, [u8; 6]), IpcError> {
    match reply {
        Reply::Status {
            state, code: told, ..
        } => Ok((state, code(&told).ok_or(IpcError::Protocol)?)),
        // It is busy, or says what is no answer.
        _ => Err(IpcError::Protocol),
    }
}

fn approval_in(reply: Result<Reply, IpcError>) -> Result<(), (ErrorKind, String)> {
    match reply {
        Ok(Reply::Approved) => Ok(()),
        Ok(Reply::Error { kind, message }) => Err((kind, message)),
        // All its places were taken, and nothing was asked.
        Err(IpcError::Unreached) => Err((ErrorKind::Busy, String::new())),
        // It is gone, or cannot be understood.
        Ok(_) | Err(_) => Err((ErrorKind::Lost, String::new())),
    }
}

fn named_in(reply: Result<Reply, IpcError>) -> LogAnswer {
    match reply {
        Ok(Reply::Log {
            path,
            records,
            last_line,
            closed,
        }) => LogAnswer::Is(NamedLog {
            path: path.into(),
            records,
            last_line,
            closed,
        }),
        Ok(
            Reply::NoLogYet
            | Reply::Error {
                // It is over, or has no place for the question.
                kind: ErrorKind::Busy | ErrorKind::NotActive | ErrorKind::Lost,
                ..
            },
        )
        | Err(IpcError::NoSession | IpcError::Unreached | IpcError::Lost | IpcError::Io(_)) => {
            LogAnswer::NotNow
        }
        // It does not know the question, cannot say, or says what is no answer.
        Ok(_) | Err(_) => LogAnswer::None,
    }
}

/// The directory of the local sockets, for the sentence for the agent: in a sandbox it may
/// have to be allowed. None on Windows, where they are in none, and where it cannot be used.
#[must_use]
pub fn sentence_runtime_dir() -> Option<PathBuf> {
    platform::runtime_dir_of(&LocalSockets::user().ok()?)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use reach_audit::{AuditWriter, Side};

    use super::*;

    fn name() -> SessionName {
        SessionName::parse("fw").unwrap()
    }

    fn invite() -> Zeroizing<String> {
        Zeroizing::new("a made-up text in the place of an invite".to_owned())
    }

    /// Nothing is there, and nothing that could be made out of it.
    async fn has_nothing(helpers: &RealHelpers, no_log: LogAnswer) {
        assert_eq!(helpers.named_log(name()).await, no_log);
        assert!(helpers.list(&[]).await.is_empty());
        let status = helpers.status(name()).await;
        assert!(matches!(status, Err(IpcError::NoSession)), "{status:?}");
        let gone = Err((ErrorKind::Lost, String::new()));
        assert_eq!(helpers.wait(name()).await, gone);
        assert!(matches!(
            helpers.end(name()).await,
            Err(IpcError::NoSession)
        ));
        assert_eq!(helpers.read_note(name()), None);
    }

    async fn why_no_start(helpers: &RealHelpers) -> io::Error {
        match helpers.start(name(), None, &invite()).await {
            Err(StartError::Program(why)) => why,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn without_its_places_the_list_is_empty_and_a_start_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let some = Some(dir.path());
        for (config, state) in [(None, some), (some, None), (None, None)] {
            let program = Some(dir.path().join("reachshell"));
            let helpers = RealHelpers::new(program, config, state, None, false);
            has_nothing(&helpers, LogAnswer::None).await;
            assert_eq!(
                why_no_start(&helpers).await.to_string(),
                "the system does not say where the home directory is"
            );
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// Over places in `dir`.
    fn over(program: PathBuf, dir: &Path) -> RealHelpers {
        let (run, key) = (dir.join("run"), dir.join("key"));
        RealHelpers::for_tests(program, &run, &key, &dir.join("audit"))
    }

    /// A name alone would be searched for in the directories of `PATH`, where this one is
    /// on every system.
    #[tokio::test]
    async fn a_program_without_its_full_path_is_not_started() {
        let dir = tempfile::tempdir().unwrap();
        for program in ["whoami", "./whoami", ""] {
            let why = why_no_start(&over(program.into(), dir.path())).await;
            assert_eq!(why.kind(), io::ErrorKind::InvalidInput, "{program}: {why}");
        }
        let mut helpers = over(PathBuf::new(), dir.path());
        helpers.program = None;
        let why = why_no_start(&helpers).await;
        assert_eq!(why.kind(), io::ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn a_program_that_is_not_there_says_so_and_there_is_no_session() {
        let dir = tempfile::tempdir().unwrap();
        let helpers = over(dir.path().join("reachshell"), dir.path());
        let why = why_no_start(&helpers).await;
        assert_eq!(why.kind(), io::ErrorKind::NotFound, "{why}");
        has_nothing(&helpers, LogAnswer::NotNow).await;
    }

    #[test]
    fn a_session_process_gets_no_variable_of_ours_and_starts_at_home() {
        let dir = tempfile::tempdir().unwrap();
        let (program, home) = (dir.path().join("reachshell"), dir.path().join("home"));
        let mut helpers = over(program.clone(), dir.path());
        helpers.home = Some(home.clone());
        let name = name();
        let (request, _) = helpers.to_start(&name, "Dana").unwrap();
        assert_eq!(request.program, program);
        assert_eq!((request.name, request.label), ("fw", "Dana"));
        assert_eq!(request.directory, Some(home.as_path()));
        assert!(matches!(request.withheld, Withheld::Prefix("REACHSHELL_")));
        let given: Vec<_> = request.given.iter().map(|(name, _)| name).collect();
        assert_eq!(
            given,
            [
                "REACHSHELL_RUNTIME_DIR",
                "REACHSHELL_DEVICE_KEY",
                "REACHSHELL_AUDIT_DIR"
            ]
        );
        // Which only a test does.
        let some = Some(dir.path());
        let real = RealHelpers::new(Some(program), some, some, Some(home), false);
        assert!(real.to_start(&name, "Dana").unwrap().0.given.is_empty());
    }

    /// A program without the rights can write both.
    #[test]
    fn an_elevated_app_reads_no_log_and_no_note() {
        let dir = tempfile::tempdir().unwrap();
        let mut helpers = over(dir.path().join("reachshell"), dir.path());
        let sockets = helpers.places.as_ref().unwrap().sockets.clone();
        sockets.leave_note("fw", ErrorKind::Lost, "why").unwrap();
        let audit = dir.path().join("audit");
        reach_audit::prepare_directory(&audit).unwrap();
        let log = audit.join("20270102T101112Z-3fa9c1d2-helper.jsonl");
        let opening = Record::SessionOpened {
            side: Side::Helper,
            session_id: "3fa9c1d2000102030405060708090a0b".into(),
            host_key: "key".into(),
            device_key: "device".into(),
            helper_label: "Dana".into(),
            verification_code: "483921".into(),
            relay: "wss://relay.example".into(),
            elevated: None,
            version: "0.1.0".into(),
        };
        let hash = AuditWriter::create(&log)
            .unwrap()
            .append(7, &opening)
            .unwrap();
        let named = NamedLog {
            path: log.clone(),
            records: 1.try_into().unwrap(),
            last_line: hash.iter().map(|byte| format!("{byte:02x}")).collect(),
            closed: false,
        };

        let note = (ErrorKind::Lost, "why".to_owned());
        assert_eq!(helpers.read_note(name()), Some(note));
        let wanted = Wanted::Other { code: *b"483921" };
        let mut found = helpers.open_log(&named, &wanted).expect("it is there");
        assert_eq!(helpers.log_path(&found), log);
        let mut out = Vec::new();
        while !helpers.read_log(&mut found, &named, &mut out).unwrap() {}
        assert_eq!(out, [(7, opening)]);

        helpers.elevated = true;
        assert_eq!(helpers.read_note(name()), None);
        assert!(helpers.open_log(&named, &wanted).is_none());
        // The note stays for whoever may read it.
        assert!(sockets.read_note("fw").is_some());
    }

    /// Something at the socket of the session `fw` that gives these answers, one to each
    /// connection, and hands on what it was asked.
    #[cfg(unix)]
    fn answering(
        helpers: &RealHelpers,
        answers: Vec<Vec<u8>>,
    ) -> std::thread::JoinHandle<Vec<Request>> {
        use std::io::{Read as _, Write as _};
        let sockets = &helpers.places.as_ref().unwrap().sockets;
        let run = platform::runtime_dir_of(sockets).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(run.join("fw")).unwrap();
        std::thread::spawn(move || {
            let asked = answers.iter().map(|answer| {
                let (mut client, _) = listener.accept().unwrap();
                let mut frame = vec![0; 4];
                client.read_exact(&mut frame).unwrap();
                let length = u32::from_be_bytes(frame[..4].try_into().unwrap());
                frame.resize(4 + usize::try_from(length).unwrap(), 0);
                client.read_exact(&mut frame[4..]).unwrap();
                client.write_all(answer).unwrap();
                reach_client::ipc::frame::decode(&frame).unwrap()
            });
            asked.collect()
        })
    }

    /// Over the socket: a process of an earlier version answers that it does not know the
    /// question, and what has no usable path or hash is no answer. Neither changes by
    /// asking again, and what only lasts for a moment is told apart from it.
    #[cfg(unix)]
    #[tokio::test]
    async fn only_a_session_process_that_names_its_log_has_one() {
        use reach_client::ipc::frame::encode;
        let dir = tempfile::tempdir().unwrap();
        let helpers = over(dir.path().join("reachshell"), dir.path());
        let named = NamedLog {
            path: "/logs/a.jsonl".into(),
            records: 17.try_into().unwrap(),
            last_line: "0123456789abcdef".repeat(4),
            closed: true,
        };
        let log = |path: &str| {
            encode(&Reply::Log {
                path: path.to_owned(),
                records: named.records,
                last_line: named.last_line.clone(),
                closed: true,
            })
            .unwrap()
        };
        let error = |kind| {
            let message = "why".to_owned();
            encode(&Reply::Error { kind, message }).unwrap()
        };
        let mut not_unicode = log("/logs/a.jsonl");
        let at = not_unicode.iter().position(|byte| *byte == b'/').unwrap();
        not_unicode[at + 1] = 0xff;
        let (none, not_now) = (LogAnswer::None, LogAnswer::NotNow);
        let (answers, said): (Vec<_>, Vec<_>) = [
            (log("/logs/a.jsonl"), LogAnswer::Is(named.clone())),
            (encode(&Reply::NoLogYet).unwrap(), not_now.clone()),
            (error(ErrorKind::Busy), not_now.clone()),
            (error(ErrorKind::NotActive), not_now.clone()),
            (error(ErrorKind::Lost), not_now.clone()),
            (Vec::new(), not_now),
            (error(ErrorKind::BadRequest), none.clone()),
            (error(ErrorKind::Refused), none.clone()),
            (encode(&Reply::Done).unwrap(), none.clone()),
            (log(""), none.clone()),
            (log(&"a".repeat(1 << 16)), none.clone()),
            (not_unicode, none),
        ]
        .into_iter()
        .unzip();
        let count = answers.len();
        let process = answering(&helpers, answers);
        for (answer, said) in said.into_iter().enumerate() {
            assert_eq!(helpers.named_log(name()).await, said, "{answer}");
        }
        assert_eq!(process.join().unwrap(), vec![Request::Log; count]);
    }

    /// A program without the rights may stand in for the session process.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_elevated_app_does_not_ask_for_a_log() {
        let dir = tempfile::tempdir().unwrap();
        let mut helpers = over(dir.path().join("reachshell"), dir.path());
        let status = Reply::Status {
            state: State::Active,
            code: "483921".to_owned(),
            host_label: String::new(),
        };
        let answer = reach_client::ipc::frame::encode(&status).unwrap();
        let process = answering(&helpers, vec![answer]);
        helpers.elevated = true;
        assert_eq!(helpers.named_log(name()).await, LogAnswer::None);
        helpers.status(name()).await.unwrap();
        assert_eq!(process.join().unwrap(), [Request::Status]);
    }

    #[test]
    fn a_label_is_cleaned_and_one_without_anything_left_is_that_of_a_terminal() {
        assert_eq!(label_of(Some("Da\u{202e}na")), "Dana");
        let usual = label_of(None);
        assert!(!usual.is_empty());
        for nothing in ["", " ", "\u{1b}\u{202e}"] {
            assert_eq!(label_of(Some(nothing)), usual);
        }
    }

    #[test]
    fn only_a_status_with_a_code_of_six_digits_is_one() {
        let status = |code: &str| {
            status_in(Reply::Status {
                state: State::Active,
                code: code.to_owned(),
                host_label: String::new(),
            })
        };
        assert_eq!(status("483921").unwrap(), (State::Active, *b"483921"));
        for none in ["", "48392", "4839211", "48392x", "４８"] {
            assert!(matches!(status(none), Err(IpcError::Protocol)), "{none}");
        }
        let busy = Reply::Error {
            kind: ErrorKind::Busy,
            message: "busy".to_owned(),
        };
        assert!(matches!(status_in(busy), Err(IpcError::Protocol)));
    }

    #[test]
    fn only_an_approval_is_one_and_anything_else_says_what_it_was() {
        assert_eq!(approval_in(Ok(Reply::Approved)), Ok(()));
        let refused = Reply::Error {
            kind: ErrorKind::Refused,
            message: "no".to_owned(),
        };
        let why = |kind, text: &str| Err((kind, text.to_owned()));
        assert_eq!(approval_in(Ok(refused)), why(ErrorKind::Refused, "no"));
        assert_eq!(approval_in(Ok(Reply::Done)), why(ErrorKind::Lost, ""));
        for error in [IpcError::NoSession, IpcError::Lost, IpcError::Protocol] {
            assert_eq!(approval_in(Err(error)), why(ErrorKind::Lost, ""));
        }
        // Nothing was asked, so that is no end.
        assert_eq!(
            approval_in(Err(IpcError::Unreached)),
            why(ErrorKind::Busy, "")
        );
    }

    /// Of a test's own sockets: those of the user would make their directory.
    #[test]
    fn the_sentence_names_the_directory_of_the_sockets_where_there_is_one() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("run");
        let shown = platform::runtime_dir_of(&LocalSockets::at(&run));
        assert_eq!(shown, (!cfg!(windows)).then(|| run.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(platform::runtime_dir_of(&LocalSockets::at(&run)), None);
        }
    }
}
