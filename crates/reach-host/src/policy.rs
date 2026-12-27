//! Who is admitted, asked once per authentication.

use reach_proto::ids::{DeviceKeyFingerprint, OneTimeSecret};

/// The answer of an [`AdmissionPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    /// Not let in.
    Refused,
    /// Let in.
    Admitted {
        /// Whether the host person still has to give approval.
        approval_required: bool,
    },
}

/// Decides whether a device that proved its key may open the session.
pub trait AdmissionPolicy: Send + Sync {
    /// Called with a device key whose possession is proven and the one-time
    /// secret the peer presented. Must not block.
    fn admit(&self, device: &DeviceKeyFingerprint, secret: &OneTimeSecret) -> Admission;
}

/// Version 1: any device key that presents the invite's secret, and approval
/// required.
#[derive(Debug)]
pub struct InvitePolicy {
    secret: OneTimeSecret,
}

impl InvitePolicy {
    /// The policy of the invite that carries `secret`.
    pub fn new(secret: OneTimeSecret) -> Self {
        Self { secret }
    }
}

impl AdmissionPolicy for InvitePolicy {
    fn admit(&self, _device: &DeviceKeyFingerprint, secret: &OneTimeSecret) -> Admission {
        if self.secret.ct_eq(secret) {
            Admission::Admitted {
                approval_required: true,
            }
        } else {
            Admission::Refused
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reach_proto::ids::{DeviceKeyFingerprint, OneTimeSecret};

    #[test]
    fn any_device_with_the_right_secret_needs_approval() {
        let policy = InvitePolicy::new(OneTimeSecret::from_bytes([7; 32]));
        for device in [[0; 32], [9; 32]] {
            assert_eq!(
                policy.admit(
                    &DeviceKeyFingerprint(device),
                    &OneTimeSecret::from_bytes([7; 32])
                ),
                Admission::Admitted {
                    approval_required: true
                }
            );
        }
        assert_eq!(
            policy.admit(
                &DeviceKeyFingerprint([0; 32]),
                &OneTimeSecret::from_bytes([8; 32])
            ),
            Admission::Refused
        );
    }
}
