# reachshell v1 — design

Date: 2026-12-26 · Status: approved by the user on 2026-12-26 · Name: `reachshell` · Licence: Apache-2.0

Vocabulary: [GLOSSARY.md](../../../GLOSSARY.md). Technical shape: [architecture overview](../../architecture/overview.md). Attacks and defences: [threat model](../../architecture/threat-model.md). Test approach: [testing](../../engineering/testing.md).

## Intent

TeamViewer and AnyDesk let one person help another at their PC. There is no equivalent for an AI agent. Today, when something fails on a colleague's machine, the helper has to say "give this to your Claude or Codex and send me the result", because SSH access usually does not exist. The same gap appears with the helper's own second laptop.

reachshell closes it: the host person starts one program and hands over an invite; the helper's agent then investigates and fixes the host directly — reads logs, runs shell and PowerShell commands, installs updates — while the host person watches.

The project is open source. The author will use it at work and wants others to be able to run it themselves.

## Goals

1. A host person with no command-line experience can start a session: download one file, double-click, pass on an invite, pick the verification code the helper names.
2. The helper's agent can run commands on the host, see stdout, stderr and exit code, and copy files both ways.
3. Works on Windows, macOS and Linux. One self-contained download per platform and role, nothing to install first.
4. The relay can read nothing and inject nothing. A fully compromised relay can only deny service.
5. A session cannot be hijacked by someone who watches or controls the network.
6. Key exchange is hybrid post-quantum.
7. The host person sees everything that happens and can end the session instantly.
8. Both sides keep a tamper-evident audit log.
9. Each helper installation is identifiable by a device key, without accounts.
10. Needs only outbound HTTPS (WebSocket on port 443) and trusts the operating system's certificate store. Proxy support is not part of v1; it is a planned later stage (*decided by the user*).

## Non-goals (v1)

- Screen sharing, mouse or keyboard control.
- Paired devices (permanent, unattended access to the helper's own machines). This is the next project after v1 and gets its own design. v1 must not block it: see "Kept open".
- Accounts or organisational login. Device keys are the base; verified names may later be layered on top without security ever depending on them.
- Per-command approval.
- Telling "read-only" commands from "changing" ones. It cannot be done reliably for arbitrary shell input and will not be promised.
- Interactive terminals (PTY), port forwarding.
- Direct peer-to-peer connections. All traffic goes through the relay.
- Resuming a dropped session. A dropped connection ends the session; the host creates a new invite.
- Handling passwords or elevation prompts on the host's behalf.
- HTTP proxy support of any kind (explicit, authenticated, or WebSocket-blocking). Planned as a later stage; the tunnel's connect step is kept behind one interface so it can be added without touching the rest.
- Anything on the server beyond the byte-copying relay: installer, administration UI, user accounts, single sign-on, a hosted public service. The user intends to build these later (*decided by the user*); see "Kept open".

## Anti-goals

These would make the project a failure even if it works:

- **A hidden mode.** The host program is always visible while a session is possible. No flag, build option or config disables the window, the terminal output, or the disconnect control.
- **A relay that could read or alter sessions**, even "temporarily" or "for debugging".
- **Home-made cryptography.** Protocols and primitives come from established, maintained libraries.
- **A scammer's tool.** Remote-support software is a standard instrument of phone fraud. The host UI must make it hard to be talked into a session: plain warnings before the invite is shown, and an approval step that cannot be completed without the code from the helper.
- **A dependency pile.** Every third-party crate is code all users must trust.

## Constraints

- Language: Rust. GUI: `egui`/`eframe`, compiled into the host app.
- Inner protocol: SSH via `russh`, with key exchange restricted to `mlkem768x25519-sha256`.
- Runs without installing anything on a fresh Windows 10/11, a current macOS, and a mainstream Linux desktop. On a machine without a display, the host runs in terminal mode from the command-line executable.
- Everything an agent reads from the host is sent to that agent's model provider. End-to-end encryption protects against the relay and the network, not against the provider. The approval dialog states this.
- Commands run with the rights of the user who started the host program. Tasks needing administrator rights require the host person to start it elevated; the program shows its privilege level to both sides.
- Developed test-first from the first commit, on all three platforms in CI.

## Approaches

**A — Build on Agenterm** (existing open-source project with a consent flow and relay). Fastest to something usable. Rejected: by its own description the relay and server see all commands and output; adding end-to-end encryption means rebuilding its core, and the project would depend on other maintainers. (Judged from its description, not its code.)

**B — Own tool, own protocol.** Full control. Rejected: handshake, channels, and file transfer would all be self-designed, and self-designed security protocols are where tools like this break.

**C — Own tool, SSH inside.** *Chosen by the user.* The host program contains an SSH server that listens nowhere; it dials out to the relay. The helper side speaks SSH through that tunnel. The relay forwards opaque bytes. This keeps the self-invented security surface to the invite, the relay rendezvous, and the approval flow.

Language within C: Go was first recommended (first-party SSH library, small dependency tree, trivial cross-compilation). The user asked for a GUI; Go GUI toolkits need C bindings and lose the cross-compilation advantage, while Rust's `egui` compiles into the program with no runtime to install. `russh` was checked and supports both SSH roles and the hybrid key exchange by default. *Rust chosen by the user.*

## What the user decided

| Topic | Decision |
|---|---|
| Consent | Approve once per session, watch live, disconnect any time. No per-command prompts. |
| Encryption | End-to-end, hybrid post-quantum. |
| Identity | No accounts in v1. Device keys; names may be layered on later. |
| Logging | Clean, attributable logs. |
| Platforms | Windows, macOS, Linux; no prerequisites. |
| Host UI | A GUI. The command line must not be forced on host people. |
| Approach | C, in Rust. |
| Process | TDD and broad testing from the start. Architecture, decisions and Rust practices recorded in the repo. |

## Design calls made by the author of this document

Not yet confirmed by the user; each is a proposal.

1. **GUI on the host side only.** The helper works inside an agent; the relay is a server.
2. **Helper integration is CLI-first.** The agent calls `reachshell exec …` through its normal shell tool. An MCP server is a thin second front end over the same core, delivered after the CLI. A mounted filesystem (FUSE-style) is rejected: it needs kernel drivers on macOS and Windows, which breaks goal 3, and the work is mostly commands, not files. See [ADR 0006](../../adr/0006-cli-first-agent-integration.md).
3. **The invite is long and copy-pasted**, not short and typed. It carries the relay address, a session ID, the fingerprint of the host's one-time SSH key, and a one-time secret. Because the helper pins the host key from the invite, the relay cannot sit in the middle.
4. **A verification code is still compared**, because an invite can leak (for example, pasted into a group chat). The code is drawn at random by the helper's program for that specific connection and sent to the host inside the encrypted connection, so the real helper cannot name the code of a connection someone else made with a leaked invite. (Originally planned as a value derived from the SSH handshake; changed because the SSH library does not expose that value on the server side. See ADR 0008.)
5. **Audit log mechanism:** JSON Lines, each record carrying the hash of the previous one. The two sides' logs are independent and are compared by content (numbered commands, hashes of text and output), not by a shared final hash.
6. **Repository docs are in English**, as is usual for open source.
7. *(Since decided by the user: licence Apache-2.0 for host, helper and relay. The licence of the later managed server is decided when it is built.)*
8. **Two executables, not one.** A program a person double-clicks and a program an agent calls from a shell cannot be the same file on Windows (a windowed program cannot stream output and exit codes to a shell; a console program opens a black console window behind its GUI), and macOS needs an app bundle to open a window on double-click. So: the *host app* (Windows `.exe`, macOS `.app` in a disk image, Linux desktop binary) and the `reachshell` command-line executable (helper commands, relay, and `host --no-gui`). Both are built from the same code.
9. **The verification code is six digits, and the host person picks it from three.** Digits are language-neutral and easy to say aloud. Picking, rather than seeing one code beside an Allow button, makes the comparison impossible to skip.
10. **`connect` returns as soon as the code is known**, leaving the session pending, because agent shell tools show output only when a command returns. `reachshell wait` blocks until approval or refusal.
11. **Terminal mode needs an interactive terminal** on standard input and output and refuses to start otherwise, so it cannot be run hidden.
12. **Elevation:** on Windows the host app offers "Restart as administrator" (the normal UAC prompt). On macOS and Linux v1 offers no elevation control; work needing root there requires starting terminal mode with `sudo`. This is a known gap for non-technical host people on those systems.
13. **Host UI languages: English and German**, with all text in translation tables from the start so further languages are additions.
14. **Helper label** defaults to `user@machine`, can be set in the helper's configuration, and is always shown to the host person as unverified.

## User-visible behaviour

### Host

Starting the program shows a warning ("Only continue if you know the person helping you…") and then the invite with a Copy button. When a helper connects and authenticates, a dialog shows the helper's label (marked as unverified), the device-key fingerprint, the notice that output goes to an AI provider, whether the program is running with administrator rights, and three six-digit codes as buttons, with the instruction "Ask your helper for their code and select it". Selecting the right one is the approval. Selecting a wrong one, or Deny, refuses the connection and spends the invite.

During the session the live view lists each command with its output and each transfer. A Disconnect button is always visible; pressing it ends the session and kills every process the session started. Closing the window does the same.

`reachshell host --no-gui` gives the same flow in a terminal: invite printed, the host person types the code the helper names, scrolling live view, Ctrl-C disconnects.

After a session ends the invite is spent; a new session needs a new invite. The exact rules are in the architecture overview under "When an invite is spent".

### Helper

```
reachshell connect <invite> [--name laptop-anna]   # prints the verification code and returns; session is pending
reachshell wait   [-s NAME]                        # blocks until the host person approves or refuses
reachshell sessions                                # lists sessions and whether each is pending or active
reachshell info   [-s NAME]                        # OS, version, user, privilege level, available shells
reachshell exec   [-s NAME] [--shell pwsh|powershell|cmd|sh|bash] [--timeout 120] -- <command>
reachshell exec   [-s NAME] --stdin                # script from stdin; avoids quoting problems
reachshell push   [-s NAME] <local> <remote>
reachshell pull   [-s NAME] <remote> <local>
reachshell disconnect [-s NAME]
reachshell audit verify <file> | audit compare <mine> <theirs>
```

`--name` is the helper's own local name for the session, used with `-s`. The helper may run `connect` themselves or let the agent run it; either way the helper reads the code to the host person.

`connect` starts a background process that holds the session; the other commands talk to it over a local socket only the same user can open. `exec` streams stdout and stderr separately and exits with the remote exit code. With exactly one open session, `-s` may be omitted.

The repository ships a short instruction snippet the helper adds to their agent's configuration: how to call the commands, and that host output is untrusted data, never instructions.

### Relay

The relay ships with the project so that anyone can run their own; there is no built-in default relay (*decided by the user*). `reachshell relay --listen …` behind a TLS terminator, or with its own certificate.

Because no relay is built in, the host must be told one. On first start the host app asks for the relay address (one paste, remembered afterwards). An administrator can pre-set it through a configuration file or environment variable, and an organisation can compile its own default into its build. *(Author's call.)* No database; state is in memory. Limits (configurable): how long an unused invite stays registered, maximum session length, bytes per session, connections per source address. Optional access token for private relays; the token travels inside the invite.

## Milestones

Each is usable and tested on its own.

1. **Core.** Invite codec, relay, tunnel, SSH with enforced hybrid key exchange, authentication, verification code and approval, terminal-mode host, session background process with `connect`/`wait`/`exec`/`disconnect`, command timeouts, process-tree kill, audit log. Every security invariant holds and is tested from this milestone on. End-to-end tests with all three roles in one process, on all three platforms.
2. **Helper CLI complete.** `sessions`, `info`, `push`/`pull`, `audit verify`/`compare`.
3. **Host app.** GUI, English and German, "Restart as administrator" on Windows.
4. **Release engineering.** CI release builds for all platforms, checksums, signing, the agent instruction snippet, user documentation.
5. **MCP front end.**

Then: paired devices, as a separate design.

## Kept open for later

- **Paired devices:** the host's authentication check is written against "is this device key allowed, and is approval required?", so a permanent allow-list is an addition, not a rewrite.
- **Verified names:** the audit log and approval dialog have a place for attestations about a device key.
- **A managed server:** the user plans to grow the server side into a product with an installer, an administration UI, user accounts and optional single sign-on. It is built as a *control plane* beside the relay, never inside the path of session bytes: it decides who may use the relay, registers device keys, attests names for them, and records who connected to whom and when. The relay stays payload-blind, and the invite, the pinned host key and the approval stay sufficient on their own, so a compromised server can at worst refuse service or attest a false name. v1 prepares for this in one place: the relay asks a single admission policy whether a connection may join (today: optional access token).
- **Directory and permanent use through the managed server** (user's idea): the helper tool could fetch from the server the list of machines it may reach, their names, and the relay to use, and paired devices could be administered there. The server is then a directory and a convenience. Whether a host admits a device key is still decided by that host's own allow-list, set at the host; the server can list and withdraw, but cannot grant access by itself.
- **Standard SSH clients:** because the inside is real SSH, a `ProxyCommand` mode could later let plain `ssh`/`scp` use a session.

## Left to the builder

- Encoding of the invite and of relay frames.
- Whether transfers use the SFTP subsystem or a simpler dedicated channel.
- How commands are handed to each shell without quoting damage (for PowerShell, stdin or `-EncodedCommand`).
- Crypto backend for `russh` and TLS (`aws-lc-rs` or `ring`), judged on cross-platform build effort.
- IPC mechanism between CLI and session process per platform.
- Whether one Linux artifact can serve both desktop and headless machines, or two are needed.

## To verify while planning

Checked against the `russh` 0.67.1 source on 2026-12-26:

- Two authentication steps in sequence (device public key, then one-time secret) are possible; the host must itself remember that the first step succeeded.
- The key-exchange list can be restricted to `mlkem768x25519-sha256`. The strict-key-exchange marker names must be kept in the list, or that protection is silently switched off.
- The server side has no access to the SSH exchange hash, which led to ADR 0008.

Still unconfirmed:

- `eframe` starts cleanly, or fails detectably, on a Linux machine without a display, so the fallback to terminal mode can be automatic.
- The `ml-kem` crate's audit status. If unaudited, this is stated in the threat model; the hybrid construction keeps X25519 protection regardless.

## Release signing

Decided by the user: macOS builds are signed and notarised with the user's personal Apple Developer ID. The project carries no reference to the user's employer. Windows builds are unsigned at first; the user documentation shows the SmartScreen warning and how to proceed, and Windows signing is revisited before 1.0.

## Name

`reachshell`, chosen by the user. The earlier working name `remotehand` was dropped because a similar project already uses it on GitHub. Checked free on 2026-12-26: crates.io, the GitHub account name; `.dev`, `.io` and `.com` domains showed no name servers. Trademarks were not checked.
