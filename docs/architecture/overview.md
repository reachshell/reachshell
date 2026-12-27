# Architecture overview

Living document. It describes the intended shape; update it in the same change that alters the shape. Vocabulary: [GLOSSARY.md](../../GLOSSARY.md). Reasons behind the shape: [docs/adr](../adr/).

## The three roles

One codebase, three roles, two executables: `reachshell` (command line: helper, relay, and the host's terminal mode) and the host app (the same host core with a window).

```
   HELPER'S COMPUTER                 RELAY                    HOST'S COMPUTER
┌──────────────────────┐      ┌───────────────┐      ┌──────────────────────────┐
│ agent (Claude/Codex) │      │               │      │  GUI / terminal mode     │
│        │ shell tool  │      │  pairs two    │      │  invite · approval ·     │
│        ▼             │      │  connections  │      │  live view · disconnect  │
│ reachshell exec …    │      │  by session   │      │           ▲              │
│        │ local IPC   │      │  ID, copies   │      │           │ events       │
│        ▼             │ WSS  │  bytes        │ WSS  │           │              │
│ session process      ├─────►│               │◄─────┤  host core               │
│  SSH client          │      │  sees only    │      │   SSH server (no listen) │
│  audit log           │      │  ciphertext   │      │   command runner         │
└──────────────────────┘      └───────────────┘      │   audit log              │
                                                     └──────────────────────────┘
        ◄───────────────── SSH, end to end ─────────────────►
```

Both endpoints dial out to the relay over WebSocket on TLS (port 443). Nothing listens on the host. Inside the paired WebSocket streams runs one SSH connection whose endpoints are the session process and the host core.

## Connection sequence

1. **Host starts.** Reads the relay address from its configuration (asked for on first start; there is no built-in default). Generates, in memory only: a one-time Ed25519 SSH host key, a random session ID, a random one-time secret. Registers the session ID at the relay. Builds the invite from relay address, optional relay access token, session ID, host-key fingerprint, one-time secret.
2. **Invite travels** from host person to helper over a channel they already use (chat, mail).
3. **Helper connects.** `reachshell connect` starts the session process, which joins the session ID at the relay. The relay now copies bytes between the two.
4. **SSH handshake.** Key exchange is `mlkem768x25519-sha256` and nothing else; either side aborts on any other offer. The helper checks the host key against the fingerprint in the invite and aborts on mismatch.
5. **Authentication.** The helper proves possession of its device key (SSH public-key authentication) and then presents the one-time secret together with a random six-digit verification code it has just drawn for this connection ([ADR 0008](../adr/0008-random-verification-code.md)). The host compares the secret in constant time. The helper's label travels as the SSH user name; the host shows only its ASCII graphic characters and non-ASCII letters and numbers (without the blank Hangul fillers), with each run of whitespace as one space, at most 64 characters, and as `unknown` if none of this is left. A connection has 30 seconds to complete authentication. The session is now pending.
6. **Verification code.** The helper side prints the code it drew. The host side, which received it during authentication, shows it among two decoys.
7. **Approval.** The helper tells the host person the code; the host person picks it from the three shown. The right pick is the approval and makes the session active. Until then the host opens no channel: one session-channel open is held unanswered, any further one is refused. A wrong pick, Deny, or no answer within 5 minutes closes the connection and spends the invite.
8. **Session.** The helper opens one SSH channel per command or transfer. Until commands run (milestone 1), a connection gets one session channel and every request on it fails.
9. **End.** Either side disconnects, or the transport drops. The host kills every process the session started, spends the invite, and both sides close their audit logs.

### Host core and front end

The host core knows no UI. For each connection it sends events (approval request, session active, session ended, and so on) on a bounded channel and takes decisions on another. The front end answers an approval request with exactly one decision; a decision sent at any other time is ignored. Dropping the decision sender disconnects: while pending it is a denial. If the front end closes the event channel, or does not take an event within 5 seconds while the session is starting, the connection is closed: without a live view there is no session. Every connection that reached pending ends with exactly one session-ended event.

Closing is bounded: a peer or relay that does not take the goodbye within 5 seconds loses the stream. A dead peer is detected by the SSH keepalives within about 60 seconds, or within 90 seconds when a write to it is blocked.

### When an invite is spent

An invite is spent by the first of: the end of its session; Deny, a wrong code pick or no decision in time; five failed authentications; expiry (15 minutes unused, configurable); the host program closing or its front end no longer taking events. A failed authentication is a wrong or malformed password, the correct password under another user name than the public-key step used, or a refusal by the admission policy, on a connection that has proven a device key; a password offered without one is refused and not counted. While a session is pending or active, attempts on other connections are refused and not counted. A connection that drops *before* authentication completes does not spend the invite or count as a failure, so a network blip costs nothing. A stranger who knows the session ID can use up the five attempts. A drop after authentication ends the session and spends the invite; while pending, it also withdraws the approval request.

## Commands

A command is executed by the command runner of the host core: it writes the command text to a new file in a directory that other users have no access to (on Unix under the temporary directory, on Windows inside the user's profile), and starts the chosen shell on that file, so the text is never part of a command line. The shell's standard input is closed, it starts in the host user's home directory, and it inherits the host program's environment unchanged. The file is removed when the command ends. Without a named shell the host uses `sh`, or on Windows `pwsh` if it is on the `PATH` and `powershell` otherwise; `cmd` and `powershell` are taken from the system directory only. Output is streamed back as SSH channel data (stdout) and extended data (stderr), in chunks of at most 32 KiB over a bounded channel, so a slow helper holds the command back; the exit code is the SSH exit status.

- Every command starts in a group of its own, a Job Object on Windows and a new session on Unix, and is a member before it executes anything. The runner holds the groups of all running commands; together they are its part of the kill group.
- Commands have no controlling terminal (Unix) and no console of the host program (Windows): a program that wants to ask for something there, such as `sudo` asking for a password, fails instead of prompting the host person.
- A group is killed when its shell exits, so nothing a command left in the background outlives it; when the timeout passes; when the consumer of the output goes away; and when the runner is told to kill everything or is dropped. What a group cannot hold is in the [threat model](threat-model.md), threat 12.
- A command text with a NUL byte or longer than the limit is refused.
- Commands may run concurrently, each on its own channel.
- There is no pseudo-terminal. Programs that insist on one will fail; that is accepted in v1.
- Every command has a timeout. The default is finite.
- The live view and the audit log receive the same events the helper receives, from the same place in the code, so they cannot diverge.

## Audit log

One file per session on each side, JSON Lines. Every record contains the SHA-256 of the previous record's bytes. Records: session opened (fingerprints, verification code, helper label, relay, privilege level, versions), command started, command finished (exit code, output, output hash), transfer (path, size, content hash), session closed (reason, hash of the previous record).

The two logs are independent and not byte-identical: clocks, local paths, arrival order of concurrent commands, and the amount of output received before a drop all differ. They are matched by content. The helper numbers each command and transfer; both sides record that number with the hash of the command text and of the output, so `reachshell audit compare` can line the two files up record by record. `reachshell audit verify` checks one file's chain.

The chain detects an edit in the middle of a log that leaves the later lines as they were. It does not cover the last record, which no later record hashes. It is unkeyed: anyone who can write the file can rewrite it from any line onward, or cut lines off the end (which then shows as a log that is not closed, that is, does not end with session closed); the other side's copy is the cross-check.

Diagnostic logging (`tracing`) is separate and never contains secrets, command text, or command output.

## Relay

Stateless beyond an in-memory table of waiting and active sessions. It authenticates nobody; knowledge of a session ID lets a connection join, and SSH authentication at the host decides the rest. It enforces resource limits and, if configured, an access token. It logs connection metadata only.

It bounds how long a side waits, how long a session lasts and how many bytes it carries, and it ends a pair when one peer does not accept a message within 30 seconds. Connections are limited in three ways:

- **In total**, 4096 by default, counting those in the handshake, waiting and paired. Beyond that, new connections are dropped unanswered.
- **Per client**, 20 by default. An IPv4 address is one client, and so is an IPv6 /64; an IPv4-mapped IPv6 address counts as its IPv4 address.
- **Where the client address comes from** is configured. By default it is the TCP peer, and `X-Forwarded-For` is ignored. Behind a TLS terminator that would count every user as the terminator, so the relay can instead take the right-most `X-Forwarded-For` entry, falling back to the TCP peer if it is absent or not an address. This is only safe when the relay is reachable exclusively through a proxy that sets the header. In this mode the per-client limit applies once the request headers are in; before that only the total and the handshake timeout apply.

## Crates

```
crates/
  reach-proto     invite codec, relay frame format, verification-code derivation,
               shared types. Pure: no I/O, no async, no clock.
  reach-audit     audit-log writer and verifier.
  reach-tunnel    relay client: turns a relay WebSocket into an async byte stream.
  reach-relay     the relay, as a library.
  reach-host      host core: SSH server role, authentication, approval state machine,
               command runner, transfers. Emits events; knows no UI.
  reach-client    helper core: SSH client role, session process, local IPC.
  reach-term      terminal front end over reach-host events (`host --no-gui`).
  reach-gui       egui front end over reach-host events; builds the host app.
  reachshell   the command-line executable: argument parsing and wiring only.
  reach-e2e       test-only package: end-to-end, invariant and adversarial tests
               that need all three roles.
```

Dependency direction, top to bottom:

- `reachshell` → `reach-term`, `reach-host`, `reach-client`, `reach-relay`
- `reach-gui` → `reach-host`
- `reach-term` → `reach-host`
- `reach-host`, `reach-client` → `reach-tunnel`, `reach-audit`, `reach-proto`
- `reach-relay` → `reach-proto` only
- `reach-tunnel`, `reach-audit` → `reach-proto`

Nothing depends on `reachshell`, `reach-gui` or `reach-term`. `reach-host` and `reach-client` do not depend on each other; they meet only in `reach-e2e`.

Platform-specific code sits in a `platform` module inside the crate that needs it, behind a trait with one implementation per OS.

## Repository layout

```
AGENTS.md                 working agreement for agents and contributors
GLOSSARY.md               the project's vocabulary
Cargo.toml                workspace, shared lints, shared dependency versions
rust-toolchain.toml       pinned toolchain
deny.toml                 cargo-deny policy
crates/                   see above
fuzz/                     cargo-fuzz targets
docs/
  architecture/           overview.md (this file), threat-model.md
  adr/                    decision records
  engineering/            rust-guidelines.md, testing.md
  superpowers/specs/      dated design documents
  superpowers/plans/      dated implementation plans
```

## Seams for later

- **Paired devices:** authentication in `reach-host` asks one policy object "is this device key allowed, and is approval required?". v1 has a single policy (any key with the right one-time secret; approval required).
- **MCP:** a second front end in `reachshell` over `reach-client`, beside the CLI.
- **Verified names:** attestations attached to a device key, shown in the approval dialog and written to the audit log.
- **Managed server:** accounts, single sign-on, administration UI and installer arrive later as a control plane in its own crates. `reach-relay` stays the data plane and gains no knowledge of users; it consults one admission-policy trait (v1: optional access token) that the control plane will implement.
