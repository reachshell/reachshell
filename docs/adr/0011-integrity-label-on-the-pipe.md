---
status: accepted
---
# An integrity label on the pipe keeps lower levels from an elevated session

On Windows an elevated program and the other programs of one user have the same SID, so the access list of a session's pipe could not tell them apart, and a program that was not elevated could run commands through an elevated session process and have it write files with administrator rights. The pipe now carries a mandatory label with the integrity level of the session process and the policy "no write up". Windows checks it when the pipe is opened, before there is a connection, and the session process reads it back before it serves anything (invariant 10). An elevated client may still drive a session that is not elevated: it can do all that the session process can, so nothing is gained by refusing it, and people do mix the two terminals. What it risks is being lied to by a program of the same user, which the client's rule, that the owner of the pipe is its own user, has always left open (threat 11).

## Considered options

- **Checking the client after it has connected, by its process ID.** Rejected: the ID can belong to another process by the time its token is opened, and a handle can be passed on.
- **Checking the client's token by impersonating it.** Rejected: impersonation changes the token of a thread, and the session process runs on the shared workers of an async runtime, where a step that is left early or moves to another thread would go on with the wrong token. The client also lets the server identify it only, on purpose.
- **"No read up" (`NR`) as well.** Tried on Windows 11 and left out. From Medium, a pipe labelled High with `NW` and `NR` refuses an open that asks for `READ_CONTROL` and nothing else (0x20000, `STATUS_ACCESS_DENIED`; error 5 from `CreateFile`, which adds 0x100080 to what it is asked for), and so the client could no longer tell an elevated session of its own user from a name that another user has taken. It would not stop a program from taking up the connections either, which is what the open without a right to write is good for (threat 11): one that asks for `SYNCHRONIZE` alone (0x100000) still succeeds and takes an instance. Only with "no execute up" (`NX`) too was every open refused that was tried. That would end the blocking at the price of the message, or of a second labelled object that answers for the first; it is left for a decision of its own.

## Consequences

- A session that was started from an elevated terminal has to be driven from one. The commands say so, and `sessions` lists it as `elevated`.
- The files of the two are still shared: the device key, the audit logs and the notes are not protected from programs of the same user that are not elevated.
- Such a program can read nothing from the pipe and send nothing, but can keep the commands of the elevated session, `disconnect` included, from getting through for as long as it runs.
- All of this is about two tokens of one user. Who elevates with the account of another administrator, or with Windows 11's Administrator protection on, is expected to run the session process as another user, whose pipes have another SID in their name: a command in the usual terminal then says that no session is running, and not that it is elevated.
- Tried: Medium beside High, Low beside Medium, and a pipe made as System; and that Windows takes and gives back a label of the level 8448. Not tried: the account of another administrator, Administrator protection, and a session process with an unusual level of its own, such as one with UIAccess.
