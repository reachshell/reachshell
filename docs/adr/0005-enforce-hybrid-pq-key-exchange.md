---
status: accepted
---
# Only the hybrid post-quantum key exchange

Both SSH roles offer and accept exactly one key exchange, `mlkem768x25519-sha256` (RFC 10042), and abort on anything else. Session traffic can be recorded today and attacked later, so classical-only exchange is not acceptable, and because we ship both endpoints there is no interoperability reason to allow a fallback. The hybrid keeps X25519's protection if ML-KEM or its implementation fails.

## Consequences

- No negotiation means no downgrade attack, and also no gradual migration: changing the algorithm is a protocol version change that both sides must ship.
- Standard SSH clients older than OpenSSH 9.9 cannot talk to a host, should a `ProxyCommand` mode be added.
