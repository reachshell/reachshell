//! What one relay grants to its users.

use std::time::Duration;

use reach_proto::limits::{INVITE_TTL, PAIRING_GRACE};

/// Resource limits of a relay.
#[derive(Clone, Copy, Debug)]
pub struct RelayLimits {
    /// How long a host may wait for a helper.
    pub invite_wait: Duration,
    /// How long a helper may wait for a host.
    pub pairing_grace: Duration,
    /// How long a paired session may last.
    pub max_session: Duration,
    /// Payload bytes one paired session may carry, both directions together.
    pub max_bytes: u64,
    /// Concurrent connections from one address, waiting, paired or still in
    /// the handshake.
    pub per_address: u32,
}

impl Default for RelayLimits {
    fn default() -> Self {
        Self {
            invite_wait: INVITE_TTL,
            pairing_grace: PAIRING_GRACE,
            max_session: Duration::from_secs(8 * 60 * 60),
            max_bytes: 1 << 30,
            per_address: 20,
        }
    }
}
