# reachshell

Remote support for AI agents: a person lets a helper's AI coding agent run commands on their computer, through a relay, with consent and full visibility. 

## Language

### People and machines

**Host**:
The computer that receives help, and the person sitting at it.
_Avoid_: target, client, remote, server, victim

**Helper**:
The person giving help, working through an AI agent on their own computer.
_Avoid_: operator, admin, supporter, controller

**Agent**:
The AI coding agent (Claude Code, Codex, or similar) that the helper directs and that issues the commands.
_Avoid_: bot, AI, assistant

**Relay**:
The publicly reachable server that passes encrypted bytes between host and helper and can read none of them.
_Avoid_: server, broker, backend, cloud

**App**:
The program with a window, which a person starts by double-click; `reachshell` is the command-line program.
_Avoid_: host app, GUI, client, desktop

### Connecting

**Invite**:
The single-use text code the host creates and hands to the helper; it carries everything the helper needs to reach and authenticate this one host.
_Avoid_: token, session code, ID, password, link

**Setup text**:
The text a helper makes, in the app or on the command line, and hands to a host person once, which tells the app which relay to use and carries the relay's access token; it gives nobody access to the host.
_Avoid_: configuration, key, token, activation code

**Device key**:
The long-lived key pair that identifies one helper installation.
_Avoid_: user key, account, identity

**Verification code**:
A six-digit number the helper's program draws at random for one connection, which the helper tells the host person over a channel they already trust and the host person enters to give approval.
_Avoid_: SAS, PIN, fingerprint, checksum

**Approval**:
The host person's explicit yes to one connection, given after comparing the verification code.
_Avoid_: consent, confirmation, accept

**Session**:
One authenticated connection between a helper and a host, from authentication until either side disconnects. It is *pending* until approval and *active* after; the agent may run commands only while it is active.
_Avoid_: connection, call, tunnel

**Paired device**:
A host that permanently trusts one device key and needs no approval per session. Not part of v1.
_Avoid_: unattended host, managed device, trusted device

**Note**:
What a session process leaves on the helper's computer when its session ends without a disconnect: which session, and why. The command-line program shows it once; the app shows it and leaves it.
_Avoid_: marker, tombstone, status file

### During a session

**Command**:
One piece of shell input the agent sends to the host, together with its output and exit code.
_Avoid_: request, job, task, call

**Kill group**:
The set of processes the commands of one session started, which ending the session terminates.
_Avoid_: process tree, sandbox

**Transfer**:
One file copied to or from the host, written whole or not at all.
_Avoid_: upload, download, copy

**Live view**:
What the host person sees during a session: every command, its output, and every transfer, as they happen.
_Avoid_: monitor, console, terminal

**Work view**:
What the helper sees in the app of a session: its state, and the commands and transfers in the helper's audit log, as far as the session process has named them. It is no evidence; the audit logs of both sides, compared, are.
_Avoid_: live view, monitor, history

**Frame watch**:
What ends a session in the app when its window should be drawing the live view and does not. A window that is minimised or covered owes nothing.
_Avoid_: watchdog, heartbeat, timeout

**Terminal mode**:
The way to be a host without the app: the command-line program shows the live view in the terminal it was started in.
_Avoid_: headless mode, console mode, CLI host

**Command file**:
The file on the host that holds the text of one command while it runs, and from which the shell reads it.
_Avoid_: temporary file, batch file

**Audit log**:
The tamper-evident record of one session that each side keeps locally.
_Avoid_: history, transcript, debug log

**Difference**:
A point where the two audit logs of one session contradict each other in a way two honest logs do not.
_Avoid_: mismatch, conflict, error

**Comparison note**:
Something the two audit logs of an honest session can leave open, such as the end of a command that was cut short. Not the note of an ended session.
_Avoid_: warning
