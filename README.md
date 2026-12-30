<p align="center"><img src="assets/logo.svg" width="96" alt="reachshell logo"></p>

# reachshell

Remote support for AI coding agents.

TeamViewer and AnyDesk let one person help another at their computer. reachshell does the same for an AI agent: the person who needs help starts one program and hands over an invite, and the helper's agent (Claude Code, Codex or similar) can then run commands on that computer, read logs and fix things, while the person watches everything and can disconnect at any moment.

> **Status: early development. No release yet, and not safe to rely on.**
> The first two milestones are built: the host in a terminal, the relay, the helper's commands (among them files both ways with `push` and `pull`, `info`, `sessions` and the comparison of the two audit logs), and the tests for every security promise. It has had no outside security review. Do not use this to give anyone access to a machine you care about.

## How it works

- The person receiving help (the *host*) starts the program and passes on a single-use invite.
- The *helper* connects from their agent with `reachshell connect -` (the invite on standard input) and tells the host person a six-digit code; the host person types that code to approve.
- Both sides dial out to a *relay* that only copies encrypted bytes. Between them runs an end-to-end SSH connection with a hybrid post-quantum key exchange. The relay cannot read or alter anything.
- The host sees every command and its output live. Both sides keep a tamper-evident audit log.
- No accounts. Anyone can run their own relay; in this milestone it listens in plain WebSocket and belongs behind a TLS terminator. For monitoring, `GET /health` answers `200` with `ok` while the relay is up; it needs no access token.

## Try a pre-release build

There is no release yet, but every change to `main` is built for Windows (x64), Linux (x64) and macOS (Apple silicon and Intel). To get a build: **Actions → [Pre-release](https://github.com/reachshell/reachshell/actions/workflows/prerelease.yml?query=branch%3Amain) → latest run on `main` → Artifacts**. Downloading needs a GitHub login, and a build is kept for 30 days.

These builds are **not signed**, so Windows and macOS warn about them; the `README.txt` in each download says how to start the program anyway. The status note above applies to them in full.

## Documents

- [Design for v1](docs/superpowers/specs/2026-12-26-reachshell-v1-design.md)
- [Architecture overview](docs/architecture/overview.md)
- [Threat model](docs/architecture/threat-model.md)
- [Decision records](docs/adr/)
- [Working agreement for contributors and agents](AGENTS.md)

## Security

This tool hands out remote command execution, so flaws matter. Please report vulnerabilities privately through GitHub's **Report a vulnerability** button on the repository's Security tab, not in public issues. See the [security policy](https://github.com/reachshell/.github/blob/main/SECURITY.md).

## Licence

Apache-2.0. See [LICENSE](LICENSE). A table in `reach-text` is derived from data of the Unicode Character Database, under the [Unicode licence](crates/reach-text/LICENSE-UNICODE).
