---
status: accepted
---
# Audit logs live on the endpoints, hash-chained

Each endpoint writes its own audit log of a session; the relay keeps none, because it can read nothing. Each record carries the hash of the one before it, and both sides record the same numbered commands with hashes of their text and output, so the two logs can be compared record by record even though they are not byte-identical. A central log would need the relay to see content, which ADR 0001 rules out.

## Consequences

- There is no single place an organisation can collect logs from. Collection, if wanted, is an export from the endpoints.
- Logs contain command output and therefore whatever secrets the host printed. They are stored readable by the owning user only.
