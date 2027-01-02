---
status: accepted
---
# One app for both sides, beside the command-line program

The first design had a window on the host side only. There is now one app for both sides, `reachshell-app`, beside the command-line program `reachshell`: "Get help" is where a host person begins, and "Give help", for a helper who manages relays and sessions by hand, belongs into the same window in a later milestone. There is one thing to download and to recognise, and who helps today is often helped tomorrow. `reachshell` stays as it is, the program for agents and servers, with the host's terminal mode in it. The app is a front end over the same host core as terminal mode and adds no way for a host to start one: its host needs the window, as that of terminal mode needs the terminal (invariant 5, [ADR 0015](0015-live-view-in-a-window.md)).

## Considered options

- **A host app only, as the first design had it.** Smaller now. Rejected: a helper who works by hand wants a window too, and two window programs later are worse than one.
- **One executable for everything.** Rejected in the first design already: on Windows a program that a person double-clicks and one that an agent calls from a shell cannot be the same file.

## Consequences

- The app is to begin with a choice of the two sides. Start has a card for each; what is built of the helper's side is in the [overview](../architecture/overview.md#the-app). On the helper's side the app does start sessions, in processes of their own: [ADR 0021](0021-a-helpers-session-outlives-the-window.md).
- What decides what is on the screen is in a crate without a window toolkit (`reach-app`), so that it is tested without a display on every system.
- The app has no terminal mode. Where it finds no desktop it names `reachshell host --no-gui` and ends.
