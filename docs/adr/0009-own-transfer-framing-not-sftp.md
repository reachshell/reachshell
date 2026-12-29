---
status: accepted
---
# A file is transferred on an exec channel with a header of our own, not by SFTP

`push` and `pull` move one file each. A transfer is one SSH session channel with an `exec` request, as a command is, whose payload is a JSON header (`op`, `seq`, the path, and for a push the size and whether a file may be replaced). After it come the content, in blocks of 64 KiB that the receiver acknowledges with one byte each, the SHA-256 of the content, and an exit status with one of a closed set of reasons. The format is in `reach-proto` (`transfer`) and described in the overview.

A transfer so takes one of the eight places of a session and the next number, like a command. The live view shows it, both audit logs record its start and its end with size and hash, and `audit compare` judges the two. The host has one more parser, which is fuzzed, and every limit on what a helper can make the host hold is ours to set: 1 MiB of content not yet on the disk, 512 MiB a file, one path of at most 4096 bytes.

## Considered options

- **The SFTP subsystem.** Standard, and `sftp` and `scp` programs could use a session through it. Rejected for now: SFTP is about twenty operations (list, rename, remove, set attributes, read and write at any offset), and each would need its bound, its line in the live view and its record, for the sake of two commands. A write at an offset has no whole content to hash, so the logs could not say what arrived. Decided by the maintainer on 2026-12-28, as a first step.
- **`scp`'s protocol** (`scp -t`, `scp -f` as the command). Rejected: it is a convention between two programs and not a specification, it starts a program on the host that we would have to be, and it has no hash and no acknowledgement that content is on the disk.
- **Through `exec`, as base64.** No change to the host. Rejected: slow, bounded by the limits on command output, shown to the host person as a command full of noise, and without a check of the content.

## Consequences

- Hard to reverse once builds are in use: a host and a helper have to agree on the header and the stream, and a host that does not know `op` refuses the request. A change needs a new `op` or a version beside the old one.
- No standard client can transfer a file. SFTP stays a later option, together with the mode for standard SSH clients that ADR 0001 keeps open; it would sit beside this channel, not replace it.
- One file a transfer, whole or not at all: no directories, no resuming, no progress.
- What the two logs may say of one transfer is a table of our own (`reach-audit`, `compare/transfer.rs`) that has to be kept true to the protocol.
