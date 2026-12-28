# Architecture overview

Living document. It describes the intended shape; update it in the same change that alters the shape. Vocabulary: [GLOSSARY.md](../../GLOSSARY.md). Reasons behind the shape: [docs/adr](../adr/).

## The three roles

One codebase, three roles, two executables: `reachshell` (command line: helper, relay, and the host's terminal mode) and the host app (the same host core with a window; milestone 3, not built yet).

```
   HELPER'S COMPUTER                 RELAY                    HOST'S COMPUTER
┌──────────────────────┐      ┌───────────────┐      ┌──────────────────────────┐
│ agent (Claude/Codex) │      │               │      │  GUI / terminal mode     │
│        │ shell tool  │      │  pairs two    │      │  invite · approval ·     │
│        ▼             │      │  connections  │      │  live view · disconnect  │
│ reachshell exec …    │      │  by session   │      │           ▲              │
│        │ local IPC   │      │  ID, copies   │      │           │ events       │
│        ▼             │ WSS  │  bytes        │ WSS  │           │              │
│ session process      ├─────►│               │◄─────┤  host core               │
│  SSH client          │      │  sees only    │      │   SSH server (no listen) │
│  audit log           │      │  ciphertext   │      │   command runner         │
└──────────────────────┘      └───────────────┘      │   audit log              │
                                                     └──────────────────────────┘
        ◄───────────────── SSH, end to end ─────────────────►
```

Both endpoints dial out to the relay over WebSocket on TLS (port 443); they refuse an unencrypted `ws://` address unless it is loopback. The relay itself listens in plain WebSocket, so in this milestone it has to sit behind a TLS terminator; TLS of its own comes in milestone 4. Nothing listens on the host. Inside the paired WebSocket streams runs one SSH connection whose endpoints are the session process and the host core.

## Connection sequence

1. **Host starts.** Takes the relay address from `--relay` or `REACHSHELL_RELAY`; there is no built-in default. Generates, in memory only: a one-time Ed25519 SSH host key, a random session ID, a random one-time secret. Builds the invite from relay address, optional relay access token, session ID, host-key fingerprint, one-time secret. Registers the session ID at the relay, and shows the invite only once that has worked: until then it says which relay it is connecting to, and why it cannot (see "Host core and front end").
2. **Invite travels** from host person to helper over a channel they already use (chat, mail).
3. **Helper connects.** `reachshell connect` starts the session process, which joins the session ID at the relay. The relay now copies bytes between the two.
4. **SSH handshake.** Key exchange is `mlkem768x25519-sha256` and nothing else; either side aborts on any other offer. The helper checks the host key against the fingerprint in the invite and aborts on mismatch.
5. **Authentication.** The helper proves possession of its device key (SSH public-key authentication) and then presents, as the SSH password `<secret in base64url>.<six digits>`, the one-time secret together with a random six-digit verification code it has just drawn for this connection ([ADR 0008](../adr/0008-random-verification-code.md)). The host compares the secret in constant time. The helper's label travels as the SSH user name; the host shows only its ASCII graphic characters and non-ASCII letters and numbers (without the blank Hangul fillers), with each run of whitespace as one space, at most 64 characters, and as `unknown` if none of this is left. A connection has 30 seconds to complete authentication. The session is now pending.
6. **Verification code.** The helper side prints the code it drew. The host side received it during authentication and, in terminal mode, shows neither it nor any candidate.
7. **Approval.** The helper tells the host person the code; the host person types it. The right six digits are the approval and make the session active. (The host core also hands the front end the code among two decoys, for the window of milestone 3, which is designed to show the three to pick from.) Until then the host opens no channel: one session-channel open is held unanswered, any further one is refused. When the session becomes active, the host first writes it to the audit log; if it cannot, the session ends and never becomes active. A wrong code, `deny`, or no answer within 5 minutes closes the connection and spends the invite.
8. **Session.** The helper opens one SSH channel per command, transfer or request for information, at most 8 at once; a further open is refused. The host answers all three; the helper core so far asks only for commands (milestone 2 adds the rest).
9. **End.** Either side disconnects, the transport drops, the front end stops taking events, the audit log cannot be written, the helper has had more than 64 commands refused, or it has taken nothing for 30 seconds. The host kills every process the session started, records the commands as finished, closes its audit log with the reason, and then announces the end and the spent invite, in this order and each exactly once.

### One command on the wire

1. The helper opens a session channel and sends `exec`. The payload is the command header, a JSON object of at most 1024 bytes with exactly the fields `seq`, `shell` (a name or `null`) and `timeout_secs`. `seq` is 1 or more and higher than every one before it in the session, those of transfers and requests for information included; `timeout_secs` is 1 to 86400.
2. The host answers success. It answers failure for a header it does not accept, then sends the reason as below.
3. The helper sends the command text as channel data, after the `exec` request (data ahead of it gets the command refused), at most 1 MiB of UTF-8, and ends it with end of file, within 30 seconds of the `exec` request. No end of file, no command: a channel closed before it runs nothing.
4. The host sends standard output as channel data and standard error as extended data of type 1, then `exit-status`, end of file and close. The exit status is the command's own, 124 after its timeout, and 125 if it was killed or was not run; the reason for not running it is a fixed English line on standard error that starts with `reachshell:`. After a timeout or a kill the helper may not receive the tail of the output, but it still gets the exit status; the audit log's digest covers what the host had taken from the process.

One channel carries one command: every further request on it fails. Closing the channel or sending any signal kills the command. A connection that closes before an exit status says nothing about how the command ended, and the helper counts it as 125. The helper has to take the output of all its channels as it arrives: output waiting on one can hold back the others, and a command keeps its place among the 8 until the connection has taken its end.

A missing exit status is never silent. The host gives a helper up only when its connection has taken nothing at all for 30 seconds while the host has something to send: no message accepted on any channel, no window adjustment that leaves some of the window open once what waited for it is sent (one that adds nothing to a used-up window is none), not even another 4 KiB on the stream. Any of these starts the 30 seconds again, so a slow link is not cut off. Then the session ends and the connection closes, which the helper counts as 125. The one limit left is the SSH window: with a whole window on its way, the next sign is the helper's adjustment. russh sends one once more than a sixteenth of the window has been read from a channel that is read, which the helper core does (16 KiB of its 256 KiB), and once less than half is left of a window nobody reads as a channel; a helper should advertise a window of which it can receive half well within 30 seconds (256 KiB is ample). A small window also matters on a slow link for the SSH connection itself: with a large one the host writes a long backlog in one go and may miss the helper's keepalive answers, or its own limit on a blocked write, and drop the connection. Those limits of the SSH connection (a blocked write of 90 seconds, unanswered keepalives) stay as they are, so that a dead connection is noticed quickly: a link too slow for them is dropped, which both sides see as a lost connection (the helper counts 125), never as a result. More than 64 refused commands end the session.

### One transfer on the wire

One file on a session channel of its own, which takes a place among the 8 and the next number like a command.

1. The helper sends `exec` with a JSON header of at most 32 KiB that has an `op`: `{op: "push", seq, path, size, force}` for a file to the host, `{op: "pull", seq, path}` for one from it. The path is 1 to 4096 bytes of UTF-8 without NUL; a relative one is under the directory commands start in, and nothing in it is expanded. The size is at most 512 MiB. A header that is not accepted, or data ahead of it, is answered as for a command: failure, a line that starts with `reachshell:`, exit status 125.
2. The sender sends the content and then the 32 bytes of its SHA-256. For a pull the host sends 8 bytes of size (big-endian) before that. For a push the size is in the header, and the helper ends the stream with end of file; without that nothing is committed.
3. The receiver sends one byte `0x06` for each block of 64 KiB of the content that it has written, and for a shorter last one. The sender has at most 16 blocks on the way that are not acknowledged. A push with more than that fails, so that the host never keeps more than 1 MiB of it, however SSH cuts the stream and whether or not the helper keeps to the rule. Anything but acknowledgements from the helper on a pull, or more of them than blocks were sent, fails it.
4. The host ends the channel with exit status 0, or with a fixed line on standard error that names one reason of a closed set (`reach_proto::transfer::Failure`) and exit status 1. A pull that fails before its start has that instead of the size; so does one of a file that says it is empty and is not, as those under `/proc` do. A transfer that is not begun because its start cannot be recorded or shown ends like such a command: a line that starts with `reachshell:` and exit status 125. No path and no text of the operating system is sent back.

In the host the SSH handler only leaves bytes in a bounded store or counts acknowledgements, and never waits. A task per transfer does the rest, in the order of a command: record of the start, event of the start (which has to be taken), the work, record of the end, event of the end, result. A transfer that can be refused at once (something is at the target, nothing at the source) has all of them too. Disk work runs off the async threads.

A transfer in which nothing moves for 60 seconds fails: the helper gives no whole block, no acknowledgement or no end, or the disk does not finish a step. The limit counts for each step, not for the whole. One step has none: the commit, the last step of a push (content and rights to the disk once more, a look at the target, the rename), since a file that took its name must not be reported as failed; writing the content out to the disk is done before it, under the limit. A closed channel, a signal and the end of the session cut a transfer short, up to the moment before the commit: only a commit that has begun can still give the file its name. What a push has written beside its target is then removed before the end is recorded. The rule that ends the session when the connection takes nothing for 30 seconds holds for transfers too.

A transfer that fails is shown and logged and does not count as refused; a header that is not accepted does.

**A request for information** (`{op: "info", seq}`, at most 1024 bytes) is recorded and shown, and then answered with one line of JSON on standard output (`reach_proto::transfer::HostInfo`): version, operating system, architecture, release (Unix), user name, whether the host is elevated, the default shell and the shells it finds. The exit status is 0.

Nothing that protects the host person waits for the helper: ending the session, killing, the audit records and the events come first, and what is still meant for the helper is sent afterwards, within a time limit.

### Host core and front end

The host core knows no UI. `Host::start` creates the invite, which it holds back until the host has its place at the relay, and returns a handle, which decides and disconnects, and the events. A task behind them takes one byte stream after the other from the connector (the relay connector registers as host again after each) and runs one SSH connection on it until one has authenticated. A connection that drops before that leaves the invite usable. With the relay, a second helper is refused by the relay itself: it holds the session's pair, and the host's further registration fails with a conflict and is retried. For other connectors the host refuses too, as defence in depth: a further stream is served only so that its sign-in is refused, at most 4 at once, and one beyond that is dropped. The connector works in two steps, which the core calls in turn: *register* takes the host's place and *next* waits for a helper there. For the relay, register is the WebSocket handshake followed by a ping, all within `CONNECT_TIMEOUT` (10 seconds): the relay says nothing when it takes a place and refuses only after the handshake, and it answers a ping only while it holds the connection. The core sends `RelayConnecting` (the relay's host and port, nothing else of the address) at once, `InviteReady` after the first registration, and `RelayUnreachable` when registering fails for a reason it has not just said: a line for each change, not for each retry. A place that was lost and is had again at once (the relay's limit on waiting, a dropped connection) is nothing to say; after `RelayUnreachable` with the invite out, `RelayRestored` says that it is back. Relay failures are retried with a pause that doubles from 0.5 to 30 seconds. During a session nothing the relay says ends the host. Once the invite is spent the connector is dropped. A refused access token ends the host. So does a conflict (another host holds the session ID) as the very first answer. After a failed attempt and before any place, the conflict may be that attempt's own connection, which the relay has not yet seen close: it is tried again up to 6 times (`MAX_CONFLICTS_BEFORE_PLACE`), and then ends the host; the pauses go on growing from where the earlier failures left them, so that takes one to three minutes, and what the answers take (at most 10 seconds each). Once the host has had a place, a conflict is as a rule its own old one, and is retried.

The task ends when the invite is spent, and early when every handle or the event receiver is dropped; then everything is killed. The library handles no signals: the program that embeds it calls `disconnect` on them.

For each connection the host core sends events (approval request, session active, command started, output, command finished, transfer started, transfer finished, information sent, session ended, and so on) on a bounded channel and takes decisions on another. The front end answers an approval request with exactly one decision; a decision sent at any other time is ignored. Dropping the decision sender disconnects: while pending it is a denial. If the front end closes the event channel, or does not take within 5 seconds an event that says what happens (session active, a command or transfer started or finished, information sent), the connection is closed: without a live view there is no session. Every connection that reached pending ends with exactly one session-ended event.

Command output is the exception: it never waits for the front end. What waits for the front end is bounded in number and, for command texts, output and the paths of transfers together, at 16 MiB. A command or transfer whose start finds no room within the 5 seconds is not run. A piece of output that finds the channel full, only the 32 places that are kept for the other events, or no room in bytes, is left out of the live view and counted; the command-finished event says how many bytes were skipped. The helper and the audit log have them.

Closing is bounded: a peer or relay that does not take the goodbye within 5 seconds loses the stream. A dead peer is detected by the SSH keepalives within about 60 seconds, or within 90 seconds when a write to it is blocked.

### Terminal front end

`reach-term` is terminal mode: `run` takes a host's handle and events, the person's input, the output and a future that resolves on Ctrl-C or a signal. The executable first calls `check_terminal`, which refuses unless standard input and output are a terminal, and `require_width`, which refuses a terminal under 80 columns (a narrower one would wrap the live view's lines, and the rest would start without its marker).

It shows, as plain lines and without any escape sequence: that it is connecting to the relay, and whether it cannot and why, in fixed words that tell a name that cannot be found (which is also what an offline computer gets, and the words say both), a certificate that is not trusted and a server that is not a relay from a connection that does not come about (all of which are tried again, since the network may come up; the access token is never part of them); the warning and then the invite; for an approval request the helper's label (quoted, bidi-isolated, marked "(not verified)"; all its digits replaced if it has more than three, so that it cannot put a verification code on the screen), the note that output goes to an AI service, the administrator-rights note, the device fingerprint and the prompt, never the candidates; each command as `> text`, its output indented, standard error marked `!`; how it ended; each transfer with its direction, the stated size, its path as `> path` under the rules of a command's text, and its result with the SHA-256; that the helper asked what this computer is; and a sentence for the end of the session and the spent invite.

**A command's text is always shown whole**, never capped or shortened: it is what runs. A text longer than 4 KiB is announced before and after with its size in bytes and lines. **Output** has its own budget of 64 KiB per command, both streams together. Whatever output is left out, over the budget, by the host's backlog or because the screen is behind, is announced with the command's number and the number of bytes.

Everything a helper or a command wrote passes one sanitiser: what is not printable (controls including ESC and C1, bidi controls, invisible characters, bytes that are not UTF-8) becomes U+FFFD, as do combining marks beyond two on a character; a tab becomes four spaces. Every line of such text starts with a marker of its block and keeps the text behind it in bidi isolates. The program breaks long lines itself at 78 columns, and the marker tells a line of the text (`> `) from the rest of a long one (`>+`) and from what follows a lone carriage return (`>^`); output has the same three forms. In a command's text, which is what the shell gets, every carriage return is also shown as U+FFFD, the one before a newline and the one at the end included, and so is every space other than U+0020 (the other space separators and the blank braille pattern), which a shell takes as part of a word. Output shows both as before.

While a request is open, a six-digit code picks, `deny` refuses, and any other line asks again without deciding. Other input is ignored. The end of the input disconnects, like the interrupt.

**The view is timely.** Events are taken from the host at once, whatever the terminal does, and wait in the front end; text is made only when it is about to be written. Output that has waited 5 seconds, or does not fit in 128 KiB, is left out, oldest first. Everything else is never left out and has to be on the screen within 10 seconds of being taken (`VIEW_DEADLINE`). If it is not, or more than 12 MiB of it waits (the longest command text on each of the 8 places, and half as much again; below the 16 MiB the host core lets wait), or the terminal fails or does not take a piece of at most 4 KiB within 10 seconds, there is no live view: nothing further is written, the host is disconnected, a last line says why once the host is closed (a screen too slow, or more arriving than is kept), and `run` returns an error. A command text of up to 1 MiB is one such event, so a terminal too slow for it ends the session. Once closing, `run` returns within 30 seconds.

### Helper core

`reach-client` is the other end of the SSH connection. It takes a byte stream that is already paired and knows nothing about how to get one. `open` runs key exchange, public key and password without a pause, bounded by the 30 seconds the host allows, and yields a *pending session* with the verification code it drew. `approved` opens one session channel, which the host answers only once it has decided, closes it again and yields the *active session*; only that type can run commands. The host ending the connection instead reads as refused, a connection that just drops as lost.

A command is numbered and written to the helper's audit log before its `exec` request leaves, both under one lock, so that the numbers reach the host rising. If it cannot be recorded it is not sent.

**What the helper treats as a complete result:** an exit status followed by end of file or close on the channel, with all of the output handed to the caller. 124 then reads as timed out, 125 as killed or not run. Everything else is *lost*: a channel or connection that ends without both, a host that falls silent (below), and a connection that ends while the caller has no room for the rest of the output. A command with an unknown outcome is recorded in the helper's log as `killed`; the log has no outcome of its own for it.

The channel open and the `exec` request have 10 seconds. A channel that is not opened in time means the command was not sent and reads as refused. The open is still waited for, in a task that lives at most as long as the connection, and a channel that arrives after its caller gave up or went away is closed at once, so that the host gets its place among the 8 back. The result has no fixed deadline, because a slow link may need long: the helper does not give up before the command's own timeout and a grace of 30 seconds have passed, and then only after 60 seconds of silence on that channel, counted from its last message or from the end of the grace, whichever is later. It then closes the channel.

Output goes to the caller over a bounded channel, so a caller that stops taking it holds the host back (which gives a helper up after 30 seconds); when the connection ends, the command ends without waiting for the caller. One case keeps the end from being noticed: a host that sends a command more separate messages than the helper queues (an honest one does not) while its caller takes nothing; it lasts until the caller takes output, drops the command or disconnects. If the caller drops the receiver the output is discarded and the command runs on. Abandoning the call closes the channel, which kills the command. The channel window is 256 KiB, so that a slow link shows progress within those 30 seconds.

`disconnect` can be called while commands run: it says goodbye, cuts the connection off if the host does not take that, lets the running commands end as lost and write their records, and then closes the log. This does not depend on the connection noticing that it was cut off.

The device key is an unencrypted Ed25519 key in OpenSSH format, created on first use, readable by its owner only, never replaced. On Unix a key file with any access for group or others is refused; on Windows nothing is checked, and the access list the file inherits from the user's profile is what protects it. The label defaults to `<user>@<machine>`.

### Session process and local IPC

`reachshell connect` starts a session process that holds the one session; `wait`, `exec` and `disconnect` are clients of it on a local socket (`reach-client`, module `ipc`). It first writes to a new file in the folder of its audit log, and removes it, and fails naming that folder if not, before anything is claimed or dialled: a session that could not be recorded would otherwise end at its approval, with nobody told why. It then claims the session name, dials the relay and signs in, so that a name in use costs no invite. Once signed in it drops the invite and the device key. It reports the verification code, or why there is none, and from then on serves the socket until the host ends the session, the approval fails, or a client asks to disconnect. Then it closes the helper's log, gives up the name, answers who still waits and exits.

A session name is 1 to 32 characters of `a-z`, `0-9` and `-`, checked wherever a name is taken.

- **Unix:** the socket `<dir>/<name>`, `<dir>` being `$XDG_RUNTIME_DIR/reachshell`, or `~/.local/state/reachshell` without that. The directory is created with mode 0700 and, before every use, refused unless it is a directory (not a link) of this user that group and others have no access to; the socket is 0600. Both ends check that the other runs as the same user. A session process holds an exclusive lock on `<name>.lock` for as long as it listens, and only the holder removes or creates the socket, so a running one cannot lose its socket to another. With the lock, a socket that nothing listens on is left over and removed; one that accepts a connection is left alone. The lock files stay.
- **Windows:** the named pipe `reachshell-<user SID>-<name>`, with a protected access list whose one entry is that user, closed to remote clients, and created as the first instance, which fails if the name exists. The client opens it so that the server can identify but not impersonate it, and sends nothing unless the owner of the pipe object is its own user, or, for an elevated client, the Administrators group. A session process closes a client's end without keeping the handle for unread data and disconnects the pipe, which also cancels a write under way.

One connection carries one request and its replies, each a four-byte big-endian length and that much JSON, at most 8 MiB. Requests are `status`, `wait`, `exec` (shell, text, timeout) and `disconnect`; replies are `status`, `approved`, `out` (base64), `exit`, `error` (`not_active`, `refused`, `lost`, `bad_request`) and `done`. Unknown fields in a request are refused. A command text of up to 1 MiB, the limit of the protocol, fits a request frame even if every byte has to be escaped; a longer one is refused with that limit named.

A local client never holds up the connection to the host. It has 10 seconds to send its request, at most 32 connections are served at once, and one that takes no message for 30 seconds is dropped. After its last reply a client has 30 seconds to close the connection; the session process closes it only then, or when it gives the client up, so that the connections which exist are never more than the limit. A command's output is taken as fast as it comes and kept for the client up to 128 messages of at most 32 KiB; with that full, the client may hold the command back for 10 seconds of waiting in which it takes less than 256 KiB, and is then dropped. **A command outlives its client:** when the client leaves or is given up, the command runs on to its end (bounded by its timeout), its output is discarded and the log records its result. It keeps one of the host's 8 places meanwhile; `disconnect` ends it.

### The executable

`reachshell` is argument parsing and wiring (`crates/reachshell`, one file per subcommand). Nothing of the libraries' behaviour is repeated in it.

**Exit codes of `exec`** are a contract for agents: the command's own status (0 to 255); 124 after its timeout; 125 for every failure on this side, with one line on standard error, including a wrong command line (of any subcommand) and a command that was killed or not run. 0 means the host delivered status 0 and all output was written. A status outside 0 to 255 is passed on as 255, never cut to its low byte. A command that itself exits with 124 or 125 cannot be told apart. If the reader of the output goes away (`exec ... | head`), `exec` ends with 125 and says nothing; the command runs on. `--stdin` sends the text byte for byte (at most 1 MiB, UTF-8); the words after `--` are joined with single spaces. `wait` exits 0 (approved), 1 (refused) or 125; a `wait` that starts after a refusal finds no session and exits 125. `host` exits 2 if it will not start, or never got going: no invite was shown because the relay was not reached (also when the person gave up with Ctrl-C) or the relay refused the host, at the start or later; 0 once it has closed in order after that; 1 if it failed. `audit verify` exits 0 for a chain that holds, with a warning if the log is not closed, else 1. A wrong command line is 125 before `host` looks at anything, so it takes precedence over `host`'s 2. `exec` refuses an empty command. A command the host refuses shows the host's reason and then the line of `exec`: two lines. A Windows console takes only UTF-8, so `exec` ends with 125 on other output unless it is redirected.

**`connect` and the session process.** `connect` checks the invite and starts `reachshell session-daemon` detached (its own process group; on Windows without a console and outside the job of the caller, `CREATE_BREAKAWAY_FROM_JOB`, so that it does not end with the login that ran `connect`; a job that forbids that makes process creation fail with access denied, and it is then started inside the job, which ends it with the job), writes the invite to its standard input and reads one line from its standard output: the code or the reason there is none. The session process is not tied to the terminal: it ignores `SIGHUP` and ends on `disconnect`, at the end of the session, on `SIGTERM` or `SIGINT`, or when its local socket is gone. A signal goes straight into the session process's own stop path, not through the socket: the host is told and the log closed, within 30 seconds (`SESSION_STOP_LIMIT`), after which the process exits anyway; a second signal ends it at once. On Unix it looks every 5 seconds (`SESSION_SOCKET_CHECK_INTERVAL`) whether the socket file is still the one it bound, in a directory private to this user, and ends the session if not (`$XDG_RUNTIME_DIR` is removed at the last logout): nobody could reach or end it locally any more. A file that is gone or another counts at once; a look that fails for any other reason counts only if the next one fails too. **It inherits nothing but what it is given:** a pipe for the invite, a pipe for the answer and no standard error. Anything else of the caller's that it held open, such as a second copy of the pipe on which a harness or a login reads the output of `connect`, would keep that reader waiting for as long as the session lives. On Unix `connect` first marks every descriptor above 2 close-on-exec, as the system lists them (Linux: `/proc/self/fd`, else `/dev/fd`; elsewhere `/dev/fd`) (a listing counts only if it names the descriptor it is read through), and starts nothing without such a listing: trying numbers would miss a descriptor above a limit lowered after it was opened; on Windows it creates the process itself with the list of exactly these handles (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`, which the standard library cannot yet pass on), and with the caller's environment less `REACHSHELL_RELAY_TOKEN`. It keeps the caller's working directory.

**The relay token** can be given to `host` as `REACHSHELL_RELAY_TOKEN`. The command runner removes that variable from the environment of every command. The host program keeps it in its own environment (removing it needs `unsafe` in Rust 2024).

**Signals of `host`.** `SIGINT`, `SIGTERM`, `SIGHUP`, `SIGQUIT` and `SIGTSTP` (Ctrl-Z: a suspended host would show nothing while its commands run on) on Unix, and Ctrl-C, Ctrl-Break, console close, log-off and shut-down on Windows, disconnect: every command is killed and the program exits only once the host core is closed, or after 30 seconds. They are registered before the invite exists. `SIGKILL` and a crash cannot be handled (threat 12).

**Logging.** `host`, the session process and the client commands install no subscriber and no logger, so nothing the libraries log is written anywhere. Only `relay` logs: its own events of level info and above, to standard error.

**Files.** Device key: `reachshell/device_key` in the per-user configuration directory (`$XDG_CONFIG_HOME` or `~/.config`; macOS `~/Library/Application Support`; Windows `%LOCALAPPDATA%`). Audit logs: `reachshell/audit` in the per-user state directory (`$XDG_STATE_HOME` or `~/.local/state`; Windows `%LOCALAPPDATA%`). The environment variables `REACHSHELL_DEVICE_KEY`, `REACHSHELL_AUDIT_DIR` and `REACHSHELL_RUNTIME_DIR` (the local sockets) replace them, except for root on Unix (below); `host` also takes `--audit-dir`.

**Files of root (Unix).** A host or a helper whose effective user is root takes no place from `HOME`, from an `XDG_` variable or from a `REACHSHELL_` variable that names a place (it says in one line when such a one is set): under `sudo` those may be the caller's, in which root would leave directories that shut that person out of their own, and in which that person could move or read along what root writes. `REACHSHELL_RELAY` and `REACHSHELL_RELAY_TOKEN` name no place and are read. It keeps audit logs in `/var/lib/reachshell/audit` and the helper's device key in `/var/lib/reachshell/keys` (macOS `/private/var/db/reachshell/...`), and the local sockets in `/run/reachshell/sessions` (macOS `/private/var/db/reachshell/sessions`). Each is created 0700 and refused, naming the offending component and the reason, unless it and the `reachshell` directory above it are root's and closed to others and every component above those, from `/` down, is a directory of root's, no link, that nobody else can write in. A missing `/var/lib` or `/run` is not created. The one place root can be told is the host's `--audit-dir`, and the whole of it counts: every component from `/` down has to be a directory of root's, not writable by group or others and no link (none is followed, so on macOS `/tmp/...`, `/var/...` and `/etc/...` are refused: name `/private/...`), and a `..` is refused. What is missing is created only below components that passed. A host run by root says in one line where its log is. So a helper run by root has a device key and sessions of its own.

### When an invite is spent

An invite is spent by the first of: the end of its session; Deny, a wrong code pick or no decision in time; five failed authentications; expiry (15 minutes unused, counted from when the invite is shown; this is the constant `INVITE_TTL`, and there is no setting for it. A host that has not reached its relay has shown no invite and goes on trying until it is told to stop); the host program closing or its front end no longer taking events. A failed authentication is a wrong or malformed password, the correct password under another user name than the public-key step used, or a refusal by the admission policy, on a connection that has proven a device key; a password offered without one is refused and not counted. While a session is pending or active, attempts on other connections are refused and not counted. A connection that drops *before* authentication completes does not spend the invite or count as a failure, so a network blip costs nothing. A stranger who knows the session ID can use up the five attempts. A drop after authentication ends the session and spends the invite; while pending, it also withdraws the approval request.

## Commands

A command is executed by the command runner of the host core: it writes the command text to a new file in a directory that other users have no access to (see below), and starts the chosen shell on that file, so the text is never part of a command line. The shell's standard input is closed, it starts in the host user's home directory, and it inherits the host program's environment unchanged. The file is removed when the command ends. Without a named shell the host uses `sh`, or on Windows `pwsh` if it is on the `PATH` and `powershell` otherwise; `cmd` and `powershell` are taken from the system directory only. Output is streamed back as SSH channel data (stdout) and extended data (stderr), in chunks of at most 32 KiB over a bounded channel, so a slow helper holds the command back; the exit code is the SSH exit status.

- **Where the command files are.** Each command runner has a run directory `run-<16 random letters and digits>` in one parent: on Unix `reachshell/command_files` under `$XDG_RUNTIME_DIR`, or under `~/.local/state` without it (as the local sockets of the helper are), created with mode 0700 and refused unless it and `reachshell` are directories of this user without access for others. **A host that runs as root** keeps them in `/run/reachshell/command_files` on Linux (in memory, so that no command text outlasts a restart) and `/private/var/db/reachshell/command_files` elsewhere, whatever the environment says: `sudo` may keep `HOME` and `XDG_RUNTIME_DIR`, which belong to the person who called it. The directory above has to be root's and writable by nobody else. A refusal names the directory and the reason. On Windows `%LOCALAPPDATA%\reachshell\run`, inside the user's profile. Beside it is `<its name>.lock`, a file the runner keeps locked while it lives; the lock is taken before the directory is made and removed after it is gone, so that hosts starting together do not take each other's for left behind. Both go with the runner. What a hard stop left is removed when the next runner starts, before it can run anything: every run directory in the parent whose lock it can take or that has none, whatever its age, and every lock file without a directory that nobody holds; a directory whose lock another host holds stays. A run directory holds flat files only: no directory inside one is walked into, at most 64 files are removed from one and the clean-up as a whole ends after 2 seconds, also when a runner ends; a host ends on a signal while it is still starting. What stays is told to the front end once (`LeftoversRemain`) and never stops the start. Locks are taken without waiting (a few tries over a tenth of a second), and a failed start leaves no file behind. On a file system that cannot lock files the host starts all the same: its run directory is named `unlocked-…`, nothing is cleared away, by it or by any other host, and the front end is told so (`CleanUpUnavailable`). Only an answer that says so counts (unsupported); any other failure to take the lock fails the start and is named. Directories of earlier versions (`reachshell-…`, on Unix directly in the temporary directory, without a lock) are not touched.
- Every command starts in a group of its own, a Job Object on Windows and a new session on Unix, and is a member before it executes anything. The runner holds the groups of all running commands; together they are its part of the kill group.
- Commands have no controlling terminal (Unix) and no console of the host program (Windows): a program that wants to ask for something there, such as `sudo` asking for a password, fails instead of prompting the host person.
- A group is killed when its shell exits, so nothing a command left in the background outlives it; when the timeout passes; when the consumer of the output goes away; and when the runner is told to kill everything or is dropped. What a group cannot hold is in the [threat model](threat-model.md), threat 12.
- A command text with a NUL byte or longer than the limit is refused.
- Commands may run concurrently, each on its own channel, at most 8.
- A command is written to the audit log before it is started. If that fails it is not started, and the session ends.
- There is no pseudo-terminal. Programs that insist on one will fail; that is accepted in v1.
- Every command has a timeout. The default is finite.
- The live view and the audit log receive the same output the helper receives, from the same place in the code, so they cannot diverge. They differ only where output could not be delivered: the live view skips what it has no room for, and of a command that is killed or whose helper has left, the log may have more than the helper got.

## Audit log

One file per session on each side, JSON Lines. The host's is `<audit dir>/<UTC time>-<first 8 characters of the session ID>-host.jsonl`, created when the session becomes active, never over an existing file, readable by its owner only. The helper's is `<audit dir>/<UTC time>-<first 8 characters of the session ID>-helper.jsonl`, created once the session is approved, and closed by `disconnect`. The helper cannot know whether the host runs elevated and records `null`, unknown; the host's log has `true` or `false`. A log written before `null` existed, with `false` on the helper's side, still verifies. A command that itself exits with 124 or 125 is, on the helper's side, recorded as timed out or killed. Every record contains the SHA-256 of the previous record's bytes. Records: session opened (fingerprints, verification code, helper label, relay, privilege level, versions), command started, command finished (exit code, output, output hash), transfer started (number, direction, path, whether it may replace a file), transfer finished (number; done, replaced, or failed with the reason; size and hash of the content, of a failed one those of what had arrived or been sent), information sent (number), session closed (reason). The host writes the three records of transfers and of requests for information; the helper's log gets them when the helper core learns these operations.

The two logs are independent and not byte-identical: clocks, local paths, arrival order of concurrent commands, and the amount of output received before a drop all differ. They are matched by content. The helper numbers each command and transfer; both sides record that number with the hash of the command text and of the output, so the two files can be lined up record by record. A command that does that, `reachshell audit compare`, comes in milestone 2 (as do transfers themselves); until then comparing is by hand. `reachshell audit verify` checks one file's chain.

Before each record the writer makes sure that the log is still where it was created: on Unix that the path names the open file (same device and inode), and if not, the append fails; on Windows the file is opened shared for reading only, so that nobody can remove, rename or write it meanwhile. On every system it also makes sure that the file is as long as what it has written itself: a log emptied, cut or added to in place takes no further record. A host that cannot append ends the session (also when this shows only at its last record), and a helper's `exec` reports the failure.

The chain detects an edit in the middle of a log that leaves the later lines as they were. It does not cover the last record, which no later record hashes. It is unkeyed: anyone who can write the file can rewrite it from any line onward, or cut lines off the end (which then shows as a log that is not closed, that is, does not end with session closed); the other side's copy is the cross-check.

Diagnostic logging (`tracing`) is separate and never contains secrets, command text, or command output.

## Relay

Stateless beyond an in-memory table of waiting and active sessions. It authenticates nobody; knowledge of a session ID lets a connection join, and SSH authentication at the host decides the rest. It enforces resource limits and, if configured, an access token. It logs connection metadata only.

The request is `GET /v1/session/<session ID>?role=host|helper`, with the access token as `Authorization: Bearer`. The relay sends one text message, `paired`, when both sides are there; everything after it is copied. It says why it ends a connection by the WebSocket close code: 4401 not admitted (access token), 4404 no host under this session ID, 4408 no helper came in time, 4409 a host is already registered, 4410 the session reached its duration or byte limit, 4429 too many connections.

It bounds how long a side waits, how long a session lasts and how many bytes it carries, and it ends a pair when one peer does not accept a message within 30 seconds. Connections are limited in three ways:

- **In total**, 4096 by default, counting those in the handshake, waiting and paired. Beyond that, new connections are dropped unanswered.
- **Per client**, 20 by default. An IPv4 address is one client, and so is an IPv6 /64; an IPv4-mapped IPv6 address counts as its IPv4 address.
- **Where the client address comes from** is configured. By default it is the TCP peer, and `X-Forwarded-For` is ignored. Behind a TLS terminator that would count every user as the terminator, so the relay can instead take the right-most `X-Forwarded-For` entry, falling back to the TCP peer if it is absent or not an address. This is only safe when the relay is reachable exclusively through a proxy that sets the header. In this mode the per-client limit applies once the request headers are in; before that only the total and the handshake timeout apply.

## Crates

```
crates/
  reach-proto     invite codec, relay frame format, verification code,
               channel headers, shared types and limits. Pure: no I/O, no
               async, no clock.
  reach-audit     audit-log writer and verifier.
  reach-transfer  the files of a transfer: writes one beside its target and renames
               it when it is whole, reads one to send, counts what may be on
               the way. Blocking, no network. Used by the host core; not by the
               helper core yet.
  reach-tunnel    relay client: turns a relay WebSocket into an async byte stream.
  reach-relay     the relay, as a library.
  reach-host      host core: SSH server role, authentication, approval state machine,
               command runner, transfers. Emits events; knows no UI.
  reach-client    helper core: SSH client role, session process, local IPC.
  reach-term      terminal front end over reach-host events (`host --no-gui`).
  reach-gui       egui front end over reach-host events; builds the host app
               (milestone 3; does not exist yet).
  reachshell   the command-line executable: argument parsing and wiring only.
  reach-e2e       test-only package: end-to-end, invariant and adversarial tests
               that need all three roles.
```

Dependency direction, top to bottom:

- `reachshell` → `reach-term`, `reach-host`, `reach-client`, `reach-relay`, and `reach-proto` and `reach-audit` for their types (its tests also dial the relay with `reach-tunnel`)
- `reach-gui` → `reach-host`
- `reach-term` → `reach-host`, and `reach-proto` and `reach-audit` for the types its events carry (its tests also drive it with `reach-client`)
- `reach-host`, `reach-client` → `reach-tunnel`, `reach-transfer`, `reach-audit`, `reach-proto`
- `reach-relay` → `reach-proto` only
- `reach-tunnel`, `reach-audit`, `reach-transfer` → `reach-proto`

Nothing depends on `reachshell`, `reach-gui` or `reach-term`. `reach-host` and `reach-client` do not depend on each other; they meet only in `reach-e2e`.

Platform-specific code sits in a `platform` module inside the crate that needs it, behind a trait with one implementation per OS.

## Repository layout

```
AGENTS.md                 working agreement for agents and contributors
GLOSSARY.md               the project's vocabulary
Cargo.toml                workspace, shared lints, shared dependency versions
rust-toolchain.toml       pinned toolchain
deny.toml                 cargo-deny policy
crates/                   see above
fuzz/                     cargo-fuzz targets (a workspace of its own)
docs/
  architecture/           overview.md (this file), threat-model.md
  adr/                    decision records
  engineering/            rust-guidelines.md, testing.md
  superpowers/specs/      dated design documents
  superpowers/plans/      dated implementation plans
```

## Seams for later

- **Paired devices:** authentication in `reach-host` asks one policy object "is this device key allowed, and is approval required?". v1 has a single policy (any key with the right one-time secret; approval required).
- **MCP:** a second front end in `reachshell` over `reach-client`, beside the CLI.
- **Verified names:** attestations attached to a device key, shown in the approval dialog and written to the audit log.
- **Managed server:** accounts, single sign-on, administration UI and installer arrive later as a control plane in its own crates. `reach-relay` stays the data plane and gains no knowledge of users; it consults one admission-policy trait (v1: optional access token) that the control plane will implement.
