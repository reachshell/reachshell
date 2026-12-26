---
status: accepted
---
# Device keys, no accounts

A helper is identified by a device key generated on first use, plus a self-chosen label shown as unverified. There are no accounts and no login in v1. The host person knows who is connecting because they handed over the invite themselves and compared the verification code. Accounts would turn the relay into an identity provider: harder to self-host and a far more valuable target.

## Consequences

- Audit logs name a device-key fingerprint, not a person.
- Verified names (company login, GitHub) may later be attached to a device key as attestations. Security must never depend on them: the invite, the pinned host key and the approval stay sufficient on their own.
- Paired devices build on the same key: a host permanently trusting one device key.
