---
status: accepted
---
# The session process names its own log, and the app shows no other

The app's work view shows the helper's own audit log of a session. The app is not the one that writes it, and any program of the user, or a `pull` that a hostile host talks the agent into, can put a file among the logs that fits everything the app knows of the session: the chain of a log has no key, and session ID, host key and code are no secret from the host. So the app asks the session process, over the local channel, which log is its own. The answer is the absolute path at which the process created it and the SHA-256 of the first line that it wrote there, which the chain computes for every line anyway and which the process keeps in memory. The app opens that file and no other, takes it only if its first line has that hash and is the opening of this session, and then holds it open. Without such an answer there is no work view. Nothing about it goes to the host or the relay. It was decided on 2027-01-02, at the review of the first way, and is the one exception to the decision of 2027-01-01 that the work view needs no new message.

## Considered options

- **Search the folder for the one log that fits** (the design of 2027-01-01, built first, and taken out). Rejected: in two cases a `pull` still gave a wrong work view. The log of a session that was started with another place for logs is not in the folder, so a planted one was the only one that fitted; and on Unix a `pull` with `--force` took the place of the real log. It also needed many rules about names, and each log that could not be read left other sessions without a view.
- **The path without the hash.** Rejected: a file that was put in the place of the real one has the same path.
- **The records themselves, or the live output, over the local channel.** Rejected for now: a new kind of request that streams, with its limits and threats, for a view that is no evidence. It would end the need for a file at all.
- **A key for the chain.** Rejected: a new cryptographic construction, and a program of the same user reads the key as well.

## Consequences

- A session that a version without this request started has no work view. It is listed, can be used and can be ended.
- The hash vouches for the first line alone. Who can read the real log can begin another with that line, and put it in its place before the look on Unix. Threat 16 says what remains.
- Whoever stands in for the session process names whatever log they like. Other users are kept out; a program of the same user is not (threat 11).
- A log can lie anywhere the session process may write, and its path has to be Unicode and at most 4096 bytes long. Otherwise there is no work view.
