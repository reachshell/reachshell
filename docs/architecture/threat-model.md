# Threat model

Living document. A change that adds a network message, a parser, a stored secret, or a new way to start a session updates this file in the same change. Vocabulary: [GLOSSARY.md](../../GLOSSARY.md).

## What is protected

1. The host: nobody runs a command there without an approval by the host person for that specific connection.
2. Session content: commands, output and files are readable only at the two endpoints.
3. The helper's computer: nothing from the host can act on it.
4. The record: each side can show afterwards what happened.

## Trust assumptions

- The host person trusts the helper. The helper may run anything the host's user account may run; that is the product. The defences against a bad helper are visibility, the disconnect control, and the log — not restriction.
- Both endpoints' operating systems are uncompromised. Malware already on either machine is out of scope.
- The relay is **not** trusted for confidentiality or integrity, only (weakly) for availability.
- The channel that carries the invite and the verification code (chat, phone) is one the two people already trust to identify each other. It need not be confidential forever: see "Invite leaks".
- The agent's model provider sees everything the agent reads. This is disclosed, not prevented.

## Threats and defences

| # | Threat | Defence | Residual risk |
|---|---|---|---|
| 1 | Relay operator or intruder reads or alters traffic | SSH end to end; relay sees ciphertext. Host key pinned from the invite, so the relay cannot substitute itself. | Metadata: addresses, timing, sizes. Denial of service. |
| 2 | Network attacker between an endpoint and the relay | Same as 1, plus TLS to the relay. | As 1. |
| 3 | Traffic recorded now, decrypted later with a quantum computer | Hybrid key exchange `mlkem768x25519-sha256`, enforced by both roles. | Depends on ML-KEM and its implementation holding; X25519 still protects against classical attackers. |
| 4 | Invite leaks before use (wrong chat, shoulder, clipboard sync) | Attacker can connect and authenticate, but the host person must still approve, and the attacker's verification code is not one the real helper can confirm. The host shows it among two decoys drawn from the operating system's randomness, so a guess or a careless click ends the connection; no channel is opened before the right pick. Invite is single-use and expires. | A host person who gets the code from the attacker instead of from the person they meant to invite. |
| 5 | Invite leaks after use (chat history, model provider logs) | Spent as defined in the overview ("When an invite is spent"); host key and secret existed only in memory. | None known. |
| 6 | Guessing or enumerating sessions at the relay | Session ID and secret are long random values; the ID alone only reaches the SSH handshake. Failed authentications are capped and spend the invite; they are counted only after the peer has proven a device key, and not while a session is pending or active. A connection that has not authenticated within 30 seconds is closed. Wrong secret, malformed password and spent invite get the same answer. | Someone who learns a session ID can spend the invite (nuisance). |
| 7 | Second connection during a pending or active session | Host accepts exactly one authenticated, approved connection per invite and refuses further attempts without counting them; relay pairs one helper per session. | — |
| 8 | Fraud: host person is talked into starting a session by a stranger | No hidden mode. Warning before the invite appears. Approval is given by picking the code the helper named, so it cannot be clicked through. Live view and disconnect always present. | Social engineering cannot be fully engineered away. |
| 9 | Hostile host feeds the agent instructions through command output or file content (prompt injection), aiming at the helper's computer | Shipped agent instructions mark host output as untrusted data. The helper's agent permissions stay in force. `pull` writes only to the path the helper named. | Depends on the agent and its configuration. Documented prominently for helpers. |
| 10 | Agent error damages the host (`rm -rf`, wrong machine) | Session names in every command; `info` shows which machine; live view; disconnect ends the kill group; audit log. | Damage done before the host person reacts. No undo. |
| 11 | Other local user on the helper's machine drives the session | Local IPC endpoint restricted to the owning user. Device key file readable by owner only. | Same-user malware (out of scope). |
| 12 | Processes outlive the session | Every command runs in a new session (Unix) or Job Object (Windows) that it joins before it executes anything. Its processes are killed when the command's shell exits, on timeout, and when the command runner is told to kill everything or is dropped. On Windows no process may break away, and the jobs close with the host program however it ends. | Unix: what is killed is the command's process group. A process survives if it leaves that group: `setsid`, `setpgid`, daemons, and job control (`set -m; cmd &` in bash, which `sh` is on some systems, gives the job its own group; dash turns job control off without a terminal). So does one that has gained privileges the host lacks (`sudo` without a password, set-user-ID). If the Unix host program is killed by a signal or aborts, nothing kills the groups; front ends must turn a signal into an orderly end. Windows: processes that other services start on request (WMI, Task Scheduler, services, elevation through UAC) are not in the job, and neither is anything run inside the Windows Subsystem for Linux. |
| 13 | Malformed input crashes or exploits a parser (invite, relay path, frames, access-token and `X-Forwarded-For` headers, helper label, authentication password, command header, IPC, SSH, audit log) | Safe Rust, `unsafe` forbidden outside reviewed platform modules; parsers fuzzed; size limits on every length field. | Bugs in dependencies. |
| 14 | Compromised dependency or build | Lockfile committed; `cargo-deny` and `cargo-audit` in CI; minimal dependency set with a written reason per crate; signed release artifacts with checksums. | Residual supply-chain risk is the largest standing risk of the Rust choice. |
| 15 | Secrets leak through logs or crash output | Secrets held in zeroizing types with no `Display` and only a redacted `Debug`; diagnostic logs carry no secrets, commands or output. | Audit logs deliberately contain command output, which may include secrets from the host. Stated to both people. The SSH library keeps its own copies of the authentication password that are not zeroized, and logs the unsanitised SSH user name at debug level through `log`. |
| 16 | Tampering with the audit log | Hash chain per log; the two sides' logs can be compared record by record. | The chain is unkeyed: anyone who can write the file can rewrite it from any line onward, or cut lines off the end (which then shows as a log that is not closed). A well-formed change to the last record also passes. The other side's copy is the cross-check. |
| 17 | Relay abuse (free bandwidth, flooding, holding sessions) | Limits on waiting time, session length, bytes, time to accept a message, connections per client (IPv4 address or IPv6 /64) and connections in total; optional access token. Behind a proxy the client address can be taken from the right-most `X-Forwarded-For` entry, off by default. | Someone with many addresses can fill the total and lock others out. If `X-Forwarded-For` is trusted while the relay is reachable directly, the per-client limit can be bypassed; if it is not used behind a proxy, all users share one client's limit. A public relay needs an operator who watches it. |
| 18 | A peer or relay that stops reading or answering keeps the host waiting, or a flood of channel opens piles up before approval | At most one channel open is held, the rest are refused at once. Approval has a 5-minute limit, closing a connection a 5-second limit, a dead peer is detected within about 60 s by SSH keepalives, or within 90 s when a write is blocked, and every event to the front end has a bounded wait. | Someone holding the invite can leave an approval request open for 5 minutes. |
| 19 | Another local user on the host reads or alters a command, or its text is taken for something else than shell input | The text goes into a new file with a random name in a new directory, never onto a command line. Unix: under the temporary directory, directory mode 0700, file mode 0600. Windows: under `%LOCALAPPDATA%\reachshell\run`, refused unless that resolves to a place inside `%USERPROFILE%`, with no fallback; what keeps others out is the access list the directory inherits from the profile, by default the user, SYSTEM and Administrators. Text with a NUL byte is refused. The file is removed when the command ends. Shells are found by absolute path only, never in the current directory; `cmd` and `powershell` only in the system directory. | A profile whose access list was widened is not detected. A host program that is killed, or a file Windows will not give up, leaves the file behind in that directory. `sh`, `bash` and `pwsh` come from the host user's `PATH`. `cmd` reads its file in the console code page, so non-ASCII text may not run as shown. |
| 20 | A command writes past the live view to the host person's terminal, or types into it: forged output, answers to the host program's prompts, keystrokes left for the person's shell | Unix: every command starts in a new session and so has no controlling terminal: `/dev/tty` cannot be opened, and terminal input cannot be injected without one (short of root). Windows: a command gets a console of its own without a window. | Unix: a process of the same user can still open the terminal device by its path (for example `/dev/ttys003`) if it finds it, and write to it. Windows: a process can attach to the console of the host program on purpose; the own console prevents accidental use, not intent. |

## Security invariants

These hold in every build and are each covered by a test that fails if they break.

1. The host core opens no SSH channel before approval. (`invariant_1_no_channel_before_approval` in `reach-host`; the types add that a channel can only be accepted with an approval to show.)
2. Both roles refuse any key exchange other than `mlkem768x25519-sha256`.
3. The helper refuses a host key that does not match the invite.
4. An invite admits at most one approved session, ever.
5. The host program cannot run without a visible live view and disconnect control. Terminal mode refuses to start unless standard input and standard output are an interactive terminal.
6. Ending a session terminates every process it started. (`invariant_6_drop_kills_everything` in `reach-host`.)
7. One-time secrets and private keys never appear in any log.
8. The `reach-relay` crate has no dependency on SSH code and no code path that parses session payload.

## Open

- Audit status of the `ml-kem` crate used by `russh` is unconfirmed.
- Corporate endpoint-protection products may flag a remote-execution tool regardless of signing.
