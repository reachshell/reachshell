//! Whether an invite can still start a session. Pure: the caller passes the
//! time in.

use std::time::Instant;

use reach_proto::limits::{INVITE_TTL, MAX_AUTH_FAILURES};

/// Why an invite can no longer be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpendReason {
    /// Its one session is over.
    SessionEnded,
    /// The host person refused.
    Denied,
    /// The host person picked a decoy instead of the verification code.
    WrongCode,
    /// Too many failed authentications.
    TooManyFailures,
    /// Nobody used it in time.
    Expired,
    /// The host program closed.
    HostClosed,
}

/// The state of one invite: unused, carrying its session, or spent.
#[derive(Debug)]
pub struct InviteState {
    created_at: Instant,
    failures: u8,
    session_begun: bool,
    spent: Option<SpendReason>,
}

impl InviteState {
    /// An unused invite created at `now`.
    pub fn new(now: Instant) -> Self {
        Self {
            created_at: now,
            failures: 0,
            session_begun: false,
            spent: None,
        }
    }

    /// Why the invite is spent at `now`, if it is. An unused invite expires
    /// [`INVITE_TTL`] after it was created; one whose session began does not.
    ///
    /// While a session is running, pending or active, authentication attempts
    /// on other connections are refused without being counted: a stranger's
    /// wrong guesses cannot change what is recorded here during a healthy
    /// session.
    pub fn spent(&self, now: Instant) -> Option<SpendReason> {
        self.spent.or_else(|| {
            let expired = now.saturating_duration_since(self.created_at) >= INVITE_TTL;
            (expired && !self.session_begun).then_some(SpendReason::Expired)
        })
    }

    /// Whether a helper can still be let in at `now`.
    pub(crate) fn admits(&self, now: Instant) -> bool {
        !self.session_begun && self.spent(now).is_none()
    }

    /// Counts a failed authentication; the [`MAX_AUTH_FAILURES`]th spends the
    /// invite. Nothing is counted once the session has begun.
    pub fn record_auth_failure(&mut self) {
        if self.session_begun {
            return;
        }
        self.failures = self.failures.saturating_add(1);
        if self.failures >= MAX_AUTH_FAILURES {
            self.spend(SpendReason::TooManyFailures);
        }
    }

    /// Claims the invite's one session. Succeeds at most once, ever.
    ///
    /// Expiry is not looked at here: ask [`spent`](Self::spent) first.
    ///
    /// # Errors
    ///
    /// The reason the invite is spent. An invite whose session is already
    /// running is reported as [`SpendReason::SessionEnded`]: its session is
    /// used up.
    pub fn begin_session(&mut self) -> Result<(), SpendReason> {
        if let Some(reason) = self.spent {
            return Err(reason);
        }
        if self.session_begun {
            return Err(SpendReason::SessionEnded);
        }
        self.session_begun = true;
        Ok(())
    }

    /// Spends the invite. The first reason stays.
    pub fn spend(&mut self, reason: SpendReason) {
        self.spent.get_or_insert(reason);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reach_proto::limits::INVITE_TTL;
    use std::time::{Duration, Instant};

    fn all_reasons() -> [SpendReason; 6] {
        use SpendReason::*;
        [
            SessionEnded,
            Denied,
            WrongCode,
            TooManyFailures,
            Expired,
            HostClosed,
        ]
    }

    #[test]
    fn fifth_failure_spends() {
        let t0 = Instant::now();
        let mut s = InviteState::new(t0);
        for _ in 0..4 {
            s.record_auth_failure();
            assert_eq!(s.spent(t0), None);
        }
        s.record_auth_failure();
        assert_eq!(s.spent(t0), Some(SpendReason::TooManyFailures));
    }

    #[test]
    fn expires_after_ttl_when_unused() {
        let t0 = Instant::now();
        let s = InviteState::new(t0);
        assert_eq!(s.spent(t0 + INVITE_TTL - Duration::from_nanos(1)), None);
        assert_eq!(s.spent(t0 + INVITE_TTL), Some(SpendReason::Expired));
    }

    #[test]
    fn a_time_before_creation_is_not_expired() {
        let t0 = Instant::now();
        let s = InviteState::new(t0 + Duration::from_secs(1));
        assert_eq!(s.spent(t0), None);
    }

    #[test]
    fn does_not_expire_during_a_session() {
        let t0 = Instant::now();
        let mut s = InviteState::new(t0);
        s.begin_session().unwrap();
        assert_eq!(s.spent(t0 + INVITE_TTL * 4), None);
    }

    #[test]
    fn second_session_is_refused() {
        let mut s = InviteState::new(Instant::now());
        s.begin_session().unwrap();
        assert!(s.begin_session().is_err());
        s.spend(SpendReason::SessionEnded);
        assert!(s.begin_session().is_err());
    }

    #[test]
    fn begin_after_spend_is_refused() {
        for reason in all_reasons() {
            let mut s = InviteState::new(Instant::now());
            s.spend(reason);
            assert_eq!(s.begin_session(), Err(reason));
        }
    }

    #[test]
    fn failures_do_not_count_once_a_session_has_begun() {
        let t0 = Instant::now();
        let mut s = InviteState::new(t0);
        s.begin_session().unwrap();
        for _ in 0..10 {
            s.record_auth_failure();
        }
        assert_eq!(s.spent(t0), None);
    }

    #[test]
    fn the_first_reason_stays() {
        let t0 = Instant::now();
        let mut s = InviteState::new(t0);
        s.spend(SpendReason::Denied);
        s.spend(SpendReason::HostClosed);
        for _ in 0..10 {
            s.record_auth_failure();
        }
        assert_eq!(s.spent(t0 + INVITE_TTL * 2), Some(SpendReason::Denied));
    }
}
