---
status: accepted
---
# Command files of an elevated host are held, labelled and run by shells of the system

On Windows an elevated host has the same user as every other program of that person, so an access list does not tell them apart, and a program without administrator rights could choose what the host runs: by rewriting a command file, by putting another folder in the place of the one it is in, or by putting a `pwsh.exe` of its own first on the `PATH`, which was then the default shell. Three things close that. A command file is opened again without sharing writing or removal, compared with what was written and held while it runs (at every level). An elevated host keeps its files in a folder of its own, labelled with its integrity level, held, and named by where it really is. And it takes its shells only from places the system names: `powershell` and `cmd` from the system directory (every host), `pwsh`, `bash` and `sh` only if the file that the `PATH` leads to lies under a program folder once links and junctions are resolved, and then by that resolved path. The system directory and the program folders are asked of Windows, not of the environment, which the user's programs can change. Invariant 11 is the sum of it; threat 19 lists what remains.

## Considered options

- **A folder under `%ProgramData%`.** Rejected: every user can create folders there, so another could be there first.
- **An access list instead of a label.** Rejected: the two levels have the same user.
- **The label alone.** Rejected: it does not notice a file that was changed before it was held, and a host that is not elevated has no use for it.
- **Handing the text to the shell on standard input.** Rejected: PowerShell reads a script from there line by line and differently from a file, and `cmd` cannot.

## Consequences

- An elevated host no longer uses a shell that was installed for one user: `pwsh` from the Microsoft Store or as a package by `winget`, a Git for Windows in the user's folder with its `bash` and `sh`, Scoop and the like. It passes over them, `info` does not list them, and a command that names one is refused with a line that says why. Without a `pwsh` for all users the default is Windows PowerShell 5.1, with other syntax and another encoding.
- A shell installed for all users in another place than the program folders is not used either.
- The Windows directory counts for nothing but the two shells of the system: it has folders that every user can write.
- Whether an installer left a folder below a program folder open to every user is not looked at.
- A host that is not elevated finds the shells it found before.
- What a shell loads or calls once it runs is another matter: modules, the `PATH`, the environment (threat 19).
