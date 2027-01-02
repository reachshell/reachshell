---
status: accepted
---
# A helper's session outlives the window

The app contains the whole helper core (`reach-client`), since it checks a relay, reads notes and asks session processes, and its own tests open sessions with it. It holds none all the same. "Connect" starts the command-line program that came with the app as a session process, the same that `reachshell connect` starts, and from then on the app is one more local client of it: it asks how the session is, shows its log and can end it. So a session goes on when the person leaves its screen, when the window is closed after the question that names it, and when the app crashes. That looks odd beside the host's side, where a session ends with its window (invariant 5, [ADR 0015](0015-live-view-in-a-window.md)). The two differ in whom the window is for: the live view protects the host person, whose computer it is, while the helper's window protects nobody, and their agent works for hours through `reachshell exec`, which needs the session and not the window.

## Considered options

- **The app holds the session itself.** One process less, no number and no starting of a program. Rejected: closing or restarting the window would end the agent's work in the middle of a command, a crash of the graphics driver too; and the agent's commands would need a second server of the local channel, in a program with a window, beside that of the session process.
- **The app holds it and hands it on when it closes.** Rejected: an SSH connection with its keys and counters cannot be moved to another process.
- **The app ends its sessions when it closes, always.** Possible with this design, and offered: "End and close". Rejected as the only way, for the reason above.

## Consequences

- A session can be up with no window that shows it. The app finds those that run at its next start and lists them, and `reachshell sessions` does; "Disconnect" and `reachshell disconnect` end them (threat 26).
- What the app says of a session is what the session process says, and the work view is that process's log ([ADR 0020](0020-the-session-process-names-its-own-log.md)).
- The app needs the command-line program of its own build to give help. Without it "Give help" says so.
- Whether the process outlives the app on every system is a thing to be tried there: on Windows a job that the app runs in and that permits no leaving ends both.
