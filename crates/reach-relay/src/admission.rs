//! Who may use the relay at all. This is not authentication of a session: that
//! happens end to end, at the host.

use reach_proto::ids::AccessToken;
use reach_proto::relay::Role;
use subtle::ConstantTimeEq;

/// Decides whether a connection may use the relay.
pub trait Admission: Send + Sync + 'static {
    /// `presented_token` is what followed `Bearer ` in the `Authorization`
    /// header, or `None` if there was no well-formed one. Never log it.
    fn admit(&self, presented_token: Option<&str>, role: Role) -> bool;
}

/// Admits everyone.
#[derive(Clone, Copy, Debug, Default)]
pub struct OpenAdmission;

impl Admission for OpenAdmission {
    fn admit(&self, _presented_token: Option<&str>, _role: Role) -> bool {
        true
    }
}

/// Admits those who present the access token, host and helper alike.
#[derive(Debug)]
pub struct TokenAdmission(pub AccessToken);

impl Admission for TokenAdmission {
    fn admit(&self, presented_token: Option<&str>, _role: Role) -> bool {
        // Constant time for equal lengths; the length is not hidden.
        presented_token
            .is_some_and(|token| self.0.expose().as_bytes().ct_eq(token.as_bytes()).into())
    }
}
