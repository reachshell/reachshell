//! Carries out what the app keeps on the disk, on a thread of its own: a disk can
//! take its time, and "Disconnect" cannot. One thread and not one for each, so that
//! what was asked for last is what stays.

use std::io;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

use reach_app::{Driver, Language, Report, Source, Store, relay_of};
use zeroize::Zeroizing;

/// What waits while the disk is busy. Of a setup text there is one at a time, so
/// this is how often the language can be switched meanwhile.
const WAITING: usize = 8;

/// What is to be kept, or not any more.
pub(crate) enum Keep {
    Language(Language),
    Setup(Zeroizing<String>),
    NoSetup,
}

/// The hand to the disk. The thread ends with it, once it has done what waits.
pub(crate) struct Settings {
    orders: SyncSender<Keep>,
    driver: Driver,
}

impl Settings {
    /// Every answer goes to `driver`, and so does the setup text.
    pub(crate) fn new(store: Store, driver: Driver) -> Self {
        let (orders, waiting) = sync_channel(WAITING);
        let settings = Self {
            orders,
            driver: driver.clone(),
        };
        // Without the thread nobody takes an order, and each is told so.
        let _ = std::thread::Builder::new()
            .name("keep the settings".to_owned())
            .spawn(move || carry_out(&store, &driver, &waiting));
        settings
    }

    /// Has this kept, without waiting. The driver gets the answer in any case: the
    /// app starts no host before it.
    pub(crate) fn keep(&self, what: Keep) {
        if let Err(not_taken) = self.orders.try_send(what) {
            let (std::sync::mpsc::TrySendError::Full(what)
            | std::sync::mpsc::TrySendError::Disconnected(what)) = not_taken;
            let error = || io::Error::from(io::ErrorKind::ResourceBusy).to_string();
            self.driver.report(match what {
                Keep::Language(_) => Report::LanguageStored(Err(error())),
                Keep::Setup(_) => Report::SetupStored(Err(error())),
                Keep::NoSetup => Report::SetupForgotten(Err(error())),
            });
        }
    }
}

fn carry_out(store: &Store, driver: &Driver, waiting: &Receiver<Keep>) {
    let words = |error: io::Error| error.to_string();
    for what in waiting {
        let report = match what {
            Keep::Language(language) => {
                Report::LanguageStored(store.set_language(language).map_err(words))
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
                let forgotten = store.forget().map(|()| driver.set_setup(None));
                Report::SetupForgotten(forgotten.map_err(words))
            }
        };
        driver.report(report);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use reach_app::{Action, Found, Frame, Screen, Text};
    use tokio::sync::{mpsc, oneshot};

    use super::*;
    use crate::draw::scripted::{NeverStarted, setting_up, setup};

    const PATIENCE: Duration = Duration::from_secs(60);

    fn store(directory: &Path) -> Store {
        Store::new(Some(directory.to_owned()), None)
    }

    /// An app at Setup, over a disk that is asked as the window asks it.
    struct Rig {
        settings: Settings,
        effects: mpsc::Receiver<reach_app::Effect>,
        _ends: oneshot::Sender<()>,
    }

    impl Rig {
        fn new(store: Store) -> Self {
            let (to_window, effects) = mpsc::channel(16);
            let (ends, end) = oneshot::channel();
            let app = setting_up(Language::En, None);
            let driver = Driver::spawn(app, NeverStarted(end), None, to_window, || {});
            Self {
                settings: Settings::new(store, driver),
                effects,
                _ends: ends,
            }
        }

        fn does(&mut self, action: Action) {
            self.settings.driver.act(action);
            while let Ok(effect) = self.effects.try_recv() {
                crate::app::keeps(effect, &self.settings);
            }
        }

        /// Tells the app that a setup is there, which nobody gave the driver, and
        /// asks for help.
        fn starts_a_host_if_it_is_let(&self) -> bool {
            let driver = &self.settings.driver;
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
                    let frame = self.settings.driver.frame(0..0);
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
        assert!(rig.settings.driver.has_host(), "the driver has no setup");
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
        rig.until("Setup", |screen| matches!(screen, Screen::Setup(_)))
            .await;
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
            |screen| matches!(screen, Screen::Setup(setup) if setup.problem.is_some()),
        );
        let Screen::Setup(shown) = frame.await.screen else {
            unreachable!();
        };
        assert_eq!(shown.problem.unwrap().0, Text::FailedIo);
        assert!(!rig.starts_a_host_if_it_is_let());
    }

    /// The app would wait for the answer for ever, and start no host.
    #[tokio::test]
    async fn an_order_that_nobody_takes_is_answered() {
        let mut rig = Rig::new(Store::new(None, None));
        let (orders, waiting) = sync_channel(1);
        rig.settings.orders = orders;
        rig.settings.keep(Keep::Language(Language::De));
        rig.does(Action::PasteSetup(setup().encode()));
        let has_problem =
            |screen: &Screen| matches!(screen, Screen::Setup(setup) if setup.problem.is_some());
        rig.until("problem while it is busy", has_problem).await;
        drop(waiting);
        rig.does(Action::PasteSetup(setup().encode()));
        rig.until("problem without a thread", has_problem).await;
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
