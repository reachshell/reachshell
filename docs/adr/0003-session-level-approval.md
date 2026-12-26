---
status: accepted
---
# Approval once per session, not per command

The host person approves a connection once, then watches a live view and can disconnect at any time; individual commands are not prompted. A diagnostic session is dozens of commands that most host people cannot judge, so per-command prompts would be clicked through and add friction without adding safety. This is the model TeamViewer and AnyDesk use.

## Consequences

- The host person's protection after approval is visibility and the disconnect control. Both are therefore non-removable: there is no hidden mode and no build without the live view.
- We do not classify commands as "read-only" or "changing". It cannot be done reliably for arbitrary shell input, and a wrong "safe" label is worse than none.
