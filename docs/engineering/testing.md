# Testing

This is a tool that hands out remote command execution. Tests are how we know the security invariants hold after every change, on every platform.

## Test-first

Work proceeds red, green, refactor: write a test that fails for the right reason, make it pass with the least code, then tidy. A change without a test that would have failed before it is incomplete. For a bug, the first commit is the test that reproduces it.

## Layers

| Layer | What it covers | Where | Runs |
|---|---|---|---|
| Unit | Pure logic: invite codec, frame format, verification-code derivation, log chaining, state machines | `#[cfg(test)]` beside the code | every push |
| Property | Round-trips and invariants over generated input (`proptest`): `decode(encode(x)) == x`, decoders reject or accept but never panic, a log with any record altered fails verification | beside the code | every push |
| Component | One crate against in-memory fakes: host core over a duplex stream, relay with fake sockets, session process over in-memory IPC | `crates/*/tests/` | every push |
| End-to-end | Relay, host and helper together in one process over loopback, real SSH, real child processes | `crates/reach-e2e/tests/` | every push, all three OS |
| Security invariants | One named test per invariant in the [threat model](../architecture/threat-model.md) | `crates/reach-e2e/tests/invariants/` | every push, all three OS |
| Adversarial | A hostile peer in each position: lying relay, wrong host key, wrong secret, key-exchange downgrade, oversized lengths, second helper, replayed invite, connection cut at every protocol step | `crates/reach-e2e/tests/adversarial/` | every push |
| Fuzz | Every parser that reads bytes from outside: invite, relay frames, IPC messages (`cargo-fuzz`) | `fuzz/` | short run per push, long run nightly |
| Platform | Shell selection, quoting, exit codes, encodings, process-tree kill, file permissions, per OS | `crates/reach-host/tests/` | every push, all three OS |
| GUI | View logic as plain state transitions (event in, view model out). No pixel tests. | `crates/reach-gui` | every push |
| CLI | The executable's arguments, output and exit codes | `crates/reachshell/tests/` | every push |

## Rules

- **Invariants are tested by name.** Each numbered invariant in the threat model has a test whose name contains its number (`invariant_1_no_channel_before_approval`). Adding an invariant adds a test in the same change.
- **Failure paths are first-class.** For each step of the connection sequence there is a test where that step fails or the connection drops there, asserting the invite is in the state the overview defines for that step ("When an invite is spent") and no process survives.
- **Deterministic.** No sleeps, no real clock, no fixed ports, no dependence on the network. Time is paused and advanced; ports are assigned by the OS; randomness in tests is seeded.
- **Real shells on real platforms.** Command execution is tested against the actual shells on each CI runner, including output that is not UTF-8, very large output, commands that ignore termination, and commands that spawn grandchildren.
- **Secrets stay out of logs**, checked: an end-to-end test runs a full session with known secret values and searches every diagnostic log and error message for them.
- **A fuzz finding becomes a unit test** with the offending input, committed with the fix.
- **Flaky means broken.** A test that fails intermittently is fixed or deleted the day it is noticed, never retried.

## CI

Every push: format, clippy, `cargo deny`, `cargo audit`, all test layers on Windows, macOS and Linux, short fuzz run. Nightly: long fuzz run, dependency advisory check. A red main branch is the top priority.

## Outside automated tests

- Before each release: a manual session on a freshly installed machine of each OS, following the user documentation exactly.
- Before 1.0: an external security review of the invite, rendezvous and approval design.
