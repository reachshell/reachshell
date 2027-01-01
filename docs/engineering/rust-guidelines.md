# Rust guidelines

Rules for this codebase where they differ from, or go beyond, ordinary good Rust. Each rule has its reason; when a rule and its reason part ways, raise it instead of quietly bending the rule. Lints and tool configuration in `Cargo.toml`, `deny.toml` and CI are the enforcement; this file is the why.

## Toolchain

- Stable Rust, exact version pinned in `rust-toolchain.toml`. Everyone, and CI, builds with the same compiler.
- Edition 2024.
- `Cargo.lock` is committed. CI and release builds use `--locked`.

## Safety

- `#![forbid(unsafe_code)]` at the top of every crate. Where an operating-system API leaves no safe route (Job Objects, process groups, named-pipe permissions), prefer a maintained crate that wraps it. If `unsafe` is truly needed, it goes in that crate's `platform` module, the crate switches to `#![deny(unsafe_code)]` with a scoped `#[allow]`, and every block carries a `// SAFETY:` comment stating the invariant.
- Code outside tests returns errors instead of panicking. The workspace lints deny `clippy::unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `todo` and `unimplemented`. No lint watches arithmetic: on values that come from the network, the invite or local IPC use `checked_*`, `saturating_*` or `try_from`, since an overflow panics, in a release as in a debug build: `overflow-checks` is on in the release profile, as it is for the fuzz targets, so what is fuzzed is what is shipped. That is the net and not the rule. Where a number is meant to wrap, write `wrapping_*`. (`clippy::arithmetic_side_effects` is not on: outside tests it reports 65 places, nearly all of them lengths in memory, limits added to the time and the calendar, and an `allow` at each would hide the one that matters.) A panic in the host core is a remote crash.
- The in-test exemptions in `clippy.toml` reach only `#[test]` functions and `#[cfg(test)]` items, not test helpers. So every integration-test file `crates/*/tests/*.rs` starts with `#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]`, and the test-only crate `reach-e2e` carries the same allow at its crate root.
- Every length, count or size read from the network, the invite, or local IPC is checked against a named constant limit before memory is allocated for it.

## Errors

- Library crates define error enums with `thiserror`. Variants say what failed in domain terms (`HostKeyMismatch`, `KeyExchangeRefused`), not which library complained.
- No crate uses `anyhow`. What fails in the `reachshell` executable crate ends as the sentence it prints, a `String`, and an exit code.
- Error messages shown to the host person are written for a non-technical reader. Error text sent across the connection reveals nothing about why authentication failed.

## Secrets

- One-time secrets, private keys and derived key material live in types that zeroize on drop (`zeroize`) and implement no `Display`; `Debug` only hand-written and fully redacted, never derived. This makes printing one a compile error, and debug-printing a containing struct reveals nothing.
- Secrets are compared with `subtle::ConstantTimeEq`.
- Randomness comes from the operating system (`getrandom`). There is one function for it per crate, so tests can see every use.
- Key files are created with owner-only permissions at creation, not fixed up afterwards.

## Cryptography

- Protocols and primitives come from the libraries named in the architecture. Composing them in a new way (a new derivation, a new handshake message) is a design change: it needs an ADR and a threat-model update before code.
- Algorithm choices are constants in one module, tested from both roles.

## Dependencies

Every crate added is code all users trust ([ADR 0002](../adr/0002-rust-with-egui.md)).

- A new dependency needs a sentence in the pull request: what it is for, why the standard library or an existing dependency does not do, who maintains it.
- `default-features = false`, then enable what is used.
- Versions are declared once, in `[workspace.dependencies]`.
- `cargo deny check` (advisories, licences, banned crates, sources) and `cargo audit` pass in CI. Sources are crates.io only; no git dependencies.
- Prefer a little code over a small crate.

## Async

- `tokio` is the only runtime.
- Every network read, write and connect has a timeout. Every channel and buffer is bounded.
- Blocking work (process waits, file hashing) goes through `reach_transfer::blocking` or a dedicated thread; in `reach-host` through its own `panics::blocking`, by which the panic hooks know that a panic there fails only that step. `spawn_blocking` itself, in each of the forms that tokio has in our build, is refused by clippy: its error quotes what a panic said, and an error of ours can reach a screen, a log or the helper. The same is true of the error of any other task, which no lint finds: drop it.
- `reach-proto` has no async, no I/O and no clock, so its logic is tested as plain functions.
- Time is injected (`tokio::time`, paused in tests), so expiry and timeout tests run instantly and deterministically.

## Structure

- Dependency direction between crates is fixed in the [architecture overview](../architecture/overview.md). A new edge between crates is an architecture change.
- Operating-system differences sit in a `platform` module. Where whole functions differ it has one file per OS, each with types and functions of the same names, and the module re-exports those of the system it is built for. Only the command runner of `reach-host` has traits for them; a new difference needs none. A `cfg` for an operating system appears there, in build scripts, and in tests and examples, and nowhere else.
- `reach-host` knows no UI. It emits events; the app and terminal mode are two consumers of the same events.
- Untrusted text reaches a screen only as `reach_text::Shown`, which only the rules of `reach-text` can make; terminal mode also puts it into sentences of its own with `in_line`, which is the same rule. A front end that filtered for itself would sooner or later let something through that the other does not.
- The window draws only what `reach-app` hands it. It cannot make a `Shown`, so it has nothing else of foreign origin to draw.
- Types make illegal states unrepresentable where the state is security-relevant: a connection before approval and a connection after approval are different types, and only the second can open a channel.
- Names follow [GLOSSARY.md](../../GLOSSARY.md).

## Process execution

- The command text from the helper is passed to the shell as data (a file, stdin or an encoded argument), never spliced into a command line the host core builds.
- Children are started inside the kill group before they run any code.

## Logging

- Diagnostic logs use `tracing`. They contain events and identifiers, never secrets, command text, command output or file content.
- The audit log is a separate mechanism in `reach-audit` with its own format and its own tests.

## Style

- `cargo fmt` and `cargo clippy --all-targets -- -D warnings` are clean.
- Public items have doc comments. Comments explain why, and state invariants.
- Commits follow Conventional Commits (`feat(reach-host): …`).
