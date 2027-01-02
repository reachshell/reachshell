//! A helper's session up to the work view: getting ready for it, connecting with an
//! invite, and the verification code.
//!
//! The invite is here only while "Connect" is carried out. From then on the helper's task
//! holds it, under the number of that start. What the model knows of it after that is the
//! relay it names, which the screen shows. Of a session it has the name, and the code
//! until the approval is decided.

use std::time::Instant;

use reach_proto::invite::{Invite, InviteError};
use reach_text::{Shown, shown_label, shown_line};
use zeroize::Zeroizing;

use super::{App, Effect, HostIs, Offer, SetupAtStart, Shipped};
use super::{Control, helper_relay};
use crate::helping::{
    HelperOrder, MOST_ENTERED, SessionName, SessionState, StartFailed, Waited, name_to_come,
    own_label,
};
use crate::screen::{CodeScreen, ConnectingScreen, PrepareScreen, Problem, Relay, Screen, Source};
use crate::{Filled, Text};

impl App {
    pub(super) fn show_prepare(&mut self) {
        self.show_prepare_with(None, None);
    }

    /// Prepare with this on top, and with what was typed there before. Without a relay
    /// there is nothing to prepare, and the app is at Start.
    fn show_prepare_with(&mut self, above: Option<Text>, reason: Option<Shown>) {
        let screen = match &self.start.setup {
            SetupAtStart::Ready(relay) => {
                Screen::Prepare(self.prepare_with(relay.clone(), above, reason))
            }
            SetupAtStart::Missing | SetupAtStart::Problem(_) => self.first_screen(),
        };
        self.show(screen);
    }

    fn prepare_with(
        &self,
        relay: Relay,
        above: Option<Text>,
        reason: Option<Shown>,
    ) -> PrepareScreen {
        let session = &self.helping.session;
        let kept = || self.start.helper_name.clone().unwrap_or_default();
        let own_name = session.own_name.clone().unwrap_or_else(kept);
        PrepareScreen {
            checked: self.helping.relay.checked,
            person: session.person.clone(),
            name_to_come: name_to_come(&session.person),
            other_sees: self.others_see(&own_name),
            own_name,
            problems: Vec::new(),
            above: above.map(filled),
            reason,
            program: self.start.program.clone(),
            beside_warning: match relay.source {
                // It is what "Copy setup text" hands on.
                Source::BesideProgram => self.open_to_others(),
                Source::Stored => Vec::new(),
            },
            relay,
        }
    }

    /// What others can do with the file beside the program.
    fn open_to_others(&self) -> Vec<Text> {
        let said = self.start.beside.iter().map(|problem| problem.sentence);
        said.filter(|said| matches!(said, Text::BesideCanBeRead | Text::BesideCanBeChanged))
            .collect()
    }

    /// What the other person reads of the helper who typed this, by the host's rules.
    fn others_see(&self, typed: &str) -> Shown {
        let label = own_label(typed).or_else(|| own_label(&self.start.default_label));
        shown_label(&label.unwrap_or_default())
    }

    /// The controls of Prepare. `can_change` is whether there is no host, and
    /// `can_start` whether the disk has nothing to answer besides.
    pub(super) fn offers_to_prepare(&self, can_change: bool, can_start: bool) -> [Offer; 8] {
        let has_program = matches!(self.start.program, Shipped::At(_));
        [
            // Until the disk has answered it is not known which relay that would be.
            (Control::CopySetupText, can_start),
            (Control::PersonField, can_change),
            (Control::InviteField, can_change),
            (Control::PasteFromClipboard, can_change),
            (Control::OwnNameField, can_change),
            (Control::ChangeRelay, can_change),
            (Control::Back, can_change),
            (Control::Connect, can_start && has_program),
        ]
        .map(|(control, enabled)| Offer { control, enabled })
    }

    /// And of the code. There is nothing to hide before the code is there.
    pub(super) fn offers_at_the_code(&self, can_change: bool) -> [Offer; 3] {
        let session = &self.helping.session;
        let toggle = if session.is_hidden {
            Control::ShowCode
        } else {
            Control::HideCode
        };
        [
            (toggle, session.code.is_some()),
            (Control::Disconnect, can_change),
            (Control::Back, can_change),
        ]
        .map(|(control, enabled)| Offer { control, enabled })
    }

    /// "Who are you helping?" holds this now.
    pub(super) fn person_is(&mut self, text: &str) {
        let Some(text) = taken(text) else { return };
        if let Screen::Prepare(screen) = &mut self.screen {
            screen.name_to_come = name_to_come(&text);
            screen.person.clone_from(&text);
            self.helping.session.person = text;
            self.raise();
        }
    }

    /// The field for the helper's own name does.
    pub(super) fn own_name_is(&mut self, text: &str) {
        let Some(text) = taken(text) else { return };
        let other_sees = self.others_see(&text);
        if let Screen::Prepare(screen) = &mut self.screen {
            screen.other_sees = other_sees;
            screen.own_name.clone_from(&text);
            self.helping.session.own_name = Some(text);
            self.raise();
        }
    }

    /// "Connect": has a session started with this invite, or says why it is none.
    pub(super) fn connect(&mut self, text: &str) -> Vec<Effect> {
        let mut effects = self.keeps_the_own_name();
        let text = text.trim_matches(helper_relay::is_around);
        match Invite::decode(text) {
            Ok(invite) => effects.push(self.starts_with(&invite)),
            // The field is empty after each "Connect", so nothing is what comes of one
            // press too many: what was said stays, as in Setup.
            Err(_) if text.is_empty() && self.has_said_something() => {}
            Err(error) => {
                if let Screen::Prepare(screen) = &mut self.screen {
                    (screen.above, screen.reason) = (None, None);
                }
                self.says(vec![Problem {
                    of: None,
                    sentence: wrong_with(error),
                    rows: Vec::new(),
                }]);
            }
        }
        effects
    }

    fn has_said_something(&self) -> bool {
        matches!(&self.screen, Screen::Prepare(screen)
            if screen.above.is_some() || !screen.problems.is_empty())
    }

    /// Has the helper's own name stored if it is another than before. In this run it is
    /// what was typed in any case.
    fn keeps_the_own_name(&mut self) -> Vec<Effect> {
        let Some(typed) = self.helping.session.own_name.take() else {
            return Vec::new();
        };
        let name = own_label(&typed);
        if let Screen::Prepare(screen) = &mut self.screen {
            // As it is sent, and as the field begins the next time.
            screen.own_name = name.clone().unwrap_or_default();
        }
        if name == self.start.helper_name {
            return Vec::new();
        }
        self.start.helper_name.clone_from(&name);
        vec![Effect::StoreHelperName(name)]
    }

    fn starts_with(&mut self, invite: &Invite) -> Effect {
        let session = &mut self.helping.session;
        let number = session.last_number.saturating_add(1);
        session.last_number = number;
        session.starts = Some(number);
        let order = HelperOrder::Start {
            number,
            invite: invite.encode(),
            typed: session.person.clone(),
            session_id: invite.session_id.to_string(),
            host_key: invite.host_key.to_string(),
            label: self.start.helper_name.clone(),
        };
        self.show(Screen::Connecting(ConnectingScreen {
            relay: shown_line(invite.relay.authority()),
        }));
        Effect::Helper(order)
    }

    /// "Cancel" while connecting, and the end of the app.
    pub(super) fn cancels_the_start(&mut self) -> Vec<Effect> {
        let Some(number) = self.helping.session.starts.take() else {
            return Vec::new();
        };
        self.show_prepare_with(Some(Text::ConnectCancelled), None);
        vec![Effect::Helper(HelperOrder::CancelStart { number })]
    }

    /// Whether what comes of this start is waited for.
    pub(crate) fn waits_for_the_start(&self, number: u64) -> bool {
        self.helping.session.starts == Some(number)
    }

    /// Takes what came of a start, if it is the one that is waited for.
    pub(super) fn is_started(
        &mut self,
        number: u64,
        result: Result<(SessionName, [u8; 6]), StartFailed>,
        now: Instant,
    ) {
        let waits = self.helping.session.starts.take_if(|one| *one == number);
        if waits.is_none() {
            return;
        }
        let (sentence, reason) = match result {
            Ok((name, code)) => {
                self.helping.session.person.clear();
                self.helping.begins(name, now);
                self.helping.session.code = Some(Zeroizing::new(code));
                self.show_code(name, now);
                return;
            }
            Err(StartFailed::OtherVersion) => (Text::ConnectOtherVersion, None),
            Err(StartFailed::NameInUse) => (Text::ConnectNameInUse, None),
            Err(StartFailed::Silent) => (Text::ConnectNoReason, None),
            Err(StartFailed::Told(said)) => (Text::ConnectFailed, Some(said)),
        };
        self.show_prepare_with(Some(sentence), reason);
    }

    /// "Show", of a session on the list.
    pub(super) fn show_session(&mut self, name: SessionName, now: Instant) {
        match self.helping.state_of(name) {
            Some(SessionState::Pending) => self.show_code(name, now),
            Some(SessionState::Active) => self.show_work(name, now),
            // These have no "Show".
            Some(SessionState::Silent | SessionState::Elevated) | None => {}
        }
    }

    fn show_code(&mut self, name: SessionName, now: Instant) {
        self.helping.is_seen(name);
        self.counts_from = self.helping.began(name);
        let digits = self.digits();
        self.show(Screen::Code(CodeScreen {
            name,
            digits,
            left: self.counts_from.map(|_| super::APPROVAL_TIMEOUT),
        }));
        self.refresh(now);
    }

    /// The code, if it may be in a frame.
    fn digits(&self) -> Option<[u8; 6]> {
        let session = &self.helping.session;
        let code = session.code.as_ref().filter(|_| !session.is_hidden);
        code.map(|code| **code)
    }

    /// Brings the digits on the screen up to date.
    fn shows_the_digits(&mut self) {
        let digits = self.digits();
        if let Screen::Code(screen) = &mut self.screen
            && screen.digits != digits
        {
            screen.digits = digits;
            self.raise();
        }
    }

    /// "Hide code" and "Show code".
    pub(super) fn hides_the_code(&mut self, is_hidden: bool) {
        self.helping.session.is_hidden = is_hidden;
        self.shows_the_digits();
    }

    /// The session on the screen. One that is being ended stays in view, so that it is
    /// heard of why it ended.
    pub(super) fn in_view(&self) -> Option<SessionName> {
        match &self.screen {
            Screen::Code(screen) => Some(screen.name),
            Screen::Work(screen) => Some(screen.name),
            Screen::SessionEnding(screen) if !screen.closes => screen.names.first().copied(),
            _ => None,
        }
    }

    /// The approval of the session whose code is shown was decided, or of the one that was
    /// found gone while it was.
    pub(super) fn is_decided(
        &mut self,
        name: SessionName,
        outcome: Waited,
        now: Instant,
    ) -> Vec<Effect> {
        let why = match outcome {
            Waited::Approved => None,
            Waited::NotApproved => Some(Text::HelpEndedNoApproval),
            Waited::EndedHere => Some(Text::HelpEndedHere),
        };
        let over = self.helping.over.as_mut();
        if let Some(over) = over.filter(|over| over.name == name && over.is_undecided) {
            match why {
                Some(why) => self.end_is_explained(why, None),
                // It was approved and then ended, and why is still not known.
                None => over.is_undecided = false,
            }
            return Vec::new();
        }
        let is_shown = matches!(&self.screen, Screen::Code(screen) if screen.name == name);
        // Of one that is being ended only that it is over counts.
        let is_ending = matches!(self.screen, Screen::SessionEnding(_));
        match why {
            None if is_shown => {
                self.show_work(name, now);
                return vec![Effect::RaiseWindow];
            }
            Some(why) if is_shown || is_ending && self.in_view() == Some(name) => {
                self.helper_ended(name, why, None, now);
            }
            _ => {}
        }
        Vec::new()
    }

    /// Takes what the session in view says of itself.
    pub(super) fn is_so(
        &mut self,
        name: SessionName,
        state: Option<SessionState>,
        code: Option<[u8; 6]>,
        now: Instant,
    ) -> Vec<Effect> {
        if self.in_view() != Some(name) {
            return Vec::new();
        }
        match state {
            None => self.helper_ended(name, Text::HelpEndedUnknown, None, now),
            // The one who waits for the decision can hear of it later than this.
            Some(SessionState::Active) => return self.is_decided(name, Waited::Approved, now),
            Some(SessionState::Pending | SessionState::Silent | SessionState::Elevated) => {
                if let Some(code) = code
                    && matches!(self.screen, Screen::Code(_))
                {
                    self.helping.session.code = Some(Zeroizing::new(code));
                    self.shows_the_digits();
                }
            }
        }
        Vec::new()
    }

    /// Tells the helper's task which session is in view if that is another one now,
    /// however it came about, and lets go of a code that is not shown any more.
    pub(super) fn follows_the_screen(&mut self) -> Vec<Effect> {
        let name = self.in_view();
        if !matches!(self.screen, Screen::HelperEnded(_)) {
            self.helping.over = None;
        }
        let session = &mut self.helping.session;
        if !matches!(self.screen, Screen::Code(_)) {
            session.forgets_the_code();
        }
        if session.in_view == name {
            return Vec::new();
        }
        session.in_view = name;
        vec![Effect::Helper(HelperOrder::InView(name))]
    }

    /// Keeps for Start what has no place on the screen that is there, which only a
    /// session of the helper can be: an order of the disk can be out beside that.
    pub(super) fn keeps_for_start(&mut self, problems: Vec<Problem>) {
        if self.host == HostIs::Absent && self.in_a_session_of_the_helper() {
            // A restart that failed has kept its own already.
            for problem in problems {
                self.keep_for_start(problem);
            }
        }
    }

    /// Has Start say this once.
    pub(super) fn keep_for_start(&mut self, problem: Problem) {
        if !self.for_start.contains(&problem) {
            self.for_start.push(problem);
        }
    }

    fn in_a_session_of_the_helper(&self) -> bool {
        matches!(
            self.screen,
            Screen::Code(_)
                | Screen::Work(_)
                | Screen::HelperEnded(_)
                | Screen::SessionEnding(_)
                | Screen::LeaveRunning(_)
        )
    }
}

fn filled(sentence: Text) -> Filled {
    (sentence, Vec::new())
}

/// What is kept of a text for one of the two names. None if an invite or a setup text
/// was pasted there, also behind something else: the fields show what they hold, and
/// both have a secret.
fn taken(text: &str) -> Option<String> {
    let has_secret = helper_relay::belongs_elsewhere(text).is_some()
        || ["rs1.", "rss1."].iter().any(|begin| text.contains(begin));
    if has_secret {
        return None;
    }
    let end = text.floor_char_boundary(MOST_ENTERED);
    Some(text.get(..end).unwrap_or_default().to_owned())
}

/// The sentence for a text that is no invite, or none that can be used.
fn wrong_with(error: InviteError) -> Text {
    match error {
        InviteError::NotAnInvite => Text::InviteNotOne,
        InviteError::ASetupText => Text::InviteASetupText,
        InviteError::Damaged => Text::InviteDamaged,
        InviteError::UnsupportedVersion(_) => Text::InviteNewer,
        InviteError::TooLong => Text::InviteTooLong,
        InviteError::BadRelay(_) => Text::InviteBadRelay,
    }
}
