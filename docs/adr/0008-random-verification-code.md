---
status: proposed
---
# The verification code is random, not derived from the SSH handshake

The verification code was first designed as a value both sides derive from the SSH exchange hash. `russh` 0.67.1 exposes that hash on the client only; the server has no public accessor, and using it would mean maintaining a fork of the SSH library. Instead the helper's program draws a random six-digit code for each connection and sends it to the host in the same authentication message as the one-time secret, inside the encrypted connection to the pinned host key.

This gives up nothing the code is for. A handshake-derived code defends against a party in the middle, and pinning the host key from the invite already excludes that. The code's job is the leaked-invite case: someone else connects first, and the real helper cannot name the code of a connection they did not make. A random per-connection code does exactly that.

## Considered options

- **Fork or patch `russh`** to expose the exchange hash. Rejected: a private fork of the SSH library is a standing security liability.
- **Derive the code from the secret, host key and device key.** Rejected: an attacker holding a leaked invite and the helper's public key could compute the helper's code and search for a device key of their own that produces the same one.

## Consequences

- The code proves nothing about the transport by itself; host-key pinning carries that. If a future mode has no invite to pin from (paired devices), this must be revisited.
- The password field of SSH authentication carries `secret.code`; its format is part of the protocol.
- With a leaked invite, the attacker who connects first chooses the value of the code. That gains nothing: the host serves one session per invite, so while the attacker's is pending the real helper has no session and so no code to tell, and the host person gets none from them. The attacker still has to get the host person to type the attacker's value, which is the same as before.
