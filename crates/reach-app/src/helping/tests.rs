//! The helper's task over sessions that the test plays, and a model that writes down what
//! it is told. The clock is paused, and no process is started.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use reach_audit::{FollowError, Record, Side};
use reach_client::ipc::IpcError;
use reach_client::ipc::frame::{ErrorKind, State};
use reach_client::start::StartError;
use reach_client::{Checked, Trouble};
use reach_proto::ids::{AccessToken, RelayUrl};
use reach_proto::setup::RelaySetup;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};
use zeroize::Zeroizing;

use super::*;

pub(crate) const CODE: [u8; 6] = *b"483921";

pub(crate) fn name(name: &str) -> SessionName {
    SessionName::parse(name).unwrap()
}

/// A session with its process.
pub(crate) struct Played {
    pub(crate) state: State,
    pub(crate) code: [u8; 6],
    /// What who waits is told once it is over.
    pub(crate) why: (ErrorKind, String),
    /// Whether it answers nothing, or only not how it is.
    pub(crate) is_stuck: bool,
    pub(crate) is_slow_to_say_how: bool,
    pub(crate) has: HasLog,
    /// What comes of an order to end it. None if it just ends.
    pub(crate) end_fails: Option<IpcError>,
}

/// What a session process says of its log.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum HasLog {
    /// It has this many records.
    Of(u64),
    /// And this many, and no more will come.
    Closed(u64),
    NotNow,
    Unknown,
}

pub(crate) fn played(state: State) -> Played {
    Played {
        state,
        code: CODE,
        why: (ErrorKind::Lost, String::new()),
        is_stuck: false,
        is_slow_to_say_how: false,
        has: HasLog::NotNow,
        end_fails: None,
    }
}

/// What a test has the helpers find.
#[derive(Default)]
pub(crate) struct World {
    pub(crate) sessions: HashMap<SessionName, Played>,
    /// The file of a log, which is there also without the process.
    pub(crate) logs: HashMap<SessionName, Vec<(u64, Record)>>,
    /// That of this session is not the one its process wrote.
    pub(crate) is_another: bool,
    pub(crate) notes: HashMap<SessionName, (ErrorKind, String)>,
    /// What comes of the next starts and checks, each in turn. Without one they wait.
    pub(crate) starts: VecDeque<Result<[u8; 6], StartError>>,
    pub(crate) checks: VecDeque<Checked>,
    pub(crate) list_is_stuck: bool,
    pub(crate) list_panics: bool,
    /// Whether the disk with the logs answers nothing.
    pub(crate) disk_is_stuck: bool,
    /// How many records are read at once.
    pub(crate) at_once: Option<usize>,
    /// Everything that was asked.
    pub(crate) asked: Vec<String>,
}

/// The helpers that a test plays. Every clone is the same.
#[derive(Clone)]
pub(crate) struct Play(Arc<(Mutex<World>, watch::Sender<()>)>);

/// Says so if what was asked is given up before it was answered.
struct Open<'a>(&'a Play, Option<String>);

impl Drop for Open<'_> {
    fn drop(&mut self) {
        if let Some(what) = self.1.take() {
            self.0.0.0.lock().unwrap().asked.push(what);
        }
    }
}

impl Play {
    pub(crate) fn new() -> Self {
        Self(Arc::new((Mutex::default(), watch::Sender::new(()))))
    }

    pub(crate) fn change<T>(&self, change: impl FnOnce(&mut World) -> T) -> T {
        let changed = change(&mut self.0.0.lock().unwrap());
        self.0.1.send_replace(());
        changed
    }

    pub(crate) fn has(&self, one: &str, played: Played) {
        self.change(|world| world.sessions.insert(name(one), played));
    }

    pub(crate) fn of(&self, one: &str, change: impl FnOnce(&mut Played)) {
        self.change(|world| change(world.sessions.get_mut(&name(one)).unwrap()));
    }

    pub(crate) fn is_gone(&self, one: &str) {
        self.change(|world| world.sessions.remove(&name(one)));
    }

    /// How often this was asked.
    pub(crate) fn count(&self, what: &str) -> usize {
        let world = self.0.0.lock().unwrap();
        world.asked.iter().filter(|asked| *asked == what).count()
    }

    fn asks(&self, what: String) {
        self.0.0.lock().unwrap().asked.push(what);
    }

    /// Comes back once the disk does, and holds its thread until then.
    fn waits_for_the_disk(&self) {
        while self.change(|world| world.disk_is_stuck) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Waits until there is an answer.
    async fn until<T>(&self, mut answer: impl FnMut(&mut World) -> Option<T>) -> T {
        let mut changed = self.0.1.subscribe();
        loop {
            if let Some(answer) = answer(&mut self.0.0.lock().unwrap()) {
                return answer;
            }
            changed.changed().await.unwrap();
        }
    }

    /// What a session says, once it is not stuck. None without a process.
    async fn says<T>(&self, one: SessionName, mut says: impl FnMut(&Played) -> T) -> Option<T> {
        self.until(|world| match world.sessions.get(&one) {
            Some(played) if played.is_stuck => None,
            played => Some(played.map(&mut says)),
        })
        .await
    }
}

/// A log that was found, and how much of it was read.
pub(crate) struct PlayedLog(SessionName, usize);

impl Helpers for Play {
    type Log = PlayedLog;

    async fn list(&self) -> Vec<SessionName> {
        self.asks("list".to_owned());
        assert!(!self.change(|world| world.list_panics), "a made-up fault");
        self.until(|world| (!world.list_is_stuck).then(|| world.sessions.keys().copied().collect()))
            .await
    }

    async fn check(&self, setup: &RelaySetup) -> Checked {
        let address = setup.relay.as_str();
        self.asks(format!("check {address}"));
        let mut open = Open(self, Some(format!("gave up {address}")));
        let checked = self.until(|world| world.checks.pop_front()).await;
        open.1 = None;
        checked
    }

    async fn start(
        &self,
        name: SessionName,
        label: Option<&str>,
        invite: &Zeroizing<String>,
    ) -> Result<[u8; 6], StartError> {
        assert!(!invite.is_empty());
        self.asks(format!("start {} as {label:?}", name.as_str()));
        let mut open = Open(self, Some(format!("gave up {}", name.as_str())));
        let started = self.until(|world| world.starts.pop_front()).await;
        open.1 = None;
        if let Ok(code) = started {
            let pending = Played {
                code,
                ..played(State::Pending)
            };
            self.change(|world| world.sessions.insert(name, pending));
        }
        started
    }

    async fn status(&self, name: SessionName) -> Result<(State, [u8; 6]), IpcError> {
        self.asks(format!("status {}", name.as_str()));
        let said = self.says(name, |one| (one.state, one.code)).await;
        // It is as it was when it was asked.
        self.until(|world| {
            let is_slow = world
                .sessions
                .get(&name)
                .is_some_and(|one| one.is_slow_to_say_how);
            (!is_slow).then_some(())
        })
        .await;
        said.ok_or(IpcError::NoSession)
    }

    async fn wait(&self, name: SessionName) -> Result<(), (ErrorKind, String)> {
        self.asks(format!("wait {}", name.as_str()));
        let gone = || Err((ErrorKind::Lost, String::new()));
        self.until(|world| match world.sessions.get(&name) {
            None => Some(gone()),
            Some(one) if one.is_stuck => None,
            Some(one) => match one.state {
                State::Pending => None,
                State::Active => Some(Ok(())),
                State::Ended => Some(Err(one.why.clone())),
            },
        })
        .await
    }

    async fn end(&self, name: SessionName) -> Result<(), IpcError> {
        self.asks(format!("end {}", name.as_str()));
        self.says(name, |_| ()).await.ok_or(IpcError::NoSession)?;
        self.change(|world| match world.sessions.get_mut(&name) {
            Some(one) if one.end_fails.is_some() => Err(one.end_fails.take().unwrap()),
            _ => {
                world.sessions.remove(&name);
                Ok(())
            }
        })
    }

    fn read_note(&self, name: SessionName) -> Option<(ErrorKind, String)> {
        self.asks(format!("note {}", name.as_str()));
        self.change(|world| world.notes.get(&name).cloned())
    }

    async fn named_log(&self, name: SessionName) -> LogAnswer {
        self.asks(format!("log {}", name.as_str()));
        let (records, closed) = match self.says(name, |one| one.has).await {
            Some(HasLog::Of(records)) => (records, false),
            Some(HasLog::Closed(records)) => (records, true),
            Some(HasLog::NotNow) | None => return LogAnswer::NotNow,
            Some(HasLog::Unknown) => return LogAnswer::None,
        };
        LogAnswer::Is(NamedLog {
            path: format!("/logs/{}.jsonl", name.as_str()).into(),
            records: records.try_into().unwrap(),
            last_line: "00".repeat(32),
            closed,
        })
    }

    fn open_log(&self, named: &NamedLog, wanted: &Wanted) -> Option<PlayedLog> {
        let one = named.path.file_stem().unwrap().to_str().unwrap();
        let (of, code) = match wanted {
            Wanted::OfThisRun {
                session_id,
                host_key,
                code,
            } => (format!("{session_id} {host_key}"), code),
            Wanted::Other { code } => ("other".to_owned(), code),
        };
        let code = std::str::from_utf8(code).unwrap();
        self.asks(format!("open {one} of {of} with {code}"));
        self.waits_for_the_disk();
        let fits = self.change(|world| !world.is_another && world.logs.contains_key(&name(one)));
        fits.then(|| PlayedLog(name(one), 0))
    }

    fn read_log(
        &self,
        log: &mut PlayedLog,
        named: &NamedLog,
        out: &mut Vec<(u64, Record)>,
    ) -> Result<bool, FollowError> {
        let named = usize::try_from(named.records.get()).unwrap();
        self.asks(format!("read {}", log.0.as_str()));
        self.waits_for_the_disk();
        self.change(|world| {
            let records = &world.logs[&log.0];
            if world.is_another || named < log.1 || records.len() < named {
                return Err(FollowError::NotAsNamed);
            }
            let to = named.min(log.1 + world.at_once.unwrap_or(usize::MAX - log.1));
            out.extend_from_slice(&records[log.1..to]);
            log.1 = to;
            Ok(to == named)
        })
    }

    fn log_path(&self, log: &PlayedLog) -> PathBuf {
        format!("/logs/{}.jsonl", log.0.as_str()).into()
    }
}

/// What the model was told, one line each.
#[derive(Clone, Default)]
struct Written(Arc<Mutex<Paper>>);

#[derive(Default)]
struct Paper {
    lines: Vec<(Instant2, String)>,
    /// Whether the disk has something else to answer first.
    disk_is_busy: bool,
    /// Whether nobody waits for what is started.
    wants_no_start: bool,
}

/// A time with a default, which is none.
type Instant2 = Option<Instant>;

impl Written {
    fn paper(&self) -> MutexGuard<'_, Paper> {
        self.0.lock().unwrap()
    }

    fn writes(&self, line: String) {
        self.paper().lines.push((Some(Instant::now()), line));
    }
}

impl ToModel for Written {
    fn report(&self, report: HelperReport) {
        self.writes(line(&report));
    }

    fn registered(&self, number: u64, setup: &RelaySetup) -> bool {
        let is_busy = self.paper().disk_is_busy;
        let stored = if is_busy { "kept" } else { "stored" };
        self.writes(format!(
            "registered {number} {} {stored}",
            setup.relay.as_str()
        ));
        !is_busy
    }

    fn store(&self, setup: &RelaySetup) {
        let token = setup.access_token.as_ref().map(AccessToken::expose);
        self.writes(format!("store {} {token:?}", setup.relay.as_str()));
    }

    fn not_stored(&self) {
        self.writes("not stored".to_owned());
    }

    fn started(&self, number: u64, name: SessionName, code: [u8; 6]) -> bool {
        let code = text(code);
        self.writes(format!("started {number} {} {code}", name.as_str()));
        !self.paper().wants_no_start
    }
}

/// The digits that the model gets, each from 0 to 9.
fn text(code: [u8; 6]) -> String {
    let digits = code
        .iter()
        .map(|digit| char::from_digit(u32::from(*digit), 10).unwrap());
    digits.collect()
}

fn line(report: &HelperReport) -> String {
    match report {
        HelperReport::Listed(listed) => {
            let mut all: Vec<_> = listed
                .iter()
                .map(|one| format!(" {}:{:?}", one.name.as_str(), one.state))
                .collect();
            all.sort();
            format!("listed{}", all.concat())
        }
        HelperReport::Checked { number, outcome } => format!("checked {number} {outcome:?}"),
        HelperReport::Started { number, result } => match result {
            Err(StartFailed::Told(said)) => format!("not started {number} {}", said.as_str()),
            result => format!("not started {number} {:?}", result.as_ref().unwrap_err()),
        },
        HelperReport::Waited { name, outcome } => format!("waited {} {outcome:?}", name.as_str()),
        HelperReport::State { name, state, code } => {
            let code = code.map(text);
            format!("is {} {state:?} {code:?}", name.as_str())
        }
        HelperReport::Log { name, found } => format!("log {} {found:?}", name.as_str()),
        HelperReport::Records {
            name,
            records,
            now_ms,
            caught_up,
        } => {
            assert!(*now_ms > 0);
            let times: Vec<_> = records.iter().map(|(time, _)| time).collect();
            let more = if *caught_up { "" } else { " and more" };
            format!("records {} {times:?}{more}", name.as_str())
        }
        HelperReport::LogStops { name, path } => {
            format!("log stops {} {}", name.as_str(), path.as_str())
        }
        HelperReport::EndAnswered { name, result } => format!("end {} {result:?}", name.as_str()),
        HelperReport::Over { name, why } => match why {
            None => format!("over {}", name.as_str()),
            Some(Why { known, line }) => {
                let line = line.as_ref().map(reach_text::Shown::as_str);
                format!("over {} {known:?} {line:?}", name.as_str())
            }
        },
    }
}

struct Rig {
    play: Play,
    written: Written,
    orders: mpsc::Sender<HelperOrder>,
    task: JoinHandle<()>,
}

/// A thread that waits for the disk would hold up the end of a test that failed.
impl Drop for Rig {
    fn drop(&mut self) {
        self.play.change(|world| world.disk_is_stuck = false);
    }
}

impl Rig {
    fn new() -> Self {
        Self::over(Play::new(), false)
    }

    #[allow(clippy::disallowed_methods)] // `Drop` says if it failed.
    fn over(play: Play, elevated: bool) -> Self {
        let written = Written::default();
        let (orders, taken) = mpsc::channel(HELPER_ORDERS);
        let task = HelpersTask::new(play.clone(), written.clone(), taken, elevated);
        Self {
            play,
            written,
            orders,
            task: tokio::spawn(task.run()),
        }
    }

    fn orders(&self, order: HelperOrder) {
        self.orders.try_send(order).unwrap();
    }

    fn views(&self, one: &str) {
        self.orders(HelperOrder::InView(Some(name(one))));
    }

    fn starts(&self, number: u64) {
        self.orders(HelperOrder::Start {
            number,
            invite: Zeroizing::new("made up".to_owned()),
            typed: "Anna".to_owned(),
            session_id: "3fa9c1d2000102030405060708090a0b".to_owned(),
            host_key: "key".to_owned(),
            label: Some("Dana".to_owned()),
        });
    }

    /// Everything that was written but what the lists say, and how it is again and again.
    fn lines(&self) -> Vec<String> {
        let paper = self.written.paper();
        let mut lines: Vec<String> = Vec::new();
        for (_, line) in &paper.lines {
            let is_new = !line.starts_with("is ") || !lines.contains(line);
            if !line.starts_with("listed") && is_new {
                lines.push(line.clone());
            }
        }
        lines
    }

    /// The same after this long.
    async fn after(&self, secs: f64) -> Vec<String> {
        sleep(Duration::from_secs_f64(secs)).await;
        assert!(!self.task.is_finished(), "the task is over");
        self.lines()
    }

    /// The last list.
    fn listed(&self) -> String {
        let paper = self.written.paper();
        let mut lines = paper.lines.iter().rev().map(|(_, line)| line);
        let listed = lines.find(|line| line.starts_with("listed"));
        listed.cloned().unwrap_or_default()
    }

    /// When this was written first.
    fn at(&self, line: &str) -> Instant {
        let paper = self.written.paper();
        let found = paper.lines.iter().find(|(_, one)| one == line);
        found.unwrap_or_else(|| panic!("no {line}")).0.unwrap()
    }
}

fn opened() -> Record {
    Record::SessionOpened {
        side: Side::Helper,
        session_id: String::new(),
        host_key: String::new(),
        device_key: String::new(),
        helper_label: String::new(),
        verification_code: String::new(),
        relay: String::new(),
        elevated: None,
        version: String::new(),
    }
}

pub(crate) fn command(shell: &str) -> Record {
    Record::CommandStarted {
        seq: 1,
        shell: shell.to_owned(),
        text: "hostname".to_owned(),
        text_sha256: String::new(),
    }
}

fn closed(reason: &str) -> Record {
    let reason = reason.to_owned();
    Record::SessionClosed { reason }
}

/// A log with these, whose times count from 0.
fn log_of(play: &Play, one: &str, records: impl IntoIterator<Item = Record>) {
    let records = (0..).zip(records).collect();
    play.change(|world| world.logs.insert(name(one), records));
}

/// An active session of another run with a log of so many records, all named.
fn at_work(play: &Play, one: &str, records: impl IntoIterator<Item = Record>, named: u64) {
    log_of(play, one, records);
    let has = HasLog::Of(named);
    play.has(
        one,
        Played {
            has,
            ..played(State::Active)
        },
    );
}

// Looking for sessions.

#[tokio::test(start_paused = true)]
async fn sessions_are_listed_at_once_and_every_two_seconds_as_they_are() {
    let rig = Rig::new();
    rig.play.has("a", played(State::Active));
    rig.play.has("b", played(State::Pending));
    rig.after(0.1).await;
    assert_eq!(rig.listed(), "listed a:Active b:Pending");
    rig.play.of("b", |one| one.state = State::Active);
    rig.play.of("a", |one| one.state = State::Ended);
    rig.play.has("c", played(State::Pending));
    rig.after(2.0).await;
    assert_eq!(rig.listed(), "listed b:Active c:Pending");
    assert_eq!(rig.play.count("list"), 2);
}

/// What it said before is no answer now.
#[tokio::test(start_paused = true)]
async fn a_session_that_stops_answering_is_listed_as_silent_a_second_later() {
    let rig = Rig::new();
    rig.play.has("a", played(State::Active));
    rig.after(1.0).await;
    assert_eq!(rig.listed(), "listed a:Active");
    rig.play.of("a", |one| one.is_stuck = true);
    rig.after(2.1).await;
    assert_eq!(rig.listed(), "listed a:Silent");
}

#[tokio::test(start_paused = true)]
async fn a_session_that_never_answers_holds_up_nothing_else() {
    let rig = Rig::new();
    let stuck = Played {
        is_stuck: true,
        ..played(State::Active)
    };
    rig.play.has("stuck", stuck);
    at_work(&rig.play, "works", [opened()], 1);
    rig.views("stuck");
    rig.orders(HelperOrder::End(name("stuck")));
    rig.after(1.1).await;
    assert_eq!(rig.listed(), "listed stuck:Silent works:Active");
    rig.views("works");
    let lines = rig.after(0.1).await;
    assert!(lines.contains(&"records works [0]".to_owned()), "{lines:?}");
    // The order is answered in its time.
    let lines = rig.after(55.0).await;
    assert!(
        lines.contains(&"end stuck Err(NoAnswer)".to_owned()),
        "{lines:?}"
    );
    // And it is asked ever more rarely: a stopped process takes no connection back.
    sleep(Duration::from_secs(3600)).await;
    let asked = rig.play.count("status stuck");
    assert!((20..70).contains(&asked), "{asked}");
    assert_eq!(rig.listed(), "listed stuck:Silent works:Active");
    // It is heard of soon after it goes on.
    rig.play.of("stuck", |one| one.is_stuck = false);
    rig.after(63.0).await;
    assert_eq!(rig.listed(), "listed stuck:Active works:Active");
}

#[tokio::test(start_paused = true)]
async fn a_disk_that_does_not_list_holds_up_what_is_known_as_little() {
    let rig = Rig::new();
    rig.play.has("a", played(State::Pending));
    rig.after(1.0).await;
    rig.play.change(|world| world.list_is_stuck = true);
    rig.play.of("a", |one| one.state = State::Active);
    rig.after(10.0).await;
    assert_eq!(rig.listed(), "listed a:Active");
    assert_eq!(rig.play.count("list"), 2, "one is open at most");
}

#[tokio::test(start_paused = true)]
async fn polling_pauses_while_there_is_a_host_and_what_was_begun_goes_on() {
    let rig = Rig::new();
    rig.play.change(|world| world.starts.push_back(Ok(CODE)));
    rig.starts(1);
    rig.after(0.5).await;
    rig.orders(HelperOrder::Polls(false));
    rig.after(0.1).await;
    let (lists, asked) = (rig.play.count("list"), rig.play.count("status anna-3fa9"));
    rig.after(60.0).await;
    assert_eq!(rig.play.count("list"), lists);
    assert_eq!(rig.play.count("status anna-3fa9"), asked);
    // The wait is open all the same.
    rig.play.of("anna-3fa9", |one| {
        one.state = State::Ended;
        one.why = (
            ErrorKind::Refused,
            "the host did not approve the session".to_owned(),
        );
    });
    let lines = rig.after(0.1).await;
    assert_eq!(
        lines[1..],
        [
            "waited anna-3fa9 NotApproved",
            "over anna-3fa9 NotApproved None"
        ]
    );
    rig.orders(HelperOrder::Polls(true));
    rig.orders(HelperOrder::List);
    rig.after(0.1).await;
    assert_eq!(rig.play.count("list"), lists + 1);
}

/// A name is free once its session is over, and another one can have it at once.
#[tokio::test(start_paused = true)]
async fn another_session_of_the_same_name_is_not_taken_for_the_one_before() {
    let rig = Rig::new();
    rig.play.has("a", played(State::Pending));
    rig.views("a");
    rig.after(0.5).await;
    let other = Played {
        code: *b"000000",
        ..played(State::Active)
    };
    rig.play.has("a", other);
    rig.play.change(|world| {
        world
            .notes
            .insert(name("a"), (ErrorKind::Lost, "why".into()))
    });
    let lines = rig.after(1.0).await;
    // The wait says that somebody approved it, and that is not this one.
    assert_eq!(lines.last().unwrap(), "over a", "{lines:?}");
    assert!(!lines.iter().any(|line| line.contains("000000")));
    assert_eq!(rig.play.count("note a"), 0);
    rig.after(2.0).await;
    assert_eq!(rig.listed(), "listed a:Active");
}

// Starting one.

#[tokio::test(start_paused = true)]
async fn a_name_in_use_is_tried_once_more_with_eight_characters_and_then_told() {
    for (second, line) in [
        (Ok(CODE), "started 1 anna-3fa9c1d2 483921"),
        (Err(StartError::NameInUse), "not started 1 NameInUse"),
    ] {
        let rig = Rig::new();
        rig.play
            .change(|world| world.starts = [Err(StartError::NameInUse), second].into());
        rig.starts(1);
        let lines = rig.after(0.1).await;
        assert_eq!(lines[0], line);
        for one in ["anna-3fa9", "anna-3fa9c1d2"] {
            let asked = format!("start {one} as Some(\"Dana\")");
            assert_eq!(rig.play.count(&asked), 1, "{one}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_start_that_comes_to_nothing_says_why() {
    let late = |ended| StartError::Late { ended };
    let error = || std::io::Error::other("made up");
    for (failed, line) in [
        (StartError::OtherVersion, "OtherVersion"),
        (StartError::Silent, "Silent"),
        (StartError::Told("why\nnot".into()), "why\u{fffd}not"),
        (StartError::Program(error()), "made up"),
        (
            late(Ok(())),
            "the session process did not answer in time; try a new invite",
        ),
        (
            late(Err(error())),
            "the session process did not answer in time; try a new invite (it could not be \
             ended: made up)",
        ),
    ] {
        let rig = Rig::new();
        rig.play.change(|world| world.starts.push_back(Err(failed)));
        rig.starts(7);
        assert_eq!(rig.after(0.1).await, [format!("not started 7 {line}")]);
    }
}

/// Nobody would see the session, and nobody end it.
#[tokio::test(start_paused = true)]
async fn a_start_that_was_given_up_leaves_no_session() {
    // While it is under way: its process is ended with it.
    let rig = Rig::new();
    rig.starts(1);
    rig.after(0.1).await;
    rig.orders(HelperOrder::CancelStart { number: 1 });
    assert!(rig.after(0.1).await.is_empty());
    assert_eq!(rig.play.count("gave up anna-3fa9"), 1);
    // By another one.
    rig.starts(2);
    rig.after(0.1).await;
    rig.starts(3);
    rig.after(0.1).await;
    assert_eq!(rig.play.count("gave up anna-3fa9"), 2);
    // Just when it had succeeded.
    rig.written.paper().wants_no_start = true;
    rig.play.change(|world| world.starts.push_back(Ok(CODE)));
    assert_eq!(rig.after(0.1).await, ["started 3 anna-3fa9 483921"]);
    assert_eq!(rig.play.count("end anna-3fa9"), 1);
}

// The relay.

const TOKEN: &str = "made-up-token";

fn entered(relay: &str) -> RelaySetup {
    RelaySetup {
        relay: RelayUrl::parse(relay).unwrap(),
        access_token: Some(AccessToken::parse(TOKEN).unwrap()),
    }
}

const ONE: &str = "ws://127.0.0.1:1";
const OTHER: &str = "ws://127.0.0.1:2";

fn checks(rig: &Rig, number: u64, relay: &str) {
    let setup = entered(relay);
    rig.orders(HelperOrder::Check { number, setup });
}

/// What the task still has of it comes back with this order.
async fn has_nothing_of(rig: &Rig, number: u64) {
    let before = rig.lines().len();
    rig.orders(HelperOrder::StoreNow { number });
    assert_eq!(rig.after(0.1).await[before..], ["not stored"]);
}

#[tokio::test(start_paused = true)]
async fn the_entered_pair_is_gone_after_the_answer_the_cancel_and_the_next_check() {
    for (outcome, line) in [
        (Checked::Registered, format!("registered 1 {ONE} stored")),
        (Checked::Unauthorized, "checked 1 Unauthorized".to_owned()),
        (Checked::NotARelay, "checked 1 NotARelay".to_owned()),
        (
            Checked::CertificateNotTrusted,
            "checked 1 CertificateNotTrusted".to_owned(),
        ),
    ] {
        let rig = Rig::new();
        rig.play.change(|world| world.checks.push_back(outcome));
        checks(&rig, 1, ONE);
        assert_eq!(rig.after(0.1).await, [line]);
        has_nothing_of(&rig, 1).await;
    }
    let rig = Rig::new();
    checks(&rig, 1, ONE);
    rig.after(0.1).await;
    rig.orders(HelperOrder::Drop { number: 1 });
    rig.after(0.1).await;
    // The connection as well.
    assert_eq!(rig.play.count(&format!("gave up {ONE}")), 1);
    has_nothing_of(&rig, 1).await;
    checks(&rig, 2, ONE);
    rig.after(0.1).await;
    checks(&rig, 3, OTHER);
    rig.after(0.1).await;
    assert_eq!(rig.play.count(&format!("gave up {ONE}")), 2);
    has_nothing_of(&rig, 2).await;
    rig.orders(HelperOrder::StoreUnchecked { number: 3 });
    let stored = format!("store {OTHER} Some(\"{TOKEN}\")");
    assert_eq!(rig.after(0.1).await.last(), Some(&stored));
    has_nothing_of(&rig, 3).await;
}

#[tokio::test(start_paused = true)]
async fn what_could_not_be_asked_or_stored_yet_is_kept_until_it_is_wanted() {
    let rig = Rig::new();
    rig.written.paper().disk_is_busy = true;
    let not_asked = Checked::NotAsked(Trouble::NoAnswer);
    rig.play
        .change(|world| world.checks = [not_asked, Checked::Registered].into());
    checks(&rig, 1, ONE);
    assert_eq!(rig.after(0.1).await, ["checked 1 NotAsked(NoAnswer)"]);
    rig.orders(HelperOrder::Again { number: 1 });
    rig.after(0.1).await;
    rig.orders(HelperOrder::StoreNow { number: 1 });
    assert_eq!(
        rig.after(0.1).await[1..],
        [
            format!("registered 1 {ONE} kept"),
            format!("store {ONE} Some(\"{TOKEN}\")")
        ]
    );
}

// The approval and the log.

#[tokio::test(start_paused = true)]
async fn the_log_is_looked_for_once_at_the_approval_and_never_again() {
    let rig = Rig::new();
    rig.play.change(|world| world.starts.push_back(Ok(CODE)));
    log_of(&rig.play, "anna-3fa9", [opened(), command("sh")]);
    rig.starts(1);
    rig.after(0.1).await;
    rig.views("anna-3fa9");
    rig.after(5.0).await;
    assert_eq!(rig.play.count("log anna-3fa9"), 0, "nothing is approved");
    // Another screen, and a host: nobody sees the session.
    rig.orders(HelperOrder::InView(None));
    rig.orders(HelperOrder::Polls(false));
    rig.after(0.1).await;
    rig.play.of("anna-3fa9", |one| {
        (one.state, one.has) = (State::Active, HasLog::Of(1));
    });
    let lines = rig.after(5.0).await;
    assert_eq!(lines.last().unwrap(), "waited anna-3fa9 Approved");
    assert_eq!(rig.play.count("log anna-3fa9"), 0, "nobody sees it");
    rig.views("anna-3fa9");
    let before = lines.len();
    let lines = rig.after(0.1).await;
    let shown = [
        "is anna-3fa9 Some(Active) Some(\"483921\")",
        "log anna-3fa9 One",
        "records anna-3fa9 [0]",
    ];
    assert_eq!(lines[before..], shown);
    let look = "open anna-3fa9 of 3fa9c1d2000102030405060708090a0b key with 483921";
    assert_eq!(rig.play.count(look), 1);
    // It is read on with each view, and no other is looked for.
    for _ in 0..3 {
        rig.orders(HelperOrder::InView(None));
        rig.after(3.0).await;
        rig.views("anna-3fa9");
        rig.after(3.0).await;
    }
    assert_eq!(rig.play.count(look), 1);
    rig.play.of("anna-3fa9", |one| one.has = HasLog::Of(2));
    let lines = rig.after(1.0).await;
    assert_eq!(lines.last().unwrap(), "records anna-3fa9 [1]");
}

#[tokio::test(start_paused = true)]
async fn a_session_of_another_run_gets_its_one_look_when_it_is_first_shown() {
    let rig = Rig::new();
    at_work(&rig.play, "a", [opened()], 1);
    at_work(&rig.play, "b", [opened()], 1);
    rig.play.change(|world| world.logs.remove(&name("b")));
    rig.after(5.0).await;
    assert_eq!(rig.play.count("log a"), 0);
    rig.views("a");
    let lines = rig.after(0.1).await;
    assert_eq!(lines[1..], ["log a One", "records a [0]"]);
    assert_eq!(rig.play.count("open a of other with 483921"), 1);
    // The answer that there is none is as final.
    rig.views("b");
    let lines = rig.after(0.1).await;
    assert_eq!(lines.last().unwrap(), "log b None");
    let asked = rig.play.count("log a");
    rig.after(10.0).await;
    assert_eq!(rig.play.count("open b of other with 483921"), 1);
    assert_eq!(rig.play.count("log b"), 1);
    assert_eq!(rig.play.count("log a"), asked, "it is not in view");
}

/// A process that is busy, or has no log yet, can have one later. One that does not know
/// the question never has.
#[tokio::test(start_paused = true)]
async fn a_process_that_names_no_log_now_is_asked_again() {
    let rig = Rig::new();
    at_work(&rig.play, "a", [opened()], 1);
    rig.play.of("a", |one| one.has = HasLog::NotNow);
    rig.views("a");
    let lines = rig.after(4.5).await;
    assert_eq!(lines, ["is a Some(Active) Some(\"483921\")"]);
    assert_eq!(rig.play.count("log a"), 5);
    rig.play.of("a", |one| one.has = HasLog::Of(1));
    assert_eq!(rig.after(1.0).await[1..], ["log a One", "records a [0]"]);

    let rig = Rig::new();
    at_work(&rig.play, "a", [opened()], 1);
    rig.play.of("a", |one| one.has = HasLog::Unknown);
    rig.views("a");
    assert_eq!(rig.after(5.0).await[1..], ["log a None"]);
    assert_eq!(rig.play.count("log a"), 1);
}

/// Also while no answer comes, which is no fault of the log.
#[tokio::test(start_paused = true)]
async fn records_are_shown_as_far_as_the_process_has_named_them() {
    let rig = Rig::new();
    let records = [opened(), command("sh"), command("sh"), command("sh")];
    at_work(&rig.play, "a", records, 1);
    rig.play.change(|world| world.at_once = Some(1));
    rig.views("a");
    let lines = rig.after(5.0).await;
    assert_eq!(lines[1..], ["log a One", "records a [0]"]);
    rig.play.of("a", |one| one.has = HasLog::NotNow);
    assert_eq!(rig.after(5.0).await, lines);
    rig.play.of("a", |one| one.has = HasLog::Of(3));
    let more = rig.after(1.0).await;
    assert_eq!(more[3..], ["records a [1] and more", "records a [2]"]);
    // It names fewer than it did, or the file is another.
    rig.play.of("a", |one| one.has = HasLog::Of(2));
    let stopped = rig.after(1.0).await;
    assert_eq!(stopped[5..], ["log stops a /logs/a.jsonl"]);
    let asked = rig.play.count("log a");
    rig.play.of("a", |one| one.has = HasLog::Of(4));
    assert_eq!(rig.after(5.0).await, stopped);
    assert_eq!(rig.play.count("log a"), asked, "it is read on");
}

#[tokio::test(start_paused = true)]
async fn a_record_no_session_process_writes_stops_the_log_and_names_its_path() {
    let rig = Rig::new();
    let records = [opened(), command("sh"), command("no-shell"), command("sh")];
    at_work(&rig.play, "a", records, 4);
    rig.views("a");
    assert_eq!(
        rig.after(5.0).await[1..],
        [
            "log a One",
            "records a [0, 1] and more",
            "log stops a /logs/a.jsonl"
        ]
    );
}

/// Nothing comes after the record that says that it is over, and nothing of that is shown.
#[tokio::test(start_paused = true)]
async fn a_log_that_goes_on_behind_its_closing_record_stops_there() {
    let rig = Rig::new();
    let records = [opened(), closed("host disconnected"), command("sh")];
    at_work(&rig.play, "a", records, 3);
    rig.views("a");
    let lines = rig.after(5.0).await;
    let stops = "log stops a /logs/a.jsonl";
    assert_eq!(lines[1..], ["log a One", "records a [0] and more", stops]);
}

/// Lets so much time pass while a thread is held, where the clock does not go on by itself.
async fn passes(secs: u64) {
    for _ in 0..secs {
        tokio::time::advance(Duration::from_secs(1)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }
}

/// A folder in the network can take for ever. It costs a session one thread and its work
/// view, and the others nothing.
#[tokio::test(start_paused = true)]
async fn a_disk_that_is_stuck_takes_one_thread_of_a_session_and_its_log() {
    for (reads, begun, line) in [
        (false, "open a of other with 483921", "log a None"),
        (true, "read a", "log stops a /logs/a.jsonl"),
    ] {
        let rig = Rig::new();
        at_work(&rig.play, "a", [opened(), command("sh")], 1);
        if reads {
            rig.views("a");
            rig.after(0.5).await;
        }
        rig.play.change(|world| world.disk_is_stuck = true);
        let before = rig.play.count(begun);
        rig.views("a");
        rig.play.of("a", |one| one.has = HasLog::Of(2));
        for _ in 0..5 {
            passes(1).await;
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(rig.play.count(begun), before + 1, "{begun}");
        assert!(!rig.lines().contains(&line.to_owned()));
        let lists = rig.play.count("list");
        passes(30).await;
        assert!(rig.play.count("list") > lists + 10, "it holds up the rest");
        assert_eq!(rig.lines().last().unwrap(), line);
        passes(30).await;
        assert_eq!(rig.play.count(begun), before + 1, "{begun}");
        rig.play.change(|world| world.disk_is_stuck = false);
    }
}

/// The model takes them under its lock.
#[tokio::test(start_paused = true)]
async fn a_long_log_is_told_in_portions() {
    let rig = Rig::new();
    let many = std::iter::once(opened()).chain((0..600).map(|_| command("sh")));
    at_work(&rig.play, "a", many, 601);
    let long = Record::CommandStarted {
        seq: 1,
        shell: "sh".to_owned(),
        text: "x".repeat(700_000),
        text_sha256: String::new(),
    };
    let longs = std::iter::once(opened()).chain((0..4).map(|_| long.clone()));
    at_work(&rig.play, "b", longs, 5);
    for (one, sizes) in [("a", vec![256, 256, 89]), ("b", vec![3, 2])] {
        rig.views(one);
        let lines = rig.after(0.1).await;
        let begin = format!("records {one}");
        let told = lines.iter().filter(|line| line.starts_with(&begin));
        let told: Vec<_> = told.map(|line| line.split(',').count()).collect();
        assert_eq!(told, sizes);
    }
}

#[tokio::test(start_paused = true)]
async fn an_elevated_app_asks_for_no_log_and_no_note() {
    let rig = Rig::over(Play::new(), true);
    at_work(&rig.play, "a", [opened()], 1);
    let note = (ErrorKind::Lost, "why".to_owned());
    rig.play.change(|world| world.notes.insert(name("a"), note));
    rig.views("a");
    rig.after(5.0).await;
    rig.play.is_gone("a");
    let lines = rig.after(5.0).await;
    assert_eq!(lines, ["is a Some(Active) Some(\"483921\")", "over a"]);
    for what in ["log a", "note a"] {
        assert_eq!(rig.play.count(what), 0, "{what}");
    }
}

// How one ends.

const HERE: &str = "the session was disconnected";

#[tokio::test(start_paused = true)]
async fn the_reason_of_an_end_is_looked_for_in_the_designs_order() {
    let note = |play: &Play| {
        let note = (ErrorKind::Lost, "the host ended the session".to_owned());
        play.change(|world| world.notes.insert(name("a"), note));
    };
    let has_closed = |play: &Play| {
        log_of(play, "a", [opened(), closed("connection lost")]);
    };
    for (case, last) in [
        // The process says it, whatever else is there.
        (0, "over a LogNotWritten None"),
        // It is gone, and its log does.
        (1, "over a ConnectionLost None"),
        // Neither does.
        (2, "over a ByHost None"),
        // Nothing does.
        (3, "over a"),
    ] {
        let rig = Rig::new();
        at_work(&rig.play, "a", [opened()], 1);
        rig.views("a");
        rig.after(0.5).await;
        if case < 3 {
            note(&rig.play);
        }
        if case < 2 {
            has_closed(&rig.play);
            rig.play.of("a", |one| {
                one.has = HasLog::Closed(2);
                one.is_slow_to_say_how = true;
            });
            rig.after(1.0).await;
        }
        if case == 0 {
            rig.play.of("a", |one| {
                one.state = State::Ended;
                one.is_slow_to_say_how = false;
                one.why = (
                    ErrorKind::Lost,
                    "the audit log could not be written".to_owned(),
                );
            });
        } else {
            rig.play.is_gone("a");
        }
        let lines = rig.after(1.5).await;
        assert_eq!(lines.last().unwrap(), last, "{case}: {lines:?}");
        assert!(!lines.iter().any(|line| line.contains("stops")), "{case}");
        let looked = usize::from(case >= 2);
        assert_eq!(rig.play.count("note a"), looked, "{case}");
    }
}

/// Nobody looked at the session, and the note is for who did.
#[tokio::test(start_paused = true)]
async fn the_note_of_a_session_that_was_never_in_view_is_not_read() {
    let rig = Rig::new();
    rig.play.change(|world| world.starts.push_back(Ok(CODE)));
    rig.starts(1);
    rig.after(0.5).await;
    let note = (ErrorKind::Lost, "why".to_owned());
    rig.play
        .change(|world| world.notes.insert(name("anna-3fa9"), note));
    rig.play.is_gone("anna-3fa9");
    let lines = rig.after(3.0).await;
    assert_eq!(lines[1..], ["over anna-3fa9"]);
    assert_eq!(rig.play.count("note anna-3fa9"), 0);
}

/// What no line of ours says is shown as it is said.
#[tokio::test(start_paused = true)]
async fn a_reason_that_nobody_knows_is_told_in_its_words() {
    let rig = Rig::new();
    rig.play.change(|world| world.starts.push_back(Ok(CODE)));
    rig.starts(1);
    rig.after(0.5).await;
    rig.play.of("anna-3fa9", |one| {
        (one.state, one.why) = (State::Ended, (ErrorKind::Refused, "no\u{1b}[2J".to_owned()));
    });
    let lines = rig.after(0.5).await;
    assert_eq!(
        lines[1..],
        ["over anna-3fa9 Unknown Some(\"no\u{fffd}[2J\")"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_closing_record_while_the_session_is_active_stops_the_log() {
    let rig = Rig::new();
    at_work(&rig.play, "a", [opened(), closed("host disconnected")], 2);
    rig.views("a");
    let lines = rig.after(5.0).await;
    let stops = "log stops a /logs/a.jsonl";
    assert_eq!(lines[1..], ["log a One", "records a [0]", stops]);
    // Nor is it the reason of the end.
    rig.play.is_gone("a");
    assert_eq!(rig.after(5.0).await[4..], ["over a"]);
}

#[tokio::test(start_paused = true)]
async fn an_active_status_from_before_the_closing_record_stops_nothing() {
    let rig = Rig::new();
    at_work(&rig.play, "a", [opened(), closed("host disconnected")], 1);
    rig.views("a");
    rig.after(0.5).await;
    // One is asked, and answers late that it was active then.
    rig.play.of("a", |one| one.is_slow_to_say_how = true);
    rig.after(1.0).await;
    rig.play.of("a", |one| one.has = HasLog::Closed(2));
    rig.after(1.1).await;
    rig.play.of("a", |one| {
        (one.state, one.is_slow_to_say_how) = (State::Ended, false);
    });
    let lines = rig.after(1.0).await;
    assert_eq!(
        lines[2..],
        ["records a [0]", "records a [1]", "over a ByHost None"]
    );
}

/// The process names its log to the end, and what it did last is shown.
#[tokio::test(start_paused = true)]
async fn the_last_records_are_shown_before_the_end_is_told() {
    let rig = Rig::new();
    let records = [opened(), command("sh"), closed("helper disconnected")];
    at_work(&rig.play, "a", records, 1);
    rig.views("a");
    rig.after(0.5).await;
    // Its log is read once more before it says that it is over, and is not closed then.
    rig.play.of("a", |one| {
        (one.state, one.is_slow_to_say_how) = (State::Ended, true);
        one.why = (ErrorKind::NotActive, HERE.to_owned());
    });
    rig.after(0.7).await;
    rig.play.of("a", |one| {
        (one.has, one.is_slow_to_say_how) = (HasLog::Closed(3), false);
    });
    let lines = rig.after(0.1).await;
    assert_eq!(
        lines[3..],
        ["records a [1]", "records a [2]", "over a Here None"]
    );
    // It is asked no more often than it takes.
    assert!(rig.play.count("log a") <= 4);
}

#[tokio::test(start_paused = true)]
async fn a_session_that_ends_between_approval_and_look_has_no_log() {
    let rig = Rig::new();
    rig.play.change(|world| world.starts.push_back(Ok(CODE)));
    rig.starts(1);
    rig.after(0.1).await;
    rig.views("anna-3fa9");
    rig.after(0.5).await;
    rig.play.of("anna-3fa9", |one| one.state = State::Active);
    rig.after(0.1).await;
    rig.play.of("anna-3fa9", |one| one.state = State::Ended);
    let lines = rig.after(1.5).await;
    let at = lines.iter().position(|line| line == "log anna-3fa9 None");
    let over = lines.iter().position(|line| line.starts_with("over"));
    assert!(at.is_some() && at < over, "{lines:?}");
}

/// The person is not left with a screen that says nothing.
#[tokio::test(start_paused = true)]
async fn an_end_without_a_word_is_told_after_a_second_and_its_reason_within_ten() {
    let rig = Rig::new();
    at_work(&rig.play, "a", [opened()], 1);
    rig.views("a");
    rig.after(0.5).await;
    rig.play.of("a", |one| {
        // Over, and says nothing more.
        (one.state, one.is_slow_to_say_how) = (State::Ended, true);
    });
    rig.after(1.0).await;
    let since = Instant::now();
    rig.play.change(|world| {
        let one = world.sessions.get_mut(&name("a")).unwrap();
        one.is_slow_to_say_how = false;
    });
    tokio::task::yield_now().await;
    while rig.play.count("wait a") < 1 {
        tokio::task::yield_now().await;
    }
    rig.play.of("a", |one| one.is_stuck = true);
    rig.after(20.0).await;
    let lines = rig.lines();
    assert!(lines.contains(&"over a".to_owned()), "{lines:?}");
    let after = |line| (rig.at(line) - since).as_secs_f64();
    let (told, over) = (after("is a None None"), after("over a"));
    assert!(told < 2.5 && told < over && over < 12.0, "{told} {over}");
}

#[tokio::test(start_paused = true)]
async fn an_end_that_was_ordered_is_answered_as_it_was() {
    let other = "over a ByHost None";
    for (failed, line) in [
        (None, "end a Ok(())"),
        (Some(IpcError::Protocol), "end a Err(OtherVersion)"),
        (Some(IpcError::Lost), "end a Err(NoAnswer)"),
    ] {
        let rig = Rig::new();
        let again = failed.is_some();
        rig.play.has("a", played(State::Active));
        rig.play.of("a", |one| one.end_fails = failed);
        rig.after(0.5).await;
        rig.orders(HelperOrder::End(name("a")));
        assert_eq!(rig.after(0.1).await, [line]);
        // It can be told again.
        if again {
            rig.orders(HelperOrder::End(name("a")));
            assert_eq!(rig.after(0.1).await[1..], ["end a Ok(())"]);
        }
    }
    // It was over already: that is no end of ours.
    let rig = Rig::new();
    rig.orders(HelperOrder::End(name("a")));
    assert_eq!(rig.after(0.1).await, ["over a"]);
    // And the host was first.
    let rig = Rig::new();
    at_work(&rig.play, "a", [opened()], 1);
    rig.views("a");
    rig.after(0.5).await;
    let note = (ErrorKind::Lost, "the host ended the session".to_owned());
    rig.play.change(|world| world.notes.insert(name("a"), note));
    rig.orders(HelperOrder::End(name("a")));
    assert_eq!(rig.after(0.4).await.last().unwrap(), other);
}

/// It can be saying something at the moment when another one gets its name.
#[test]
fn nothing_is_heard_of_a_session_whose_name_another_one_has() {
    let written = Written::default();
    let voice = super::session::Voice::new(written.clone());
    let says = || {
        let name = name("a");
        voice.clone().says(HelperReport::Over { name, why: None });
    };
    says();
    voice.ends();
    says();
    assert_eq!(written.paper().lines.len(), 1);
}

/// A session of the name that runs no more is over before the new one is told.
#[tokio::test(start_paused = true)]
async fn a_start_ends_what_had_its_name_before() {
    let rig = Rig::new();
    let stuck = Played {
        is_stuck: true,
        ..played(State::Active)
    };
    rig.play.has("anna-3fa9", stuck);
    rig.views("anna-3fa9");
    rig.after(0.5).await;
    rig.play.change(|world| world.starts.push_back(Ok(CODE)));
    rig.starts(1);
    let lines = rig.after(0.1).await;
    assert_eq!(lines, ["over anna-3fa9", "started 1 anna-3fa9 483921"]);
}
