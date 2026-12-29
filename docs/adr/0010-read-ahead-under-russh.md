---
status: accepted
---
# The helper reads ahead under russh

`russh` 0.67.1 flushes outside the `select!` in which it reads, on both sides: while a side writes, it does not read. When both had much to send over a path that buffers little, each waited for the other to read, until the host ended the session after 30 seconds as one whose helper takes nothing. So the helper puts an adapter under `russh` (`ReadAhead` in `reach-tunnel`): while a write or a flush of the stream is held up it takes what arrives into a buffer of at most 4 MiB, which the next reads get first, in order, and an end or an error after it. One side that goes on reading breaks the cycle, and the helper is the side where the amount is known: its windows let an honest host have at most 2 MiB on the way, on 8 channels of 256 KiB, while the host's own windows are larger and what a helper sends into them is not the host's to trust. The adapter has no task and no channel; it works in the poll of the write that waits, which is sound because `russh` polls both directions from one task. `russh` reads no more once a write has failed, and a close that was read ahead makes the next write fail; so a failure is held back, and the write said to be done, until the reader has got all that was read ahead, with what has arrived by the time of the failure, and the end of it.

## Considered options

- **Fork or patch `russh`** so that it reads while it flushes. Rejected: a dependency from outside crates.io, and a private fork of the SSH library is a standing security liability ([ADR 0008](0008-random-verification-code.md)).
- **Another version of `russh`.** Rejected for now: it is not known whether one has this fixed, and what this project relies on in 0.67.1 would have to be verified again.
- **A task that pumps between the network and a buffer in memory.** Rejected: bytes in the buffer would count as progress though the network never took them, which shifts what the host's 30 seconds measure, on whichever side it runs.
- **Smaller windows.** Rejected: they make the wait rarer and do not remove the cycle.

## Consequences

- A helper can hold up to 4 MiB more, and the host sees that it stands still only after it has taken them.
- A write that is said to be done may have gone nowhere. Nothing is written after it, and the reader, which is served at once, learns of the end next; without a reader nothing waits either, and the 4 MiB stay the bound.
- What has not arrived when a write fails, or is over the 4 MiB, is lost: a goodbye among it then shows as a lost connection, and a result as unknown, never as a wrong one.
- More than 4 MiB while one write waits still ends the session as before: output in very many tiny packets, or a host that ignores the windows.
- The bound rests on the window and the number of channels; both stand beside it in `limits.rs`, with assertions that tie them together.
- If `russh` reads while it writes one day, the adapter can go.
