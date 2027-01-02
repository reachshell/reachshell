//! The helper's relay: what of it a person enters, and that it is asked before it is
//! stored.
//!
//! The access token is here only while "Continue" is carried out. That of a setup text
//! goes to the field for it, and the relay is asked once the person has its address in
//! sight. From "Continue" on this screen the helper's task holds what was entered, under
//! a number, and every way on or out of the screen gives it an order for that number.

use std::time::Instant;

use reach_client::Checked;
use reach_host::Trouble;
use reach_proto::ids::{AccessToken, RelayUrl};
use reach_proto::invite::{Invite, InviteError};
use reach_proto::setup::{RelaySetup, SetupError};
use reach_text::shown_line;

use super::{App, Effect, HostIs, Order, SetupAtStart, failed, trouble};
use crate::helping::{Entered, HelperOrder, MOST_ENTERED, Step};
use crate::screen::{CameFrom, HelperRelayScreen, PrepareScreen, Problem, RelayEntry, Screen};
use crate::{PROJECT_RELAY, Text};

/// What can be done at the helper's relay now.
pub(super) enum Open {
    /// The relay is being asked, or what was entered is with the disk.
    Checking {
        /// Whether there is a way out. There is none from what the disk has: a store
        /// cannot be taken back, so its answer is waited for and said here.
        cancel: bool,
    },
    /// The fields.
    Fields {
        /// Whether they take anything.
        entry: bool,
        /// Whether the relay could not be asked, so that it can be asked again or stored
        /// all the same.
        not_asked: bool,
        /// Whether there is a way out.
        back: bool,
    },
}

impl App {
    /// Whether the report that the helper's task has just given made the model ask the
    /// disk to store what was checked. Only then the task may hand it on. If not, the
    /// disk has something else to answer first, and [`HelperOrder::StoreNow`] comes
    /// after that; or nobody wants it any more.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the helper's task is not there yet")
    )]
    pub(crate) fn waits_for_the_store(&self) -> bool {
        self.helping.relay.asks_now
    }

    /// Prepare with a relay, and else the screen to enter one.
    pub(super) fn give_help(&mut self) {
        if matches!(self.start.setup, SetupAtStart::Ready(_)) {
            self.show_prepare();
        } else {
            self.show_helper_relay(CameFrom::Start, PROJECT_RELAY.to_owned());
        }
    }

    fn show_prepare(&mut self) {
        self.show(Screen::Prepare(PrepareScreen {
            checked: self.helping.relay.checked,
            problems: Vec::new(),
        }));
    }

    /// The same screen with the address in use, and nothing of a token.
    pub(super) fn change_relay(&mut self) {
        let address = match &self.start.setup {
            SetupAtStart::Ready(relay) => relay.address.as_str(),
            SetupAtStart::Missing | SetupAtStart::Problem(_) => PROJECT_RELAY,
        };
        let address = address.to_owned();
        self.show_helper_relay(CameFrom::Prepare, address);
    }

    fn show_helper_relay(&mut self, came_from: CameFrom, address: String) {
        self.show(Screen::HelperRelay(HelperRelayScreen {
            address,
            state: RelayEntry::Entering { wrong: None },
            came_from,
            problems: self.unusable_file(),
        }));
    }

    /// What is wrong with the file that should name the relay.
    pub(super) fn unusable_file(&self) -> Vec<Problem> {
        match &self.start.setup {
            SetupAtStart::Ready(_) | SetupAtStart::Missing => Vec::new(),
            SetupAtStart::Problem(problem) => vec![problem.clone()],
        }
    }

    /// From the helper's relay to where it was opened from.
    pub(super) fn leaves_the_relay(&mut self, came_from: CameFrom) {
        let has_relay = matches!(self.start.setup, SetupAtStart::Ready(_));
        match came_from {
            CameFrom::Prepare if has_relay => self.show_prepare(),
            CameFrom::Prepare | CameFrom::Start => {
                let first = self.first_screen();
                self.show(first);
            }
        }
    }

    /// To Setup, which hands what it takes back to this screen.
    pub(super) fn use_setup_text(&mut self) {
        let Screen::HelperRelay(screen) = &self.screen else {
            return;
        };
        let behind = (screen.came_from, screen.address.clone());
        self.show_setup(false);
        self.helping.relay.behind_setup = Some(behind);
    }

    /// Whether Setup was opened from the helper's relay.
    pub(super) fn setup_is_for_the_relay(&self) -> bool {
        matches!(self.screen, Screen::Setup(_)) && self.helping.relay.behind_setup.is_some()
    }

    /// Back from that Setup, with what was entered before.
    pub(super) fn back_to_the_relay(&mut self) {
        if let Some((came_from, address)) = self.helping.relay.behind_setup.take() {
            self.show_helper_relay(came_from, address);
        }
    }

    /// From that Setup with a setup text, whose address and token are in the fields then,
    /// as if they had been entered. Nobody is asked before "Continue" there: Setup shows
    /// dots, so the person has not seen yet which relay that would be.
    pub(super) fn takes_apart(&mut self, setup: RelaySetup) -> Vec<Effect> {
        let Some((came_from, _)) = self.helping.relay.behind_setup.take() else {
            return Vec::new();
        };
        self.show_helper_relay(came_from, setup.relay.as_str().to_owned());
        setup
            .access_token
            .map(Effect::FillToken)
            .into_iter()
            .collect()
    }

    /// What there is to do on the screen, if it is the helper's relay.
    pub(super) fn open_at_the_relay(&self, screen: &HelperRelayScreen) -> Open {
        let can_change = self.host == HostIs::Absent && !self.driver_failed;
        let out = can_change && !self.is_with_the_disk();
        if screen.state == RelayEntry::Checking {
            return Open::Checking { cancel: out };
        }
        Open::Fields {
            entry: out && !self.waits_for_its_turn(),
            not_asked: matches!(screen.state, RelayEntry::NotAsked(_)),
            back: out,
        }
    }

    /// Whether what was entered here was given to the disk, which has not answered.
    fn is_with_the_disk(&self) -> bool {
        self.helping.relay.storing.is_some()
    }

    /// Whether it is to be stored once the disk has answered something else.
    fn waits_for_its_turn(&self) -> bool {
        let entered = self.helping.relay.entered.as_ref();
        entered.is_some_and(|entered| matches!(entered.step, Step::Waits { .. }))
    }

    /// Whether the person stays here although another order of the disk, which they had
    /// left behind, may have put another relay in force. Only if what they entered is
    /// stored right after, since that is in force then. If that fails, it is Start that
    /// has to name the relay.
    pub(super) fn stays_for_its_turn(&mut self) -> bool {
        let stays = self.waits_for_its_turn();
        self.helping.relay.changed |= stays;
        stays
    }

    fn has_the_entry(&mut self, state: RelayEntry) {
        if let Screen::HelperRelay(screen) = &mut self.screen {
            screen.state = state;
            self.raise();
        }
    }

    /// Has the helper's task let go of what was entered, if it has anything.
    pub(super) fn drops_the_entered(&mut self) -> Vec<Effect> {
        let entered = self.helping.relay.entered.take();
        let drop = entered.map(|Entered { number, .. }| HelperOrder::Drop { number });
        drop.map(Effect::Helper).into_iter().collect()
    }

    /// The same if the person is not at the helper's relay any more, however they left.
    pub(super) fn drops_what_was_left_behind(&mut self) -> Vec<Effect> {
        if matches!(self.screen, Screen::HelperRelay(_)) {
            return Vec::new();
        }
        self.drops_the_entered()
    }

    /// The address field was changed to this, or the token field was and the address is
    /// as before. In either case what was entered last is not what stands there now.
    pub(super) fn address_is(&mut self, text: &str) -> Vec<Effect> {
        let effects = self.drops_the_entered();
        let wrong = belongs_elsewhere(text);
        if wrong.is_none() {
            self.keeps_the_address(text);
        }
        self.has_the_entry(RelayEntry::Entering { wrong });
        effects
    }

    fn keeps_the_address(&mut self, text: &str) {
        if let Screen::HelperRelay(screen) = &mut self.screen {
            let end = text.floor_char_boundary(MOST_ENTERED);
            screen.address = text.get(..end).unwrap_or_default().to_owned();
        }
    }

    /// "Continue": has the relay asked if both can be what they should be.
    pub(super) fn continue_relay(&mut self, address: &str, token: &str) -> Vec<Effect> {
        let mut effects = self.drops_the_entered();
        match self.entered(address, token) {
            Ok(setup) => effects.extend(self.checks(setup)),
            Err(wrong) => self.has_the_entry(RelayEntry::Entering { wrong: Some(wrong) }),
        }
        effects
    }

    fn entered(&mut self, address: &str, token: &str) -> Result<RelaySetup, Text> {
        let [address, token] = [address, token].map(|text| text.trim_matches(is_around));
        if let Some(wrong) = belongs_elsewhere(address) {
            return Err(wrong);
        }
        // So that what is asked is what stands there.
        self.keeps_the_address(address);
        if let Some(wrong) = belongs_elsewhere(token) {
            return Err(wrong);
        }
        let relay = RelayUrl::parse(address).map_err(|_| Text::RelayNotAnAddress)?;
        let access_token = if token.is_empty() {
            None
        } else {
            Some(AccessToken::parse(token).map_err(|_| Text::NotAnAccessToken)?)
        };
        Ok(RelaySetup {
            relay,
            access_token,
        })
    }

    /// Has the relay asked under a number of its own, unless it is known to want a
    /// token.
    fn checks(&mut self, setup: RelaySetup) -> Vec<Effect> {
        let has_token = setup.access_token.is_some();
        if !has_token && is_the_projects(&setup.relay) {
            let wrong = Some(Text::RelayNeedsToken);
            self.has_the_entry(RelayEntry::Entering { wrong });
            return Vec::new();
        }
        let relay = &mut self.helping.relay;
        let number = relay.last_number.saturating_add(1);
        relay.last_number = number;
        relay.entered = Some(Entered {
            number,
            has_token,
            step: Step::Asked,
        });
        self.has_the_entry(RelayEntry::Checking);
        vec![Effect::Helper(HelperOrder::Check { number, setup })]
    }

    /// "Cancel", while the relay is asked, and the end of the app. What is with the disk
    /// already is stored all the same, so the screen does not say otherwise.
    pub(super) fn cancels_the_check(&mut self) -> Vec<Effect> {
        if self.is_with_the_disk() {
            return Vec::new();
        }
        let effects = self.drops_the_entered();
        self.has_the_entry(RelayEntry::Entering { wrong: None });
        effects
    }

    /// "Try again", with what the task has still.
    pub(super) fn tries_again(&mut self) -> Vec<Effect> {
        let Some(entered) = &mut self.helping.relay.entered else {
            return Vec::new();
        };
        entered.step = Step::Asked;
        let number = entered.number;
        self.has_the_entry(RelayEntry::Checking);
        vec![Effect::Helper(HelperOrder::Again { number })]
    }

    /// "Store anyway".
    pub(super) fn store_anyway(&mut self, now: Instant) -> Vec<Effect> {
        let waits = Step::Waits { checked: false };
        if let Some(entered) = &mut self.helping.relay.entered {
            entered.step = waits;
        }
        self.raise();
        self.stores_what_waits(now)
    }

    /// Takes what came of asking the relay, if it is of what stands there.
    pub(super) fn is_checked(
        &mut self,
        number: u64,
        outcome: Checked,
        now: Instant,
    ) -> Vec<Effect> {
        let entered = self.helping.relay.entered.as_mut();
        let Some(entered) = entered.filter(|one| one.number == number && one.step == Step::Asked)
        else {
            return Vec::new();
        };
        let refused = match outcome {
            Checked::Registered => {
                entered.step = Step::Waits { checked: true };
                if self.asked.is_none() {
                    self.asks_to_store(true, now);
                    self.helping.relay.asks_now = true;
                }
                return Vec::new();
            }
            Checked::Unauthorized if entered.has_token => Text::CheckTokenRefused,
            Checked::Unauthorized => Text::RelayNeedsToken,
            Checked::CertificateNotTrusted => Text::CheckCertificateNotTrusted,
            Checked::NotARelay => Text::CheckNotARelay,
            // Something answered, so there is no way around it, in whichever words the
            // task says so. It thinks that what was entered can still be asked for.
            Checked::NotAsked(why @ (Trouble::CertificateNotTrusted | Trouble::NotARelay)) => {
                self.has_the_entry(RelayEntry::Refused(said_to_a_helper(why)));
                return self.drops_the_entered();
            }
            Checked::NotAsked(why) => {
                entered.step = Step::NotAsked;
                self.has_the_entry(RelayEntry::NotAsked(said_to_a_helper(why)));
                return Vec::new();
            }
        };
        self.helping.relay.entered = None;
        self.has_the_entry(RelayEntry::Refused(refused));
        Vec::new()
    }

    /// From now on it is with the disk, and the task has nothing left of it.
    fn asks_to_store(&mut self, checked: bool, now: Instant) {
        self.helping.relay.entered = None;
        self.helping.relay.storing = Some(checked);
        self.asks_the_disk(Order::Store, now);
    }

    /// Has the disk store what waits for that, once it has nothing else to answer.
    pub(super) fn stores_what_waits(&mut self, now: Instant) -> Vec<Effect> {
        let Some(&Entered {
            number,
            step: Step::Waits { checked },
            ..
        }) = self.helping.relay.entered.as_ref()
        else {
            return Vec::new();
        };
        if self.asked.is_some() {
            return Vec::new();
        }
        self.asks_to_store(checked, now);
        vec![Effect::Helper(if checked {
            HelperOrder::StoreNow { number }
        } else {
            HelperOrder::StoreUnchecked { number }
        })]
    }

    /// The disk has stored a setup text, which is in force now.
    pub(super) fn is_stored(&mut self) {
        // None for one that was entered on the host's side.
        let checked = self.helping.relay.storing.take();
        self.helping.relay.checked = checked;
        self.helping.relay.changed = false;
        // Not if the driver has failed meanwhile.
        if checked.is_some() && matches!(self.screen, Screen::HelperRelay(_)) {
            self.show_prepare();
        } else {
            self.starts_over();
        }
    }

    /// It could not. What was in force before is so still, unless another order of the
    /// disk has changed it just before.
    pub(super) fn is_not_stored(&mut self, said: &str) {
        if self.helping.relay.storing.take().is_none() {
            self.says(vec![failed(Text::SetupNotStored, said)]);
        } else if std::mem::take(&mut self.helping.relay.changed) {
            self.starts_over();
            self.says(vec![failed(Text::RelayNotStored, said)]);
        } else {
            self.says(Vec::new());
            self.has_the_entry(RelayEntry::NotStored(shown_line(said)));
        }
    }
}

/// What a chat leaves around a text that is copied out of it, and nobody sees.
fn is_around(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}')
}

/// That this is a setup text or an invite, each of which the reader of the other names,
/// whatever a chat has put around it. Both hold a secret, and the address field shows
/// what is in it.
fn belongs_elsewhere(text: &str) -> Option<Text> {
    match RelaySetup::decode(text) {
        Err(SetupError::AnInvite) => return Some(Text::RelayIsAnInvite),
        // Setup says more of it.
        Err(SetupError::UnsupportedVersion(_)) => return Some(Text::RelayIsASetupText),
        _ => {}
    }
    let is_one = matches!(Invite::decode(text), Err(InviteError::ASetupText));
    is_one.then_some(Text::RelayIsASetupText)
}

/// Whether this is the relay that hands out tokens, in whichever way its name is
/// written.
fn is_the_projects(relay: &RelayUrl) -> bool {
    let authority = relay.authority();
    let host = authority.strip_suffix(":443").unwrap_or(authority);
    let projects = PROJECT_RELAY.strip_prefix("wss://");
    projects.is_some_and(|projects| host.eq_ignore_ascii_case(projects))
}

/// The sentences for a host person tell them in three cases to ask whoever helps them.
/// That is the one who reads this.
fn said_to_a_helper(why: Trouble) -> Text {
    match why {
        Trouble::CertificateNotTrusted => Text::CheckCertificateNotTrusted,
        Trouble::NotARelay => Text::CheckNotARelay,
        Trouble::NoAnswer => Text::CheckNoAnswer,
        Trouble::NameNotFound
        | Trouble::NoConnection
        | Trouble::TooManyConnections
        | Trouble::Other => trouble(why),
    }
}
