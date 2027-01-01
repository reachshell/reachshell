<p align="center"><img src="assets/logo.svg" width="96" alt="reachshell logo"></p>

# reachshell

Remote support for AI coding agents.

TeamViewer and AnyDesk let one person help another at their computer. reachshell does the same for an AI agent: the person who needs help starts one program and hands over an invite, and the helper's agent (Claude Code, Codex or similar) can then run commands on that computer, read logs and fix things, while the person watches everything and can disconnect at any moment.

> **Status: early development. No release yet, and not safe to rely on.**
> The first two milestones are built: the host in a terminal, the relay, the helper's commands (among them files both ways with `push` and `pull`, `info`, `sessions` and the comparison of the two audit logs), and the tests for every security promise. The third is under way: the app, a window in which the host person gets help. reachshell has had no outside security review. Do not use this to give anyone access to a machine you care about.

## How it works

- The person receiving help (the *host*) starts the app, `reachshell-app`, a window in English or German, and passes on a single-use invite. The first time they paste a *setup text* from the helper, which names the relay to use. On a computer without a desktop, `reachshell host --no-gui` does the same in a terminal.
- The *helper* connects from their agent with `reachshell connect -` (the invite on standard input) and tells the host person a six-digit code; the host person types that code to approve.
- Both sides dial out to a *relay* that only copies encrypted bytes. Between them runs an end-to-end SSH connection with a hybrid post-quantum key exchange. The relay cannot read or alter anything.
- The host person sees every command and its output live, and ends the session with "Disconnect" or by closing the window. Both sides keep a tamper-evident audit log.
- No accounts. Anyone can run their own relay; in this milestone it listens in plain WebSocket and belongs behind a TLS terminator. For monitoring, `GET /health` answers `200` with `ok` while the relay is up; it needs no access token.

What the host person sees: the start, the approval with the helper's code, the live view of every command, and the end of the session.

<table>
  <tr>
    <td><img src="docs/images/start.png" alt="The start screen of the app, with the control to get help"></td>
    <td><img src="docs/images/approval.png" alt="The approval screen, with the helper's name and fingerprint and six boxes for the code"></td>
  </tr>
  <tr>
    <td><img src="docs/images/live-view.png" alt="The live view during a session, with one command, its output and the control to disconnect"></td>
    <td><img src="docs/images/ended.png" alt="The screen after the session has ended, with its duration, counts and the place of the log"></td>
  </tr>
</table>

The pictures are from a Windows test machine at the state of milestone 3.

## Try a pre-release build

There is no release yet, and until there is one that is signed (milestone 4) there is no public download. Every change to `main` is built for Windows (x64), Linux (x64) and macOS (Apple silicon and Intel), and the helper passes a build on to the person they help:

1. **Download it:** **Actions → [Pre-release, pushes to `main`](https://github.com/reachshell/reachshell/actions/workflows/prerelease.yml?query=branch%3Amain+event%3Apush) → latest successful run → Artifacts**. Take it from no other run: a pull request, also one from somebody's copy of this repository with a branch of the same name, can have a run there too. The page of the right one says "Triggered via push" and `main`, and its commit, which is also in the name of the download, is in the [history of `main`](https://github.com/reachshell/reachshell/commits/main). This needs a GitHub login, and a build is kept for 30 days. `reachshell-app-<commit>-<target>` has the app with the command-line program beside it; `reachshell-<commit>-<target>` has the command-line program alone. GitHub packs the app's archive into a `.zip` once more: what you pass on is the archive inside.
2. **Make a setup text** for your relay, here at a made-up address, with the command-line program from your copy of the archive, in a terminal in its folder:

   - Windows: `command-line\reachshell.exe setup-text --relay wss://relay.example`
   - macOS: `reachshell.app/Contents/MacOS/reachshell setup-text --relay wss://relay.example`
   - Linux: `./reachshell setup-text --relay wss://relay.example`

   Once your own app has a setup text, "Set up command line" in its settings puts `reachshell` where a terminal finds it. If the relay asks for an access token, put it into `REACHSHELL_RELAY_TOKEN` first; the setup text then has it in it, so only the person you help may get it.
3. **Send the archive and the setup text** to that person, in a way they know is you. Instead of the text you can put a file beside the app in your copy, made with `--output reachshell-setup.txt`; the `README.txt` in the archive says where.
4. **Connect** once they have sent you their invite: `reachshell connect -` in your agent's terminal reads it from standard input and prints the six-digit code that you tell them. Until the command line is set up, the longer name from step 2 stands in the place of `reachshell`. The relay has to be one that both computers reach; `reachshell relay --help` says how to run one.

These builds are **not signed**, so Windows and macOS warn about them; the `README.txt` in each download says what they say and how to start the program anyway. The status note above applies to them in full.

## Documents

- [Design for v1](docs/superpowers/specs/2026-12-26-reachshell-v1-design.md)
- [Architecture overview](docs/architecture/overview.md)
- [Threat model](docs/architecture/threat-model.md)
- [Decision records](docs/adr/)
- [Working agreement for contributors and agents](AGENTS.md)

## Security

This tool hands out remote command execution, so flaws matter. Please report vulnerabilities privately through GitHub's **Report a vulnerability** button on the repository's Security tab, not in public issues. See the [security policy](https://github.com/reachshell/.github/blob/main/SECURITY.md).

## Licence

Apache-2.0. See [LICENSE](LICENSE). A table in `reach-text` is derived from data of the Unicode Character Database, under the [Unicode licence](crates/reach-text/LICENSE-UNICODE). Each download has the licence texts that the packages built into its programs bring; of one that brings none it has the name and which licence it is under.
