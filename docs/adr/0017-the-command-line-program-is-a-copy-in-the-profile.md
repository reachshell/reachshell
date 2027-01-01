---
status: accepted
---
# The command-line program is a copy in the user's own folder, without the mark of a download

"Set up command line" gives a person who has only the app a `reachshell` that their terminal finds. It copies the program that came with the app to a place of this user, `~/.local/bin` or `%LOCALAPPDATA%\Programs\reachshell`, so that it needs no administrator rights and stays when the download is deleted. On Windows the folder goes to the end of the user's own `Path`, so that it hides no program of another folder; on macOS and Linux the app edits no file of a shell and shows the line to add. Only the content is copied. The mark of a download (the quarantine of macOS, the zone of Windows) deliberately stays behind: the person has started the app from the same download by then and has agreed to this copy on a panel that names both paths, and a program that is marked and not signed can be stopped when a terminal starts it (not tried), where nobody explains why. The app does this for the one file that came with it, and for no other (threat 30).

## Considered options

- **A place for every user, such as `/usr/local/bin` or a program folder.** Rejected: it takes administrator rights, for something one person uses.
- **No copy, only the download's own folder in the search path.** Rejected: that is often the folder of downloads, where web pages put files, and it goes when the person tidies up.
- **Carrying the mark over.** Rejected: it protects nobody who has started the app already.
- **At the front of `Path`.** Rejected: whatever else came into the folder would take the place of programs of the system.

## Consequences

- Every program of the user can change the copy, as all else in the profile. Where a terminal is elevated, it can start that file (threats 19 and 30).
- The copy is not updated with the app. Setting it up again replaces it.
- The setup text is kept in the same spirit: as a plain file of this user, not in the keychain of the system. Every program of the user can read it, and on Windows and Linux the system's own store would not keep it from them either (general knowledge, not tried); what it opens is the use of a relay and no computer (threat 27).
