# reachshell

Remote support for AI coding agents.

TeamViewer and AnyDesk let one person help another at their computer. reachshell does the same for an AI agent: the person who needs help starts one program and hands over an invite, and the helper's agent (Claude Code, Codex or similar) can then run commands on that computer, read logs and fix things, while the person watches everything and can disconnect at any moment.

> **Status: early development. Not usable yet, and not safe to rely on.**
> There is no release. The design is written down and the first milestone is being built. Do not use this to give anyone access to a machine you care about.

## How it is meant to work

- The person receiving help (the *host*) starts the program and passes on a single-use invite.
- The *helper* connects from their agent with `reachshell connect <invite>` and reads out a six-digit code; the host person picks that code to approve.
- Both sides dial out to a *relay* that only copies encrypted bytes. Between them runs an end-to-end SSH connection with a hybrid post-quantum key exchange. The relay cannot read or alter anything.
- The host sees every command and its output live. Both sides keep a tamper-evident audit log.
- No accounts. Anyone can run their own relay.

## Documents

- [Design for v1](docs/superpowers/specs/2026-12-26-reachshell-v1-design.md)
- [Architecture overview](docs/architecture/overview.md)
- [Threat model](docs/architecture/threat-model.md)
- [Decision records](docs/adr/)
- [Working agreement for contributors and agents](AGENTS.md)

## Security

This tool hands out remote command execution, so flaws matter. Until a security policy with a private contact is published here, please do not open public issues for vulnerabilities in anything beyond the design documents.

## Licence

Apache-2.0. See [LICENSE](LICENSE) once the first code lands on this branch.
