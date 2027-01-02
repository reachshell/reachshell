//! The driver: holds the model against a host of the host core.
//!
//! One task takes the events of the host, lets the time pass once a second and
//! carries out what the model asks for. The window's thread calls [`Driver`],
//! which waits for nothing but the model's lock, and gets a copy to draw from.
//!
//! What must hold, whatever the window's thread does:
//!
//! - **The driver never waits for the window**: neither for a place in its channel
//!   nor for the function that wakes it, which runs on a thread of its own. So
//!   events are taken and ticks come while the window hangs, and the watch over
//!   its frames can end the session.
//! - **The model's lock is held for one thing at a time**: one event, one action,
//!   one tick or one copy of at most [`FRAME_ROWS`](crate::FRAME_ROWS) rows. The
//!   longest is the event of a command, whose text can have 1 MiB. Whoever waits is
//!   next, so an action or a tick waits for one of them and not for a backlog.
//! - **Every time is taken under that lock**, so the model never sees one that is
//!   older than the last.
//! - **[`Driver::disconnect_now`] takes only the lock of the host's place**, which
//!   nobody holds while doing anything.
//!
//! If the task fails, by a panic of the model over an event, nothing ticks any more
//! and no window could be watched. The host is then disconnected, the screen says
//! that it ended, and no other can be started: closing is what is left. A lock that
//! was held by whoever panicked is taken all the same, so every method of
//! [`Driver`] does what it says also after that, with the model as the panic left
//! it. Whether the program goes on at all after a panic is for the embedding
//! program to say.
//!
//! Beside it runs the helper's task ([`HelpersTask`]), which looks after the sessions of a
//! helper and gets its orders through a place of their own ([`Orders`]). It waits for
//! nothing here but the model's lock. If it fails, whatever a person waits for is answered
//! as not done, and the host's side goes on.
//!
//! The order of the locks is gate, model, place. No lock is held while a host is
//! disconnected or the window is woken.

mod for_window;
mod hosts;
#[cfg(test)]
mod tests;

use std::ops::Range;
use std::pin::pin;
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use reach_client::Checked;
use reach_host::{Decision, HostError, HostEvent, HostHandle};
use reach_proto::setup::RelaySetup;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{Interval, MissedTickBehavior, interval_at, sleep, sleep_until, timeout};

use crate::helping::{HelpersTask, Lost, Orders, ToModel, lost};
use crate::{
    Action, App, CLOSE_TIMEOUT, Effect, Frame, HelperOrder, HelperReport, Helpers, Presence,
    Report, SessionName,
};
use for_window::ForWindow;
pub use hosts::{Events, Hosts, NoHosts, RealHosts};

/// How often the driver lets time pass for the model.
pub const TICK: Duration = Duration::from_secs(1);

/// Orders that wait for the task, which takes them before anything else. Of one
/// host there are at most three: its start, one answer to its request, and that it
/// is to close, which is said once however often the person presses.
const ORDERS: usize = 8;

/// The app with its host. Cheap to clone; every clone is the same app.
#[derive(Clone)]
pub struct Driver(Arc<Shared>);

impl Driver {
    /// Drives this app. Needs a tokio runtime with time enabled, and for real hosts
    /// with I/O, that lives until [`wait_closed`](Self::wait_closed) has returned.
    ///
    /// `to_window` gets the effects the window carries out; the window has to take
    /// all that wait before it reports a frame as drawn. `wake` asks the window to
    /// look: for them, and for a new [`frame`](Self::frame). It is called on a
    /// thread of its own, so it may block, and calls it has no time for are one.
    ///
    /// `helpers` is asked by a task of its own, the helper's, which shares nothing with
    /// the host's but the model.
    #[must_use]
    pub fn spawn<H: Hosts, P: Helpers>(
        app: App,
        hosts: H,
        helpers: P,
        setup: Option<RelaySetup>,
        to_window: mpsc::Sender<Effect>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let elevated = app.is_elevated();
        let (shared, orders) = Shared::new(app, setup, to_window, wake);
        let shared = Arc::new(shared);
        let helpers = HelpersTask::new(
            helpers,
            shared.clone(),
            shared.for_helpers.clone(),
            elevated,
        );
        let helpers = tokio::spawn(helpers.run());
        tokio::spawn(AfterHelpers(shared.clone()).run(helpers));
        let task = tokio::spawn(Task::new(shared.clone(), orders).run(hosts));
        tokio::spawn(AfterTask(shared.clone()).run(task));
        Self(shared)
    }

    /// What the window draws now, with these rows of the live view, or those of
    /// them that there are: at most [`FRAME_ROWS`](crate::FRAME_ROWS).
    #[must_use]
    pub fn frame(&self, rows: Range<usize>) -> Frame {
        let (model, _) = self.0.model();
        Frame::of(&model.app, rows)
    }

    /// Takes what a person did, or what the window says of itself. A disconnect
    /// has killed everything when this returns, for which it can take a second, as
    /// [`HostHandle::disconnect_now`] says.
    pub fn act(&self, action: Action) {
        self.0.change(|model, now| {
            if let Action::Window(presence) = action {
                model.presence_is(presence);
            }
            model.app.action(action, now)
        });
    }

    /// The window drew the [`Frame`] of this revision, and this is what the system
    /// says of the window. Every frame says so. It does not wake the window.
    pub fn drawn(&self, revision: u64, presence: Presence) {
        let (mut model, now) = self.0.model();
        model.presence_is(presence);
        model.drew_since_back = presence == Presence::Asked;
        model.app.drawn(revision, presence, now);
    }

    /// Takes what came of an effect the window carried out. How a host ended is
    /// nothing the window can know, so such a report is not taken: it would open
    /// the way to a second host beside one that runs.
    ///
    /// Nor does it take what the helper's task reports, which is of another type:
    ///
    /// ```compile_fail,E0308
    /// # fn window(driver: &reach_app::Driver) {
    /// driver.report(reach_app::HelperReport::Listed(Vec::new()));
    /// # }
    /// ```
    pub fn report(&self, report: Report) {
        match report {
            Report::StartFailed(_) | Report::HostClosed { .. } => {}
            Report::LanguageStored(_)
            | Report::FolderShown(_)
            | Report::SetupStored(_)
            | Report::SetupForgotten { .. }
            | Report::Elevation(_)
            | Report::HelperNameStored(_)
            | Report::CommandLineIs(_)
            | Report::CommandLineSetUp(_)
            | Report::CommandLineRemoved(_) => {
                self.0.change(|model, now| model.app.report(report, now));
            }
        }
    }

    /// The setup text for the next host. The window sets it when it has carried out
    /// [`Effect::StoreSetup`] or [`Effect::ForgetSetup`], before it reports so: until
    /// then the model starts none.
    pub fn set_setup(&self, setup: Option<RelaySetup>) {
        self.0.model().0.setup = setup.map(Arc::new);
    }

    /// Disconnects the host there is, or drops the one that is starting: from any
    /// thread, any number of times, also in a panic hook or while the process
    /// exits, whatever the model or the window does at that moment. See
    /// [`HostHandle::disconnect_now`] for what it waits for.
    pub fn disconnect_now(&self) {
        self.0.disconnect_now();
    }

    /// Blocks until there is no host any more, for at most `limit`. Whether that is
    /// so. It tells no host to end: call [`disconnect_now`](Self::disconnect_now)
    /// first. Not for a thread of the runtime.
    #[must_use]
    pub fn wait_closed(&self, limit: Duration) -> bool {
        let place = lock(&self.0.place);
        let (place, _) = self
            .0
            .is_empty
            .wait_timeout_while(place, limit, |place| !matches!(place.slot, Slot::Empty))
            .unwrap_or_else(PoisonError::into_inner);
        matches!(place.slot, Slot::Empty)
    }

    /// Whether there is a host, or one that is starting or ending.
    #[must_use]
    pub fn has_host(&self) -> bool {
        !matches!(lock(&self.0.place).slot, Slot::Empty)
    }
}

/// Also after a panic of whoever held it: a session must stay in sight and be
/// ended by its Disconnect all the same.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Which host something is said of. One that is over must never be taken for the
/// one after it.
#[derive(Clone, Copy, PartialEq, Eq)]
struct HostNumber(u64);

/// The one place for a host.
struct Place {
    /// Of the host in it, or of the last one.
    number: HostNumber,
    slot: Slot,
    /// Whether the task was told that this host is to close.
    closing: bool,
}

enum Slot {
    Empty,
    /// Its start is under way.
    Starting,
    Running(HostHandle),
    /// Its start is under way, and it is to end as soon as it is there; or it is
    /// closed, and only its last event is not in the model yet.
    Ended,
}

/// What the task is to do.
enum Order {
    Start(HostNumber, Arc<RelaySetup>),
    Decide(Decision),
    /// This host was told to end. From now on it has [`CLOSE_TIMEOUT`].
    Closing(HostNumber),
}

/// What telling the host to end came to.
enum Told {
    /// It is to be disconnected, once no lock is held.
    Running(HostHandle),
    /// Its start is dropped, or was already.
    Starting,
    /// There is none.
    Nobody,
}

struct Model {
    app: App,
    setup: Option<Arc<RelaySetup>>,
    for_window: ForWindow,
    presence: Presence,
    /// Whether the window drew since the system last began to ask it to. Only then
    /// is a channel it does not empty a sign that it hangs: before that the channel
    /// can have filled while it was away.
    drew_since_back: bool,
}

impl Model {
    fn presence_is(&mut self, presence: Presence) {
        if self.presence != presence {
            self.presence = presence;
            self.drew_since_back = false;
        }
    }
}

struct Shared {
    /// Held while waiting for the model, by whoever is next. A mutex alone goes to
    /// whoever comes at the right moment, and that is the task, which comes back
    /// for its next event at once.
    gate: Mutex<()>,
    model: Mutex<Model>,
    place: Mutex<Place>,
    /// Signalled when the place is empty again.
    is_empty: Condvar,
    to_window: mpsc::Sender<Effect>,
    orders: mpsc::Sender<Order>,
    for_helpers: Arc<Orders>,
    wake: SyncSender<()>,
}

impl Shared {
    fn new(
        app: App,
        setup: Option<RelaySetup>,
        to_window: mpsc::Sender<Effect>,
        wake: impl Fn() + Send + 'static,
    ) -> (Self, mpsc::Receiver<Order>) {
        let (orders, taken) = mpsc::channel(ORDERS);
        // One wake that waits is as good as many.
        let (waker, wakes) = std::sync::mpsc::sync_channel(1);
        // Without the thread nobody wakes the window. It then draws too rarely for a
        // live view, which ends its session: nothing to add here.
        let _ = std::thread::Builder::new()
            .name("wake the window".to_owned())
            .spawn(move || wakes.iter().for_each(|()| wake()));
        let shared = Self {
            gate: Mutex::new(()),
            model: Mutex::new(Model {
                app,
                setup: setup.map(Arc::new),
                for_window: ForWindow::default(),
                presence: Presence::Asked,
                drew_since_back: false,
            }),
            place: Mutex::new(Place {
                number: HostNumber(0),
                slot: Slot::Empty,
                closing: false,
            }),
            is_empty: Condvar::new(),
            to_window,
            orders,
            for_helpers: Arc::default(),
            wake: waker,
        };
        (shared, taken)
    }

    /// The model, and the time. The one place where a time is taken: under the
    /// lock, since one that was taken before waiting for it would be older than
    /// what the model has seen by then.
    fn model(&self) -> (MutexGuard<'_, Model>, Instant) {
        let next = lock(&self.gate);
        let model = lock(&self.model);
        drop(next);
        (model, tokio::time::Instant::now().into_std())
    }

    /// Changes the model and carries out what it asks for.
    fn change(&self, change: impl FnOnce(&mut Model, Instant) -> Vec<Effect>) {
        let (mut model, now) = self.model();
        let before = model.app.revision();
        let effects = change(&mut model, now);
        let (host, sent) = self.carry_out(&mut model, effects, now);
        let changed = sent || model.app.revision() != before;
        drop(model);
        // Here and not by the task: the kill waits for nobody's turn.
        if let Some(host) = host {
            host.disconnect_now();
        }
        if changed {
            // Full means that a wake is on its way.
            let _ = self.wake.try_send(());
        }
    }

    /// Carries out effects, up to those that need no lock to be held: gives the host
    /// to disconnect, and whether the window has something to take. Under the
    /// model's lock, so that what another thread does next finds the host as the
    /// model has it.
    fn carry_out(
        &self,
        model: &mut Model,
        mut effects: Vec<Effect>,
        now: Instant,
    ) -> (Option<HostHandle>, bool) {
        let (mut host, mut sent) = (None, false);
        let closed = |app: &mut App| app.report(Report::HostClosed { in_time: true }, now);
        loop {
            let mut further = Vec::new();
            for effect in effects {
                match effect {
                    Effect::StartHost => {
                        if !self.start(model.setup.clone()) {
                            further.extend(closed(&mut model.app));
                        }
                    }
                    // Lost only if the task is gone, and the host with it.
                    Effect::Decide(decision) => drop(self.order(Order::Decide(decision))),
                    Effect::Disconnect => match self.end() {
                        Told::Running(handle) => host = Some(handle),
                        Told::Starting => {}
                        Told::Nobody => further.extend(closed(&mut model.app)),
                    },
                    Effect::Helper(order) => match self.tell_the_helpers(order) {
                        None => {}
                        Some(Lost::Report(report)) => {
                            further.extend(model.app.helper(report, now));
                        }
                        Some(Lost::Store) => {
                            further.extend(model.app.report(not_stored(), now));
                        }
                    },
                    Effect::WantSetupText => {
                        if let Some(setup) = &model.setup {
                            let text = Effect::CopySetupText(setup.encode());
                            model.for_window.keep(text);
                        }
                    }
                    Effect::CopyInvite(_)
                    | Effect::CopyPath(_)
                    | Effect::CopyText(_)
                    | Effect::FillToken(_)
                    | Effect::CopySetupText(_)
                    | Effect::CopySentence(_)
                    | Effect::StoreHelperName(_)
                    | Effect::ShowFolder(_)
                    | Effect::RaiseWindow
                    | Effect::StoreLanguage(_)
                    | Effect::StoreSetup(_)
                    | Effect::ForgetSetup
                    | Effect::RestartElevated
                    | Effect::LookAtCommandLine
                    | Effect::SetUpCommandLine { .. }
                    | Effect::RemoveCommandLine { .. }
                    | Effect::Exit => model.for_window.keep(effect),
                }
            }
            model.for_window.shows(model.app.screen());
            let offered = model.for_window.offer(&self.to_window);
            sent |= offered.sent;
            if offered.full && model.drew_since_back {
                further.extend(model.app.window_is_full(now));
            }
            if further.is_empty() {
                return (host, sent);
            }
            effects = further;
        }
    }

    /// Gives an order to the task, without waiting. Whether it will be carried out.
    fn order(&self, order: Order) -> bool {
        self.orders.try_send(order).is_ok()
    }

    /// The same for the helper's task. Gives what the order comes to if nobody takes it.
    fn tell_the_helpers(&self, order: HelperOrder) -> Option<Lost> {
        self.for_helpers.gives(order).and_then(|order| lost(&order))
    }

    /// Has a host started with this setup. False if none is: there is no setup, or
    /// a host is there already, which must not lose its place to another.
    fn start(&self, setup: Option<Arc<RelaySetup>>) -> bool {
        let Some(setup) = setup else { return false };
        let mut place = lock(&self.place);
        if !matches!(place.slot, Slot::Empty) {
            return false;
        }
        let number = HostNumber(place.number.0.saturating_add(1));
        if !self.order(Order::Start(number, setup)) {
            return false;
        }
        *place = Place {
            number,
            slot: Slot::Starting,
            closing: false,
        };
        true
    }

    /// See [`Driver::disconnect_now`]. Gives the host, if there is one.
    fn disconnect_now(&self) -> Option<HostHandle> {
        let host = {
            let mut place = lock(&self.place);
            match &place.slot {
                Slot::Running(handle) => Some(handle.clone()),
                Slot::Starting => {
                    place.slot = Slot::Ended;
                    None
                }
                Slot::Empty | Slot::Ended => None,
            }
        };
        if let Some(host) = &host {
            host.disconnect_now();
        }
        host
    }

    /// Tells the host to end, as the model wants it. If the task is over, whoever
    /// comes after it answers.
    fn end(&self) -> Told {
        let mut place = lock(&self.place);
        let told = match &place.slot {
            Slot::Empty => return Told::Nobody,
            Slot::Running(handle) => Told::Running(handle.clone()),
            Slot::Starting | Slot::Ended => {
                place.slot = Slot::Ended;
                Told::Starting
            }
        };
        if !place.closing {
            place.closing = self.order(Order::Closing(place.number));
        }
        told
    }

    /// The start came to a host. False if nobody waits for it any more; it has its
    /// place all the same until it is closed.
    fn arrived(&self, number: HostNumber, host: &HostHandle) -> bool {
        let mut place = lock(&self.place);
        let wanted = matches!(place.slot, Slot::Starting);
        if place.number != number || !(wanted || matches!(place.slot, Slot::Ended)) {
            return false;
        }
        place.slot = Slot::Running(host.clone());
        wanted
    }

    /// Whether this host has the place.
    fn is_there(&self, number: HostNumber) -> bool {
        let place = lock(&self.place);
        place.number == number && !matches!(place.slot, Slot::Empty)
    }

    fn event(&self, number: HostNumber, event: HostEvent) {
        self.change(|model, now| {
            if self.is_there(number) {
                model.app.event(event, now)
            } else {
                Vec::new()
            }
        });
    }

    /// Nothing of this host is running any more, and its last event is in the
    /// model. `failed` is why it did not start, if it did not. Said once of a host:
    /// it has no place afterwards.
    fn closed(&self, number: HostNumber, failed: Option<HostError>) {
        drop(self.take_handle(number));
        self.change(|model, now| {
            if !self.is_there(number) {
                return Vec::new();
            }
            let was = std::mem::replace(&mut lock(&self.place).slot, Slot::Empty);
            self.is_empty.notify_all();
            let report = match (failed, was) {
                (Some(error), Slot::Starting) => Report::StartFailed(error),
                // A start that was dropped is answered as any host that was told to
                // end, whatever came of it.
                _ => Report::HostClosed { in_time: true },
            };
            model.app.report(report, now)
        });
    }

    /// The handle of a host that is closed, to be dropped while no lock is held and
    /// before the place is empty: the last one removes the files of the host's
    /// commands, which can take a while and must be done when the program ends.
    fn take_handle(&self, number: HostNumber) -> Option<HostHandle> {
        let mut place = lock(&self.place);
        if place.number != number || !matches!(place.slot, Slot::Running(_)) {
            return None;
        }
        match std::mem::replace(&mut place.slot, Slot::Ended) {
            Slot::Running(host) => Some(host),
            Slot::Empty | Slot::Starting | Slot::Ended => None,
        }
    }

    /// The task is over: disconnects its host, which is given, and has the screen
    /// say so.
    fn task_ended(&self) -> Option<HostHandle> {
        let host = self.disconnect_now();
        self.change(|model, now| model.app.driver_has_failed(now));
        host
    }

    /// Nothing runs any more, and nobody but the caller could say so. Unlike
    /// [`closed`](Self::closed) it does not look at the place: the task can have
    /// failed after it had emptied it and before the model knew.
    fn nobody_is_left(&self) {
        let number = lock(&self.place).number;
        drop(self.take_handle(number));
        self.change(|model, now| {
            lock(&self.place).slot = Slot::Empty;
            self.is_empty.notify_all();
            model.app.report(Report::HostClosed { in_time: true }, now)
        });
    }

    /// Waits until a host is closed after the task, and says if it takes too long.
    async fn wait_without_task(&self, closed: impl Future<Output = ()>) {
        let mut closed = pin!(closed);
        if timeout(CLOSE_TIMEOUT, &mut closed).await.is_err() {
            let number = lock(&self.place).number;
            self.not_closed(number);
            closed.await;
        }
    }

    /// This host has had its [`CLOSE_TIMEOUT`].
    fn not_closed(&self, number: HostNumber) {
        self.change(|model, now| {
            if self.is_there(number) {
                model.app.report(Report::HostClosed { in_time: false }, now)
            } else {
                Vec::new()
            }
        });
    }

    fn tick(&self) {
        self.change(|model, now| {
            // A window that dropped its end of the channel is closed, whether it
            // said so or not, and a host has nothing to be seen in.
            if self.to_window.is_closed() {
                model.app.action(Action::CloseWindow, now)
            } else {
                model.app.tick(now)
            }
        });
    }
}

fn not_stored() -> Report {
    let why = std::io::Error::from(std::io::ErrorKind::BrokenPipe);
    Report::SetupStored(Err(why.to_string()))
}

impl ToModel for Arc<Shared> {
    fn report(&self, report: HelperReport) {
        self.change(|model, now| model.app.helper(report, now));
    }

    /// In one change, so that the model waits for the disk before that can answer.
    fn registered(&self, number: u64, setup: &RelaySetup) -> bool {
        let mut is_handed_on = false;
        self.change(|model, now| {
            let outcome = Checked::Registered;
            let report = HelperReport::Checked { number, outcome };
            let mut effects = model.app.helper(report, now);
            is_handed_on = model.app.waits_for_the_store();
            if is_handed_on {
                effects.push(Effect::StoreSetup(setup.encode()));
            }
            effects
        });
        is_handed_on
    }

    fn store(&self, setup: &RelaySetup) {
        self.change(|_, _| vec![Effect::StoreSetup(setup.encode())]);
    }

    fn not_stored(&self) {
        self.change(|model, now| model.app.report(not_stored(), now));
    }

    fn started(&self, number: u64, name: SessionName, code: [u8; 6]) -> bool {
        let mut is_wanted = false;
        self.change(|model, now| {
            is_wanted = model.app.waits_for_the_start(number);
            let result = Ok((name, code));
            model
                .app
                .helper(HelperReport::Started { number, result }, now)
        });
        is_wanted
    }
}

/// What comes after the helper's task, which ends only by a panic or with the runtime.
struct AfterHelpers(Arc<Shared>);

impl AfterHelpers {
    async fn run(self, task: JoinHandle<()>) {
        // As for the task of the driver. The rest is done when this is dropped.
        let _ = task.await;
    }
}

/// From here on every order is answered as one that reached nobody, and what was ordered
/// before is now. The model knows what it waits for, but not whether what is to be stored
/// was handed on to the window, which answers it then: it was not if the order waits still.
impl Drop for AfterHelpers {
    fn drop(&mut self) {
        self.0.change(|model, now| {
            let left = self.0.for_helpers.closes();
            let mut effects = model.app.helpers_task_has_failed(now);
            if left
                .iter()
                .any(|order| matches!(lost(order), Some(Lost::Store)))
            {
                effects.extend(model.app.report(not_stored(), now));
            }
            effects
        });
    }
}

/// What the task does beside waiting for the host.
enum Step {
    Order(Order),
    Tick,
    NotClosed,
}

/// What comes after the [`Task`], which ends only by a panic or with the runtime.
struct AfterTask(Arc<Shared>);

impl AfterTask {
    async fn run(self, task: JoinHandle<()>) {
        // Of a panic there is nothing to add to what the panic hook said.
        let _ = task.await;
        let host = self.0.task_ended();
        let ends = async {
            if let Some(host) = host {
                self.0.wait_without_task(host.closed()).await;
            }
            self.0.nobody_is_left();
        };
        // What the window has to do and found no place, `Exit` above all: there is
        // no tick any more that would offer it again.
        let offers = async {
            loop {
                sleep(TICK).await;
                self.0.change(|_, _| Vec::new());
            }
        };
        tokio::join!(ends, offers);
    }
}

/// If the runtime is dropped, and this with it. Whatever was done already is not
/// done again.
impl Drop for AfterTask {
    fn drop(&mut self) {
        self.0.task_ended();
        self.0.nobody_is_left();
    }
}

/// The task of the driver. If it ends, the events of its host are dropped, for
/// which the host core ends the host.
struct Task {
    shared: Arc<Shared>,
    orders: mpsc::Receiver<Order>,
    ticks: Interval,
    /// The start that was asked for.
    asked: Option<(HostNumber, Arc<RelaySetup>)>,
    /// The host this task is at, from its start until it is closed.
    number: Option<HostNumber>,
    host: Option<HostHandle>,
    /// When the host has had its time to close.
    closed_by: Option<tokio::time::Instant>,
}

impl Task {
    fn new(shared: Arc<Shared>, orders: mpsc::Receiver<Order>) -> Self {
        let mut ticks = interval_at(tokio::time::Instant::now() + TICK, TICK);
        // After a gap one tick says as much as all that were missed.
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Self {
            shared,
            orders,
            ticks,
            asked: None,
            number: None,
            host: None,
            closed_by: None,
        }
    }

    async fn run<H: Hosts>(mut self, mut hosts: H) {
        loop {
            let Some((number, setup)) = self.asked.take() else {
                let step = self.step().await;
                self.take(step).await;
                continue;
            };
            self.number = Some(number);
            let failed = match self.meanwhile(hosts.start(&setup)).await {
                Ok((host, events)) => {
                    self.run_host(number, host, events).await;
                    None
                }
                Err(error) => Some(error),
            };
            (self.number, self.host, self.closed_by) = (None, None, None);
            self.shared.closed(number, failed);
        }
    }

    /// From the start of a host until it is closed.
    async fn run_host(&mut self, number: HostNumber, host: HostHandle, mut events: impl Events) {
        if !self.shared.arrived(number, &host) {
            host.disconnect_now();
        }
        self.host = Some(host.clone());
        while let Some(event) = self.meanwhile(events.next_event()).await {
            self.shared.event(number, event);
            // The clock of the ticks goes on only while a worker waits.
            tokio::task::yield_now().await;
        }
        // As a rule it is over. If not, nobody can see what it does.
        host.disconnect_now();
        self.meanwhile(host.closed()).await;
    }

    /// Waits for `what`, and does everything else meanwhile, before it.
    async fn meanwhile<T>(&mut self, what: impl Future<Output = T>) -> T {
        let mut what = pin!(what);
        loop {
            let step = tokio::select! {
                biased;
                step = self.step() => step,
                value = &mut what => return value,
            };
            self.take(step).await;
        }
    }

    /// The next thing to do. Cancel safe.
    async fn step(&mut self) -> Step {
        let closed_by = self.closed_by;
        tokio::select! {
            biased;
            Some(order) = self.orders.recv() => Step::Order(order),
            _ = self.ticks.tick() => Step::Tick,
            () = sleep_until(closed_by.unwrap_or_else(tokio::time::Instant::now)),
                if closed_by.is_some() => Step::NotClosed,
        }
    }

    async fn take(&mut self, step: Step) {
        match step {
            Step::Order(Order::Start(number, setup)) => self.asked = Some((number, setup)),
            Step::Order(Order::Decide(decision)) => {
                if let Some(host) = &self.host {
                    // It waits for nothing.
                    host.decide(decision).await;
                }
            }
            // One can still wait when its host is closed, and would count for the
            // next one.
            Step::Order(Order::Closing(number)) if self.number != Some(number) => {}
            Step::Order(Order::Closing(_)) => {
                self.closed_by
                    .get_or_insert_with(|| tokio::time::Instant::now() + CLOSE_TIMEOUT);
            }
            Step::Tick => self.shared.tick(),
            Step::NotClosed => {
                self.closed_by = None;
                if let Some(number) = self.number {
                    self.shared.not_closed(number);
                }
            }
        }
    }
}
