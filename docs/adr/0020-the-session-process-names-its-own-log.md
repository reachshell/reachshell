---
status: accepted; ruled by the coordinator on 2027-01-02, confirmed by the maintainer on 2027-01-03
---
# The session process names its own log, and the app shows no other

The app's work view shows the helper's own audit log of a session. The app is not the one that writes it, and any program of the user, or a `pull` that a hostile host talks the agent into, can put a file among the logs that fits everything the app knows of the session: the chain of a log has no key, and session ID, host key and code are no secret from the host. So the app asks the session process, over the local channel, which log is its own. The answer is the absolute path at which the process created it, how many records it has written there, and the SHA-256 of the line of the last one, which the chain computes for every line anyway and which the process keeps in memory. The app opens that file and no other, and verifies its chain up to that record. It takes it only if it has that hash there and begins with the opening of this session, and then holds it open. To read on it asks again each time, and shows nothing behind the record that is named. Without such an answer there is no work view. Nothing about it goes to the host or the relay. It was decided on 2027-01-02, at the review of the first way, and is the one exception to the decision of 2027-01-01 that the work view needs no new message. That was a decision of the maintainer, which the coordinator overrode; the maintainer has yet to confirm it.

## Considered options

- **Search the folder for the one log that fits** (the design of 2027-01-01, built first, and taken out). Rejected: in two cases a `pull` still gave a wrong work view. The log of a session that was started with another place for logs is not in the folder, so a planted one was the only one that fitted; and on Unix a `pull` with `--force` took the place of the real log. It also needed many rules about names, and each log that could not be read left other sessions without a view.
- **The path without the hash.** Rejected: a file that was put in the place of the real one has the same path.
- **The hash of the first line.** Built first, and replaced at the same review. Rejected: who has that line, or guesses the time in it, can begin another log with it. That of the last line stands for all lines before it as well, and costs as little.
- **The records themselves, or the live output, over the local channel.** Rejected for now: a new kind of request that streams, with its limits and threats, for a view that is no evidence. It would end the need for a file at all.
- **A key for the chain.** Rejected: a new cryptographic construction, and a program of the same user reads the key as well.

## Consequences

- A session that a version without this request started has no work view. It is listed, can be used and can be ended.
- The hash vouches for the log up to the moment of the answer, and nothing behind that is shown. So the app asks once a second for the session in view, and for no other. What others add to the file is never shown; they can only end the view. Threat 16 says what remains.
- To know the log the app reads all of it that was named before it shows anything, without keeping it, up to 64 MiB. A session that was found running with a longer log has no work view, and the host can make it longer: 24 commands that it answers with 1 MiB on both streams are enough. A log that was looked at in time is read on at any length.
- Whoever stands in for the session process names whatever log they like. Other users are kept out; a program of the same user is not (threat 11).
- A session process that was asked in the last 5 seconds before the end stays after it until it has named its closed log once more, for 3 seconds at most. Otherwise nobody could vouch for the last records. A `disconnect` from a terminal can take that much longer for a session that the app has in view, or had until 5 seconds before, and for no other. If the app asks less often, since the disk takes longer than that to read what was named, the last records may be missing from the view.
- A log can lie anywhere the session process may write, and its path has to be Unicode and at most 4096 bytes long. Otherwise there is no work view.
