//! What one relay grants to its users.

use std::time::Duration;

use reach_proto::limits::{FORWARD_SEND_TIMEOUT, INVITE_TTL, PAIRING_GRACE};

/// Where the address of a client, as counted by [`RelayLimits::per_address`],
/// comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClientAddress {
    /// The peer of the TCP connection. `X-Forwarded-For` is ignored.
    #[default]
    Peer,
    /// The right-most entry of the `X-Forwarded-For` request header, or the TCP
    /// peer if that is missing or not an IP address.
    ///
    /// Only safe when the relay is reachable exclusively through a proxy that
    /// sets the header. Anyone who can connect directly chooses their own
    /// address and so escapes the per-address limit.
    ForwardedFor,
}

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
    /// How long a peer may take to accept one message before the pair ends.
    pub forward_send_timeout: Duration,
    /// Concurrent connections from one client, waiting or paired. An IPv4
    /// address is one client, and so is an IPv6 /64.
    ///
    /// With [`ClientAddress::Peer`] a connection counts from the start. With
    /// [`ClientAddress::ForwardedFor`] it counts once its request headers are
    /// in; until then only `max_connections` and the handshake timeout bound it.
    pub per_address: u32,
    /// Where the client's address comes from.
    pub client_address: ClientAddress,
    /// Concurrent connections from everyone together, including those in the
    /// handshake. Beyond it, new connections are dropped unanswered.
    pub max_connections: u32,
}

impl Default for RelayLimits {
    fn default() -> Self {
        Self {
            invite_wait: INVITE_TTL,
            pairing_grace: PAIRING_GRACE,
            max_session: Duration::from_secs(8 * 60 * 60),
            max_bytes: 1 << 30,
            forward_send_timeout: FORWARD_SEND_TIMEOUT,
            per_address: 20,
            client_address: ClientAddress::Peer,
            max_connections: 4096,
        }
    }
}
