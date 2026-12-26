---
status: accepted
---
# The agent uses a CLI; MCP is a second front end

The helper's agent reaches a session by running `reachshell exec`, `push`, `pull` and friends through its ordinary shell tool, while a background session process holds the connection. Every coding agent has a shell tool, so this works with Claude Code, Codex and others with no per-agent setup, composes with pipes and local files, and is testable without an agent. An MCP server is added afterwards as a thin front end over the same core, for agents without a shell.

## Considered options

- **MCP only.** Structured results, but one integration per agent, output-size limits, and nothing a human can run by hand.
- **Mounted filesystem** (FUSE-style). Needs kernel drivers on macOS and Windows, and the work is mostly commands, not files.

## Consequences

- A command crosses two shells (the helper's and the host's). `exec --stdin` exists so the agent can send a script without quoting it twice.
- The session process and its local IPC are part of the attack surface on the helper's machine.
