//! Carries out what the app keeps on the disk or wants to know of it, on a thread of its
//! own: a disk can take its time, and "Disconnect" cannot. One thread and not one for each order,
//! so that of two the later one stays.

use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use reach_app::{Driver, Language, Report, Source, Store, relay_of};
use zeroize::Zeroizing;

use crate::command_line::Places;

/// What is to be kept, or not any more.
pub(crate) enum Keep {
    Language(Language),
    /// What the helper calls themselves. None if they left that open again.
    HelperName(Option<String>),
    Setup(Zeroizing<String>),
    NoSetup,
    /// Nothing is kept: the app is told what there is.
    ALookAtCommandLine,
    CommandLine {
        may_replace: bool,
    },
    NoCommandLine {
        although_other: bool,
    },
}

impl Keep {
    /// Whether this makes one needless that waits before it: the language that was chosen
    /// last counts, and so does the last name, and the last look sees what one before it would have.
    fn takes_the_place_of(&self, other: &Self) -> bool {
        matches!(
            (self, other),
            (Self::Language(_), Self::Language(_))
                | (Self::HelperName(_), Self::HelperName(_))
                | (Self::ALookAtCommandLine, Self::ALookAtCommandLine)
        )
    }
}

/// The hand to the disk. The thread goes on until it has done what waits: with the
/// last clone of this it ends, and the end of the program cuts it off, so whoever
/// ends that [waits for it](Self::finish) first.
#[derive(Clone)]
pub(crate) struct Settings(Arc<Hand>);

struct Hand(Arc<Desk>);

/// Where the orders lie until the thread takes them.
#[derive(Default)]
struct Desk {
    waiting: Mutex<Waiting>,
    changed: Condvar,
}

#[derive(Default)]
struct Waiting {
    /// At most one for the language, one for the helper's name and one look, each the
    /// newest, and one other: of those the app gives none before the answer to the last.
    orders: Vec<Keep>,
    /// Whether the thread is at one that it took.
    is_busy: bool,
    /// Whether no other comes.
    is_last: bool,
}

impl Desk {
    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next order, once there is one. None if no other comes.
    fn next(&self) -> Option<Keep> {
        let mut waiting = self
            .changed
            .wait_while(self.waiting(), |waiting| {
                waiting.orders.is_empty() && !waiting.is_last
            })
            .unwrap_or_else(PoisonError::into_inner);
        waiting.is_busy = !waiting.orders.is_empty();
        // A look comes last: it can hang, and keeps nothing.
        let is_kept = |one: &Keep| !matches!(one, Keep::ALookAtCommandLine);
        let at = waiting.orders.iter().position(is_kept).unwrap_or(0);
        waiting.is_busy.then(|| waiting.orders.remove(at))
    }

    fn is_done(&self) {
        self.waiting().is_busy = false;
        self.changed.notify_all();
    }
}

impl Drop for Hand {
    fn drop(&mut self) {
        self.0.waiting().is_last = true;
        self.0.changed.notify_all();
    }
}

impl Settings {
    /// Every answer goes to `driver`, and so does the setup text.
    ///
    /// # Errors
    ///
    /// The system gives no thread. Nobody would answer the app then.
    pub(crate) fn new(store: Store, driver: Driver, places: Places) -> io::Result<Self> {
        let drives = driver.clone();
        Self::over(driver, move |what| {
            carry_out(&store, &drives, &places, what)
        })
    }

    /// Over whatever carries out an order and gives the answer to it.
    pub(crate) fn over(
        driver: Driver,
        mut carry_out: impl FnMut(Keep) -> Report + Send + 'static,
    ) -> io::Result<Self> {
        let desk = Arc::<Desk>::default();
        let takes = desk.clone();
        std::thread::Builder::new()
            .name("keep the settings".to_owned())
            .spawn(move || {
                while let Some(what) = takes.next() {
                    driver.report(carry_out(what));
                    takes.is_done();
                }
            })?;
        Ok(Self(Arc::new(Hand(desk))))
    }

    /// Has this kept, without waiting for it. A language, a name or a look takes the place
    /// of one that still waits, for whose answer nobody does. Everything else has its turn, and a
    /// look comes after it.
    pub(crate) fn keep(&self, what: Keep) {
        let mut waiting = self.0.0.waiting();
        waiting.orders.retain(|one| !what.takes_the_place_of(one));
        waiting.orders.push(what);
        drop(waiting);
        self.0.0.changed.notify_all();
    }

    /// Blocks until all that was to be kept is, for at most `limit`. Whether that is
    /// so.
    pub(crate) fn finish(&self, limit: Duration) -> bool {
        let has_work = |waiting: &mut Waiting| waiting.is_busy || !waiting.orders.is_empty();
        let desk = &self.0.0;
        let (waiting, waited) = desk
            .changed
            .wait_timeout_while(desk.waiting(), limit, has_work)
            .unwrap_or_else(PoisonError::into_inner);
        drop(waiting);
        !waited.timed_out()
    }
}

fn carry_out(store: &Store, driver: &Driver, places: &Places, what: Keep) -> Report {
    let words = |error: io::Error| error.to_string();
    match what {
        Keep::Language(language) => {
            Report::LanguageStored(store.set_language(language).map_err(words))
        }
        Keep::HelperName(name) => {
            let stored = store.set_helper_name(name.as_deref());
            Report::HelperNameStored(stored.map_err(words))
        }
        Keep::Setup(text) => {
            let stored = store.store(&text).map(|setup| {
                let relay = relay_of(&setup, Source::Stored);
                // Before the report, after which a host can start.
                driver.set_setup(Some(setup));
                relay
            });
            Report::SetupStored(stored.map_err(words))
        }
        Keep::NoSetup => {
            let failed = store.forget().err().map(words);
            // What is in force now is what lies there, whatever was removed.
            let found = store.find();
            let (setup, beside) = found.at_start();
            driver.set_setup(found.into_setup());
            Report::SetupForgotten {
                failed,
                setup,
                beside,
            }
        }
        Keep::ALookAtCommandLine => Report::CommandLineIs(places.look()),
        Keep::CommandLine { may_replace } => {
            let done = places.set_up(may_replace).map_err(words);
            driver.report(Report::CommandLineIs(places.look()));
            Report::CommandLineSetUp(done)
        }
        Keep::NoCommandLine { although_other } => {
            let removed = places.remove(although_other).map_err(words);
            driver.report(Report::CommandLineIs(places.look()));
            Report::CommandLineRemoved(removed)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use reach_app::{
        Action, App, CommandLine, Control, Found, Frame, NoHelpers, RelayAtStart, Screen, Text,
    };
    use tokio::sync::{mpsc, oneshot};

    use super::*;
    use crate::draw::scripted::{NeverStarted, setting_up, settings_that_found, setup};
    use crate::platform::testing::OwnKey;

    const PATIENCE: Duration = Duration::from_secs(60);

    fn store(directory: &Path) -> Store {
        Store::new(Some(directory.to_owned()), None)
    }

    /// An app at Setup, over a disk that is asked as the window asks it.
    struct Rig {
        settings: Settings,
        driver: Driver,
        effects: mpsc::Receiver<reach_app::Effect>,
        _ends: oneshot::Sender<()>,
    }

    impl Rig {
        fn new(store: Store) -> Self {
            Self::over(setting_up(Language::En), store, Places::nowhere())
        }

        fn over(app: App, store: Store, places: Places) -> Self {
            let (to_window, effects) = mpsc::channel(16);
            let (ends, end) = oneshot::channel();
            let driver = Driver::spawn(app, NeverStarted(end), NoHelpers, None, to_window, || {});
            Self {
                settings: Settings::new(store, driver.clone(), places).unwrap(),
                driver,
                effects,
                _ends: ends,
            }
        }

        fn does(&mut self, action: Action) {
            self.driver.act(action);
            while let Ok(effect) = self.effects.try_recv() {
                crate::app::keeps(effect, &self.settings);
            }
        }

        /// Tells the app that a setup is there, which nobody gave the driver, and
        /// asks for help.
        fn starts_a_host_if_it_is_let(&self) -> bool {
            let driver = &self.driver;
            driver.act(Action::PasteSetup(setup().encode()));
            let relay = relay_of(&setup(), Source::Stored);
            driver.report(Report::SetupStored(Ok(relay)));
            let screen = driver.frame(0..0).screen;
            assert!(matches!(screen, Screen::Start(_)), "{screen:?}");
            driver.act(Action::GetHelp);
            driver.has_host()
        }

        async fn until(&self, what: &str, is_so: impl Fn(&Screen) -> bool) -> Frame {
            let looks = async {
                loop {
                    let frame = self.driver.frame(0..0);
                    if is_so(&frame.screen) {
                        return frame;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            let seen = tokio::time::timeout(PATIENCE, looks).await;
            seen.unwrap_or_else(|_| panic!("no {what}"))
        }
    }

    /// From "Continue" to a host that can start, and back with "Forget".
    #[tokio::test]
    async fn a_pasted_setup_is_on_the_disk_and_with_the_driver_when_start_comes() {
        let place = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(store(place.path()));
        rig.does(Action::PasteSetup(setup().encode()));
        rig.until("Start", |screen| matches!(screen, Screen::Start(_)))
            .await;
        let found = store(place.path()).find();
        assert!(matches!(&found, Found::Setup { setup: found, .. } if *found == setup()));
        rig.does(Action::GetHelp);
        assert!(rig.driver.has_host(), "the driver has no setup");
    }

    #[tokio::test]
    async fn what_was_forgotten_is_neither_on_the_disk_nor_with_the_driver() {
        let place = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(store(place.path()));
        rig.does(Action::PasteSetup(setup().encode()));
        rig.until("Start", |screen| matches!(screen, Screen::Start(_)))
            .await;
        rig.does(Action::OpenSettings);
        rig.does(Action::ForgetSetup);
        rig.until(
            "Start without a relay",
            |screen| matches!(screen, Screen::Start(start) if matches!(start.relay, RelayAtStart::Missing)),
        )
        .await;
        rig.does(Action::GetHelp);
        assert!(!rig.driver.has_host());
        assert!(matches!(store(place.path()).find(), Found::Nothing { .. }));
        assert!(!rig.starts_a_host_if_it_is_let());
    }

    #[tokio::test]
    async fn what_cannot_be_stored_is_said_and_no_host_can_start() {
        // No directory at all, as where the system names none.
        let mut rig = Rig::new(Store::new(None, None));
        rig.does(Action::PasteSetup(setup().encode()));
        let frame = rig.until(
            "problem",
            |screen| matches!(screen, Screen::Setup(setup) if !setup.problems.is_empty()),
        );
        let Screen::Setup(shown) = frame.await.screen else {
            unreachable!();
        };
        assert_eq!(shown.problems[0].sentence, Text::SetupNotStored);
        assert!(!rig.starts_a_host_if_it_is_let());
    }

    /// The file beside the program is looked for again, and not only at the start.
    #[tokio::test]
    async fn after_forget_the_file_beside_is_with_the_driver() {
        let (place, program) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let store = Store::new(Some(place.path().into()), Some(program.path().into()));
        let mut rig = Rig::new(store);
        rig.does(Action::PasteSetup(setup().encode()));
        rig.until("Start", |screen| matches!(screen, Screen::Start(_)))
            .await;
        let beside = setup().encode();
        std::fs::write(program.path().join("reachshell-setup.txt"), &*beside).unwrap();
        rig.does(Action::OpenSettings);
        rig.does(Action::ForgetSetup);
        rig.until("Start with the file beside", |screen| {
            matches!(screen, Screen::Start(start)
                if matches!(&start.relay, RelayAtStart::Ready(relay)
                    if relay.source == Source::BesideProgram))
        })
        .await;
        rig.does(Action::GetHelp);
        assert!(rig.driver.has_host(), "the driver has no setup");
    }

    /// Something is left of the text, and what the app goes on with is what is there.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_forget_that_fails_leaves_the_app_with_what_is_there() {
        use std::os::unix::fs::PermissionsExt as _;
        let place = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(store(place.path()));
        rig.does(Action::PasteSetup(setup().encode()));
        rig.until("Start", |screen| matches!(screen, Screen::Start(_)))
            .await;
        rig.does(Action::OpenSettings);
        // Nothing can be removed from it. Root can all the same.
        let folder = place.path().join("reachshell");
        let allow = |mode| {
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        allow(0o500);
        let is_root = std::fs::write(folder.join("x"), "").is_ok();
        rig.does(Action::ForgetSetup);
        assert!(rig.settings.finish(PATIENCE));
        allow(0o700);
        if is_root {
            return;
        }
        let Screen::Settings(shown) = rig.driver.frame(0..0).screen else {
            panic!("not the settings");
        };
        assert_eq!(shown.problems[0].sentence, Text::SetupNotForgotten);
        assert_eq!(shown.relay.unwrap().source, Source::Stored);
        rig.does(Action::LeaveSettings);
        rig.does(Action::GetHelp);
        assert!(rig.driver.has_host(), "the driver has no setup");
    }

    /// However often it is switched while the disk is busy with something else.
    #[tokio::test]
    async fn the_language_that_was_chosen_last_wins_on_a_slow_disk() {
        let rig = Rig::new(Store::new(None, None));
        let (goes_on, waits) = channel::<()>();
        let (tell, told) = channel();
        let settings = Settings::over(rig.driver.clone(), move |what| {
            if let Keep::Language(language) = what {
                tell.send(language).unwrap();
            }
            let _ = waits.recv_timeout(PATIENCE);
            Report::LanguageStored(Ok(()))
        })
        .unwrap();
        settings.keep(Keep::Language(Language::En));
        assert_eq!(told.recv_timeout(PATIENCE), Ok(Language::En));
        for _ in 0..50 {
            settings.keep(Keep::Language(Language::En));
            settings.keep(Keep::Language(Language::De));
        }
        assert!(!settings.finish(Duration::from_millis(1)), "it is busy");
        drop(goes_on);
        assert!(settings.finish(PATIENCE));
        assert_eq!(told.try_iter().collect::<Vec<_>>(), [Language::De]);
    }

    /// A disk that hangs while the settings are opened again and again gets one look for it.
    #[tokio::test]
    async fn looks_that_wait_do_not_pile_up() {
        let rig = Rig::new(Store::new(None, None));
        let (goes_on, waits) = channel::<()>();
        let (tell, told) = channel();
        let settings = Settings::over(rig.driver.clone(), move |what| {
            tell.send(matches!(what, Keep::ALookAtCommandLine)).unwrap();
            let _ = waits.recv_timeout(PATIENCE);
            Report::LanguageStored(Ok(()))
        })
        .unwrap();
        settings.keep(Keep::CommandLine { may_replace: false });
        assert_eq!(told.recv_timeout(PATIENCE), Ok(false));
        for _ in 0..50 {
            settings.keep(Keep::ALookAtCommandLine);
        }
        drop(goes_on);
        assert!(settings.finish(PATIENCE));
        assert_eq!(told.try_iter().collect::<Vec<_>>(), [true]);
    }

    /// A look can hang, as at a program on a share that has gone away. What a person set
    /// is to be on the disk before that, or the end of the app could cut it off.
    #[tokio::test]
    async fn a_look_waits_until_what_a_person_set_is_kept() {
        let rig = Rig::new(Store::new(None, None));
        let (goes_on, waits) = channel::<()>();
        let (tell, told) = channel();
        let settings = Settings::over(rig.driver.clone(), move |what| {
            tell.send(match what {
                Keep::Language(_) => "language",
                Keep::Setup(_) => "setup",
                Keep::ALookAtCommandLine => "look",
                _ => "other",
            })
            .unwrap();
            let _ = waits.recv_timeout(PATIENCE);
            Report::LanguageStored(Ok(()))
        })
        .unwrap();
        settings.keep(Keep::NoSetup);
        assert_eq!(told.recv_timeout(PATIENCE), Ok("other"));
        settings.keep(Keep::ALookAtCommandLine);
        settings.keep(Keep::Setup(setup().encode()));
        settings.keep(Keep::Language(Language::De));
        drop(goes_on);
        assert!(settings.finish(PATIENCE));
        let order: Vec<_> = told.try_iter().collect();
        assert_eq!(order, ["setup", "language", "look"]);
    }

    /// A switch of the language does not cost what was pasted, nor does anything else.
    #[tokio::test]
    async fn a_language_does_not_take_the_place_of_a_setup_text() {
        let rig = Rig::new(Store::new(None, None));
        let (goes_on, waits) = channel::<()>();
        let (tell, told) = channel();
        let settings = Settings::over(rig.driver.clone(), move |what| {
            tell.send(matches!(what, Keep::Language(_))).unwrap();
            let _ = waits.recv_timeout(PATIENCE);
            Report::LanguageStored(Ok(()))
        })
        .unwrap();
        settings.keep(Keep::Language(Language::En));
        assert_eq!(told.recv_timeout(PATIENCE), Ok(true));
        settings.keep(Keep::Setup(setup().encode()));
        settings.keep(Keep::CommandLine { may_replace: false });
        settings.keep(Keep::Language(Language::De));
        drop(goes_on);
        assert!(settings.finish(PATIENCE));
        assert_eq!(told.try_iter().collect::<Vec<_>>(), [false, false, true]);
    }

    /// From the buttons to the disk and back, with the host's disk in its usual state.
    #[tokio::test]
    async fn the_command_line_is_set_up_and_removed_as_the_person_says() {
        let place = tempfile::tempdir().unwrap();
        let shipped = place.path().join("reachshell");
        let target = place.path().join("bin").join("reachshell");
        std::fs::write(&shipped, "ours").unwrap();
        let key = OwnKey::new("thread");
        let places = Places::of_a_test(shipped, target.clone(), key.0);
        let app = settings_that_found(Language::En, places.look());
        let mut rig = Rig::over(app, Store::new(None, None), places);
        let panel = |is_so: fn(&CommandLine) -> bool| move |screen: &Screen| matches!(screen, Screen::Settings(one) if is_so(&one.command_line));
        rig.does(Action::SetUpCommandLine);
        assert!(rig.settings.finish(PATIENCE));
        assert!(!target.exists(), "before it was confirmed");
        // A file comes after the panel was shown. It is asked about, and stays until then.
        std::fs::create_dir(target.parent().unwrap()).unwrap();
        std::fs::write(&target, "another").unwrap();
        rig.does(Action::ConfirmSetUp);
        let asks = panel(|now| matches!(now, CommandLine::Asking { replaces: true, .. }));
        rig.until("question about the file", asks).await;
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "another");
        rig.does(Action::ConfirmSetUp);
        let done = panel(|now| matches!(now, CommandLine::Done { .. }));
        rig.until("end of it", done).await;
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "ours");
        rig.does(Action::LeaveSettings);

        std::fs::write(&target, "another").unwrap();
        rig.does(Action::RemoveCommandLine);
        let asks = panel(|now| matches!(now, CommandLine::AskingToRemoveOther { .. }));
        rig.until("second question", asks).await;
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "another");
        rig.does(Action::ConfirmRemove);
        let removed = panel(|now| matches!(now, CommandLine::Removed));
        rig.until("end of it", removed).await;
        assert!(!target.exists());
        // What is offered next is what was found after it.
        rig.does(Action::LeaveSettings);
        let nothing = panel(|now| {
            matches!(
                now,
                CommandLine::Offered {
                    replaces: false,
                    ..
                }
            )
        });
        rig.until("fresh look", nothing).await;
    }

    /// It is asked for at every "Connect" with another name, and nobody waits for it.
    #[tokio::test]
    async fn the_name_of_a_helper_is_kept_and_taken_away_again() {
        let place = tempfile::tempdir().unwrap();
        let rig = Rig::new(store(place.path()));
        for name in [Some("Dana"), Some("Dana B"), None] {
            let name = name.map(str::to_owned);
            let effect = reach_app::Effect::StoreHelperName(name.clone());
            crate::app::keeps(effect, &rig.settings);
            assert!(rig.settings.finish(PATIENCE));
            assert_eq!(store(place.path()).helper_name(), name);
        }
    }

    #[tokio::test]
    async fn of_the_names_that_wait_the_last_is_kept() {
        let rig = Rig::new(Store::new(None, None));
        let (goes_on, waits) = channel::<()>();
        let (tell, told) = channel();
        let settings = Settings::over(rig.driver.clone(), move |what| {
            if let Keep::HelperName(name) = what {
                tell.send(name).unwrap();
            }
            let _ = waits.recv_timeout(PATIENCE);
            Report::HelperNameStored(Ok(()))
        })
        .unwrap();
        settings.keep(Keep::HelperName(None));
        assert_eq!(told.recv_timeout(PATIENCE), Ok(None));
        for name in ["Dana", "Dana B"] {
            settings.keep(Keep::HelperName(Some(name.to_owned())));
        }
        drop(goes_on);
        assert!(settings.finish(PATIENCE));
        let kept: Vec<_> = told.try_iter().collect();
        assert_eq!(kept, [Some("Dana B".to_owned())]);
    }

    /// Somebody removed the copy by hand while the app was open.
    #[tokio::test]
    async fn the_settings_say_what_is_there_when_they_are_opened() {
        let place = tempfile::tempdir().unwrap();
        let (shipped, target) = (place.path().join("ours"), place.path().join("there"));
        std::fs::write(&shipped, "ours").unwrap();
        std::fs::write(&target, "ours").unwrap();
        let key = OwnKey::new("again");
        let places = Places::of_a_test(shipped, target.clone(), key.0);
        let app = settings_that_found(Language::En, places.look());
        let mut rig = Rig::over(app, Store::new(None, None), places);
        let can_remove = |rig: &Rig| {
            let offers = rig.driver.frame(0..0).offers;
            offers
                .iter()
                .any(|one| one.control == Control::RemoveCommandLine)
        };
        assert!(can_remove(&rig));
        rig.does(Action::LeaveSettings);
        std::fs::remove_file(&target).unwrap();
        rig.does(Action::OpenSettings);
        assert!(rig.settings.finish(PATIENCE));
        assert!(!can_remove(&rig), "nothing is there");
        // And the other way.
        rig.does(Action::LeaveSettings);
        std::fs::write(&target, "another").unwrap();
        rig.does(Action::OpenSettings);
        assert!(rig.settings.finish(PATIENCE));
        assert!(can_remove(&rig));
    }

    #[tokio::test]
    async fn the_language_that_was_chosen_last_is_the_one_that_stays() {
        let place = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(store(place.path()));
        for language in [Language::De, Language::En, Language::De] {
            rig.does(Action::SetLanguage(language));
        }
        // The answer to this one comes after them.
        rig.does(Action::PasteSetup(setup().encode()));
        rig.until("Start", |screen| matches!(screen, Screen::Start(_)))
            .await;
        assert_eq!(store(place.path()).language(), Some(Language::De));
    }
}
