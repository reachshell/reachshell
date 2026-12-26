---
status: accepted
---
# SSH inside an untrusted relay

Host and helper usually cannot reach each other directly, so both dial out to a relay. We run a complete SSH connection between the two endpoints through that relay, with the SSH server embedded in the host program and listening on no port; the relay only copies bytes. We chose this over a self-designed protocol because handshake, channel multiplexing, integrity and file transfer are where remote-access tools break, and SSH gives all four in audited form.

## Considered options

- **Build on Agenterm.** Fastest start, but its relay sees commands and output; end-to-end encryption would mean rebuilding its core.
- **Own protocol over Noise or TLS.** Full control, and every security-relevant piece self-designed.

## Consequences

- The self-designed security surface is the invite, the relay rendezvous, and the approval flow. Changes there need threat-model review.
- The relay must stay payload-blind. Features that would need it to understand content (search, recording, filtering) are ruled out.
- Plain `ssh`/`scp` could later use a session through a `ProxyCommand`.
