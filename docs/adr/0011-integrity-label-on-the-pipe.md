---
status: accepted
---
# An integrity label on the pipe keeps lower levels from an elevated session

On Windows an elevated program and the other programs of one user have the same SID, so the access list of a session's pipe could not tell them apart, and a program that was not elevated could run commands through an elevated session process and have it write files with administrator rights. The pipe now carries a mandatory label with the integrity level of the session process and the policy "no write up". Windows checks it when the pipe is opened, before there is a connection, and the session process reads it back before it serves anything (invariant 10). An elevated client may still drive a session that is not elevated: it can do all that the session process can, so nothing is gained by refusing it, and people do mix the two terminals. What it risks is being lied to by a program of the same user, which the client's rule, that the owner of the pipe is its own user, has always left open (threat 11).

## Considered options

- **Checking the client after it has connected, by its process ID.** Rejected: the ID can belong to another process by the time its token is opened, and a handle can be passed on.
- **Checking the client's token by impersonating it.** Rejected: impersonation changes the token of a thread, and the session process runs on the shared workers of an async runtime, where a step that is left early or moves to another thread would go on with the wrong token. The client also lets the server identify it only, on purpose.
- **"No read up" as well.** Tried and left out: it also refuses `READ_CONTROL`, and then a client that is refused cannot tell an elevated session of its own user from a name that another user has taken. Nothing is sent to a client that has not written a request, so reading alone gives it nothing.

## Consequences

- A session that was started from an elevated terminal has to be driven from one. The commands say so, and `sessions` lists it as `elevated`.
- The files of the two are still shared: the device key, the audit logs and the notes are not protected from programs of the same user that are not elevated.
