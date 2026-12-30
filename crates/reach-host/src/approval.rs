//! The approval gate (security invariant 1): until the host person has picked
//! the helper's verification code, no channel is opened.
//!
//! The gate is made of types. A channel open that russh hands over is wrapped in
//! a `HeldOpen` at once, which can only be accepted with an [`Active`] to show,
//! and [`Active`] comes from [`Pending::decide`] alone.

use std::sync::{Arc, Mutex, MutexGuard};

use reach_proto::code::VerificationCode;
use russh::ChannelOpenFailure;
use russh::server::ChannelOpenHandle;

use crate::entropy::{EntropyError, random};
use crate::invite_state::SpendReason;

/// Most draws of four random bytes for one set of candidates. Three are needed
/// and a redraw is rare, so a source that wants more is broken.
const MAX_ENTROPY_DRAWS: u32 = 64;

/// What the host person answers to an approval request.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// The code they picked.
    Pick(VerificationCode),
    /// They refuse.
    Deny,
}

impl std::fmt::Debug for Decision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The picked code is, as a rule, the real one.
        f.write_str(match self {
            Decision::Pick(_) => "Pick(<redacted>)",
            Decision::Deny => "Deny",
        })
    }
}

/// A connection that is authenticated but not approved.
///
/// It cannot be made outside this crate:
///
/// ```compile_fail
/// let pending = reach_host::Pending(());
/// ```
pub struct Pending(());

/// An approved connection. Only this can accept a channel, so accepting one
/// without approval does not compile.
///
/// [`Pending::decide`] is the only source of it:
///
/// ```compile_fail
/// let approved = reach_host::Active(());
/// ```
///
/// Naming the two types works, so it is their private fields that make the
/// examples above fail:
///
/// ```
/// fn takes(_: reach_host::Pending, _: reach_host::Active) {}
/// ```
pub struct Active(());

impl Pending {
    /// Only for the handler, when it has admitted a helper.
    pub(crate) fn new() -> Self {
        Self(())
    }

    /// Settles the approval. `real` is the helper's verification code.
    ///
    /// # Errors
    ///
    /// [`SpendReason::WrongCode`] for a pick that is not `real`,
    /// [`SpendReason::Denied`] for [`Decision::Deny`].
    pub fn decide(self, d: Decision, real: VerificationCode) -> Result<Active, SpendReason> {
        match d {
            Decision::Pick(picked) if picked.ct_eq(&real) => Ok(Active(())),
            Decision::Pick(_) => Err(SpendReason::WrongCode),
            Decision::Deny => Err(SpendReason::Denied),
        }
    }
}

/// A session channel open that has not been answered. Dropping it refuses it.
pub(crate) struct HeldOpen(ChannelOpenHandle);

impl HeldOpen {
    pub(crate) fn new(reply: ChannelOpenHandle) -> Self {
        Self(reply)
    }

    pub(crate) async fn accept(self, _approval: &Active) {
        self.0.accept().await;
    }

    pub(crate) async fn refuse(self) {
        self.0
            .reject(ChannelOpenFailure::AdministrativelyProhibited)
            .await;
    }
}

/// What to do with a session channel open.
pub(crate) enum Offered {
    /// Kept until the decision.
    Held,
    Accept(HeldOpen, Arc<Active>),
    Refuse(HeldOpen),
}

#[derive(Default)]
enum Phase {
    /// Not authenticated yet, or over.
    #[default]
    Closed,
    /// At most one channel open waits for the decision.
    Pending(Option<HeldOpen>),
    Active(Arc<Active>),
}

/// Where one connection stands, shared by the SSH handler, which gets the
/// channel opens, and the task that gets the decision. No method waits, and a
/// poisoned lock lets nothing through.
#[derive(Default)]
pub(crate) struct Gate(Mutex<Phase>);

impl Gate {
    fn phase(&self) -> Option<MutexGuard<'_, Phase>> {
        self.0.lock().ok()
    }

    /// A helper was admitted.
    pub(crate) fn begin(&self) {
        if let Some(mut phase) = self.phase() {
            *phase = Phase::Pending(None);
        }
    }

    pub(crate) fn offer(&self, open: HeldOpen) -> Offered {
        let Some(mut phase) = self.phase() else {
            return Offered::Refuse(open);
        };
        match &mut *phase {
            Phase::Pending(held @ None) => {
                *held = Some(open);
                Offered::Held
            }
            Phase::Active(active) => Offered::Accept(open, active.clone()),
            Phase::Closed | Phase::Pending(Some(_)) => Offered::Refuse(open),
        }
    }

    /// Makes a pending connection active and hands back the channel open that
    /// was waiting for this.
    pub(crate) fn activate(&self, approval: Active) -> Option<(HeldOpen, Arc<Active>)> {
        let mut phase = self.phase()?;
        let Phase::Pending(held) = &mut *phase else {
            return None;
        };
        let held = held.take();
        let approval = Arc::new(approval);
        *phase = Phase::Active(approval.clone());
        held.map(|open| (open, approval))
    }

    pub(crate) fn active(&self) -> Option<Arc<Active>> {
        match &*self.phase()? {
            Phase::Active(active) => Some(active.clone()),
            _ => None,
        }
    }

    /// Nothing gets through any more. A held channel open is refused.
    pub(crate) fn close(&self) {
        if let Some(mut phase) = self.phase() {
            *phase = Phase::Closed;
        }
    }
}

/// The helper's code among two decoys, in random order.
pub(crate) fn candidates(real: VerificationCode) -> Result<[VerificationCode; 3], EntropyError> {
    candidates_from(real, || random::<4>().map(|bytes| *bytes))
}

fn candidates_from(
    real: VerificationCode,
    mut source: impl FnMut() -> Result<[u8; 4], EntropyError>,
) -> Result<[VerificationCode; 3], EntropyError> {
    let mut draws_left = MAX_ENTROPY_DRAWS;
    VerificationCode::try_candidates(real, || {
        draws_left = draws_left.checked_sub(1).ok_or(EntropyError)?;
        source()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(text: &str) -> VerificationCode {
        text.parse().unwrap()
    }

    #[test]
    fn only_the_right_pick_activates() {
        let decide = |d| Pending::new().decide(d, code("483921")).map(|_| ());
        assert_eq!(decide(Decision::Pick(code("483921"))), Ok(()));
        assert_eq!(
            decide(Decision::Pick(code("483920"))),
            Err(SpendReason::WrongCode)
        );
        assert_eq!(decide(Decision::Deny), Err(SpendReason::Denied));
    }

    #[test]
    fn a_decision_does_not_print_the_code() {
        let text = format!("{:?}", Decision::Pick(code("483921")));
        assert!(!text.contains("483921"), "{text}");
        assert_eq!(text, "Pick(<redacted>)");
        assert_eq!(format!("{:?}", Decision::Deny), "Deny");
    }

    #[test]
    fn candidates_from_the_operating_system() {
        let real = code("483921");
        let got = candidates(real).unwrap();
        assert_eq!(got.iter().filter(|c| **c == real).count(), 1);
    }

    #[test]
    fn a_failing_source_is_an_error() {
        let got = candidates_from(code("483921"), || Err(EntropyError));
        assert_eq!(got, Err(EntropyError));
    }

    #[test]
    fn a_stuck_source_is_an_error_and_not_a_loop() {
        for stuck in [[0; 4], [0xff; 4]] {
            let got = candidates_from(code("483921"), || Ok(stuck));
            assert_eq!(got, Err(EntropyError));
        }
    }

    /// The approval counts from the decision until the gate is closed, and not
    /// for a connection that has not signed in.
    #[test]
    fn a_gate_is_active_from_the_approval_until_it_is_closed() {
        let gate = Gate::default();
        assert!(gate.activate(Active(())).is_none());
        assert!(gate.active().is_none(), "nobody has signed in");
        gate.begin();
        assert!(gate.active().is_none(), "nobody has decided");
        // No channel open was waiting for it.
        assert!(gate.activate(Active(())).is_none());
        assert!(gate.active().is_some());
        gate.close();
        assert!(gate.active().is_none(), "the gate is still open");
        assert!(gate.activate(Active(())).is_none());
        assert!(gate.active().is_none(), "a closed gate was opened");
    }
}
