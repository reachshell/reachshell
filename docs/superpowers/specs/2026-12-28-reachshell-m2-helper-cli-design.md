# reachshell milestone 2 — the helper's commands, complete

Date: 2026-12-28 · Status: approved by the user on 2026-12-28 · Builds on: [v1 design](2026-12-26-reachshell-v1-design.md)

Vocabulary: [GLOSSARY.md](../../../GLOSSARY.md). Shape today: [architecture overview](../../architecture/overview.md). Attacks and defences: [threat model](../../architecture/threat-model.md).

## Intent

After milestone 1 a helper's agent can run commands on a host. It cannot yet copy a file, ask what kind of machine it is on, see which sessions it holds, or check that the two audit logs tell the same story. Milestone 2 adds those four things and nothing else: `push`, `pull`, `info`, `sessions`, `audit compare`.

A transfer is new attack surface on both computers: the helper names a path on the host, and the host sends bytes that the helper writes to its own disk. Both directions are built so that only the named path is written, and only when the whole content arrived as sent.

## Goals

1. `reachshell push <local> <remote>` and `reachshell pull <remote> <local>` copy one file, of any content, between helper and host.
2. The host person sees each transfer in the live view as it starts and as it ends: direction, path, size, and the hash of the content. Both audit logs record it.
3. A transfer never leaves a partial or altered file at its target, on either side.
4. `reachshell info` tells the agent what it is working on without running a command.
5. `reachshell sessions` lists the helper's sessions and their state, and a session that ended while nobody watched says why.
6. `reachshell audit compare <mine> <theirs>` says whether a host log and a helper log describe the same session, and where they differ.

## Non-goals

- Directories, globs, several files in one call. A directory travels as an archive made with `exec`.
- Resuming a broken transfer, or showing progress.
- Asking the host person about each transfer. As for commands: approve once, watch live, disconnect at any time.
- SFTP. See "Approaches".
- Showing file content in the live view.

## Anti-goals

- A transfer that can write a path other than the one in its header: through a link swapped in during the transfer, a name the host or the helper chose, or a leftover temporary file that is later taken for the real one.
- A transfer the host person cannot see, or that is absent from the host's audit log.
- A `pull` that lets a hostile host choose where on the helper's computer bytes land, or how many.
- A host whose memory or disk a helper can fill beyond the stated limits.

## Approaches

**1. One SSH channel per transfer, with a small header of our own (chosen).** The same shape as a command: a session channel, an `exec` request whose payload is a JSON header, then bytes. One new parser, fuzzed. Each transfer takes one of the eight places and the next number, so the live view, the limits and the audit logs treat it like a command. Little code, and all of it ours to bound.

**2. The SFTP subsystem.** Standard, and plain `sftp`/`scp` programs could use it later. Rejected for now: SFTP is about twenty operations (list, rename, remove, set attributes, read and write at offsets), each of which would have to be bounded, shown and logged, for the sake of two commands. It stays a good later addition, together with the "standard SSH clients" mode the v1 design keeps open; it would sit beside this channel, not replace it. Decided by the user on 2026-12-28: "erstmal" approach 1, SFTP perhaps later.

**3. Through `exec`, as base64.** No host change. Rejected: slow, bounded by the command output limits, shown to the host person as a command full of noise, and no check of the content.

## What is built

### Transfers

```
reachshell push [-s NAME] [--force] <local> <remote>
reachshell pull [-s NAME] [--force] <remote> <local>
```

- **One regular file.** The source must be a regular file (a link to one is followed on the reading side). At most 512 MiB.
- **The remote path** is UTF-8, at most 4096 bytes, without NUL. A relative one is taken from the directory commands start in (the host user's home). Nothing in it is expanded. The directory above the target must exist.
- **An existing target is refused** unless `--force` is given. Whatever is at the target counts, also a link or a directory; a directory is refused even with `--force` (on Windows that includes a link or junction to a directory). `--force` replaces a regular file or a link and nothing else: a device, a pipe or a socket is refused. The refusal holds against a file that appears during the transfer: without `--force` the last step is a rename that does not replace.
- **Written beside, then renamed.** The receiving side creates a new file next to the target, with a name of its own that cannot exist yet, readable by its owner only; writes into it; compares size and SHA-256 with what the sender said; and only then renames it onto the target. A link at the target is replaced, never followed. Without a match, or on any error or end of session, the new file is removed and the target is untouched. A target that cannot be replaced (read-only, or held open on Windows) fails the transfer the same way.
- **Rights of the new file:** on Unix owner only; with `--force` over an existing regular file, that file's permission bits are kept (the lower nine; never setuid or setgid), and so is its group. If the receiving program may not give the file to that group, only the owner's bits are kept, so that nobody gains access. On Windows the file gets what its directory hands down. The file belongs to the user the receiving program runs as: an elevated host writes root's files, as its commands do.
- **The helper's local file** is opened by the session process, which runs as the same user; the command hands it an absolute path. Content does not pass through the local socket.
- **Exit codes:** 0 done; 1 refused or failed for a stated reason (exists, not found, not a regular file, too large, content did not match, no space, no permission); 125 as for `exec` (no session, session lost).

**On the wire.** The header is the payload of the SSH `exec` request, JSON, with an `op` field: absent for a command (unchanged), `"push"`, `"pull"`, `"info"`. Unknown fields and unknown operations are refused, as today. A command's header keeps its limit of 1024 bytes; a header that names a path may be 32 KiB, which holds any path of 4096 bytes however JSON escapes it.

- `push`: header `{op, seq, path, size, force}`. The helper then sends exactly `size` bytes, then the 32 bytes of their SHA-256, then end of file. The host answers with an exit status: 0, or a non-zero one with one line of reason on the error stream. If the file replaced one that was there, the line `replaced` comes on the normal output, after the acknowledgements and before the 0; the error stream carries reasons of a failure and nothing else.
- `pull`: header `{op, seq, path}`. The host answers with 8 bytes of size (big-endian), then that many bytes, then the 32 bytes of their SHA-256, then exit status 0; or with a non-zero exit status and a reason. A size above the limit ends the transfer on the helper before a byte is written.
- **Bounded memory.** Content is counted in blocks of 64 KiB of the stream, however SSH cuts it; the last block may be shorter; the size and hash bytes are not content. The receiver sends one byte back for each block it has written to disk, and the sender never has more than 16 blocks on the way that were not acknowledged. A receiver that is sent more than that fails the transfer: the bound holds against a sender that ignores it. A slow disk slows the sender; it does not grow a buffer. This does not rely on the SSH library's window handling, and the host sends its acknowledgements from a task of the transfer, never from inside the SSH loop.
- **Time.** No overall limit, and the limit on a command's text does not apply. Each side fails a transfer on which it has seen no progress for 60 seconds, from the header to the exit status: a block received or acknowledged, the hash, the status. The rule that ends a session when the connection takes nothing for 30 seconds stays as it is.
- **Places and numbers.** A transfer takes one of the eight places and the next number in the session's one rising sequence. What the helper refuses before it sends anything (no such local file, too large, local target exists) takes no number and is not logged.

### What the host person sees

A transfer is shown like a command, in the same sanitised block form, with the path in place of the command text (odd spaces, carriage returns and bidi text handled exactly as in command text). A path is one name, so unlike in command text every tab, every newline (the line still breaks after it, also at the end) and every space at the end of the path is shown as a replacement sign:

```
Transfer 4, to this computer (2.1 MiB):
> /home/anna/fix/config.yaml
(transfer 4 finished: written, SHA-256 9f2c…e1)

Transfer 5, from this computer:
> /var/log/app/error.log
(transfer 5 finished: sent 18.4 MiB, SHA-256 03ab…7c)
```

A push that may replace a file says so before anything is written:

```
Transfer 6, to this computer (2.1 MiB), may replace a file that is there:
```

A replaced file is said to be replaced. A failed transfer names the reason. Start and end must reach the screen like a command's start and end, or the session ends.

### Audit records

Three new records on both sides, numbered with the commands: *transfer started* (number, direction, remote path, whether replacing was allowed), *transfer finished* (number, result, size, SHA-256 of the content) and *information sent* (number). The helper's log does not record its local path. A program from before this milestone cannot read a log that contains them; there are no released versions to keep reading.

### `info`

```
reachshell info [-s NAME]
```

Asks the host program, on a channel of its own that takes a place and a number like a command, for: program version, operating system family and architecture, the system's release string where the system gives one without elevated calls (Unix `uname`; not on Windows in this milestone), user name, whether the program runs elevated, the default shell, and which shells can be named. Printed as `key: value` lines; `--json` gives one JSON object. The host shows one line ("The helper asked what kind of computer this is.") and both logs record the request. All of it is said by the host and is untrusted data for the agent.

### `sessions`

```
reachshell sessions [--json]
```

One line for each session of this user: name, state (pending with its verification code, active, ended with the reason). A session process that ends for another reason than `disconnect` leaves a short note with the reason (refused, lost, the host ended it); the first command that names that session, or `sessions`, shows the note once and removes it. Notes older than a day are cleared by `connect`. The lock file of a session stays after it, as today: removing it would let two processes each hold "the" lock of one name (overview, "session process").

### `audit compare`

```
reachshell audit compare <mine> <theirs>
```

Checks both chains first (as `audit verify` does), then that the two files are one host log and one helper log of the same session with the same keys and verification code, then lines up commands and transfers by number: text hash, exit, output hashes; path, size and content hash. Differences that honest logs have are not reported as disagreement, and the documents list them: clocks and order of concurrent records; the shell when none was named; an exit that one side saw as lost, killed or timed out; output hashes of a command that was cut short; a command refused before the host had its text; a transfer that was cut short, where sizes and hashes differ and both sides say failed. One difference is reported as a note and not as disagreement: a `pull` the host sent whole and the helper did not keep (the content did not match, the local disk was full), which the host cannot know. Exit 0 when the logs agree, 1 with the list of differences, 2 when a file is not a usable log.

## Debt paid in this milestone

- The helper's log no longer claims "not elevated": the field is unknown there (REACHSHELL-10).
- A session that ended unseen says why (REACHSHELL-34). The lock file that stays after `disconnect` is by design and gets its sentence in the user-facing help instead.
- A helper whose own audit log is gone or cannot be written ends its session, instead of keeping it open with every command failing (REACHSHELL-27).
- An audit directory that others can write to is refused for every user, not only for root (REACHSHELL-27).
- From REACHSHELL-9: one place of the local interface is kept for `disconnect`, so that long-running requests (now also transfers) cannot lock it out; and channel opens that wait for a host that never answers are bounded.

## Security

- **New invariant 9:** a transfer writes only the path named in its header, and that path changes only when the whole content arrived with the size and hash the sender stated. Tested through the full stack in both directions: content cut short, altered, longer than stated; a link placed at the target and beside it during the transfer; the session ending mid-way.
- **Threat 9 (hostile host, prompt injection, the helper's computer):** `pull` writes only to the local path the helper named, never a name from the host; the size is checked against the limit before anything is written; file content is data for the agent like command output.
- **New parser:** the header with its operations gets a fuzz target; the changed local-socket frames and audit records get seeds for theirs.
- **Limits a helper cannot exceed on the host:** 512 MiB a file, 1 MiB of memory a transfer, eight at once, a path of 4096 bytes. A full disk fails the transfer and removes the partial file.
- **What a transfer does not add:** the helper could already read and write any file the host user can, with `exec`. Transfers add a checked, visible and logged way to do it, not a new right.

## Constraints

- The relay ends a session after 1 GiB in both directions together by default (`relay --max-bytes`). That is why one file is limited to 512 MiB, and why several large transfers can end a session. The file limit is fixed in this milestone, whatever a relay allows.
- No new dependency is expected: `sha2`, `tempfile`, `serde_json` and `rustix` are in the tree.
- The stop list of `AGENTS.md` holds. Nothing here touches the relay, the algorithms or the host's visibility.

## Left to the builder

- Names of the header and record fields, and the exact wording of every line.
- How the host learns its shells and release string, per platform.
- Where the note of an ended session is kept, per platform.
- Order of the work, and how it is cut into tasks.
