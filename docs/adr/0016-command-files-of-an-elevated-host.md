---
status: accepted
---
# Command files of an elevated host are held, labelled and run by shells of the system

On Windows an elevated host has the same user as every other program of that person, so an access list does not tell them apart, and a program without administrator rights could choose what the host runs: by rewriting a command file, by putting another folder in the place of the one it is in, or by putting a `pwsh.exe` of its own first on the `PATH`, which was then the default shell. Four things close that, as far as it is ours. A command file is opened again without sharing writing or removal, compared with what was written and held while it runs (at every level). An elevated host keeps its files in a folder of its own, labelled with its integrity level, held, and named by where it really is, which has to be on a built-in drive of the computer with NTFS: a server at the other end of a share could answer anything about label and content. And it takes its shells only from places the system names: `powershell` and `cmd` from the system directory (every host), `pwsh`, `bash` and `sh` only if the file that the `PATH` leads to lies under a program folder once links and junctions are resolved, and not in `WindowsApps` or `ModifiableWindowsApps` there, which packages of one user fill, and then by that resolved path. Those shells start without the variables by which they or the .NET runtime load code: every name that begins with `COR_`, `CORECLR_`, `COMPlus_` or `DOTNET_`, and `BASH_ENV` and `ENV`. And they start with `NoDefaultCurrentDirectoryInExePath` set, so that `cmd` and `CreateProcess` do not find a program by its bare name in the working directory, which is the user's home and which the user's programs fill. The profile, in which the folder is, the system directory and the program folders are asked of Windows, not of the environment, which the user's programs can change. Invariant 11 is the sum of it; threat 19 lists what remains.

## Considered options

- **A folder under `%ProgramData%`.** Rejected: every user can create folders there, so another could be there first.
- **An access list instead of a label.** Rejected: the two levels have the same user.
- **The label alone.** Rejected: it does not notice a file that was changed before it was held, and a host that is not elevated has no use for it.
- **Removing only the variables of .NET that are known to load code.** Rejected: its switches name files to load in more ways than a list would keep up with, so the four groups go as a whole.
- **Handing these variables on to an elevated host's shells too.** Rejected by the maintainer: each is a way in that needs no race. It changes the rule that a command gets the environment of the host.
- **Handing the text to the shell on standard input.** Rejected: PowerShell reads a script from there line by line and differently from a file, and `cmd` cannot.

## Consequences

- A profile on a share, on a removable drive or on another file system than NTFS, ReFS included, has no elevated host: it does not start and says why. Where the local application data were moved out of the profile, the folder is at their usual place in it all the same.
- An elevated host no longer uses a shell that was installed for one user or as a package: `pwsh` from the Microsoft Store or any other MSIX package, also one that an administrator provided for all users, whether the `PATH` names its alias in the user's profile or its folder in `WindowsApps`; a Git for Windows in the user's folder with its `bash` and `sh`; Scoop and the like. Not tried with the real installations. It passes over them, `info` does not list them, and a command that names one is refused with a line that says why. Without another `pwsh` the default is Windows PowerShell 5.1, with other syntax and another encoding.
- A shell installed for all users in another place than the program folders is not used either. If Windows does not name the program folders, none on the `PATH` is used. The line of the refusal, that the shell is installed where programs without administrator rights can change it, can then be untrue, and the host as it is shipped shows no cause: the cause goes to the diagnostic log, and the host writes none.
- The Windows directory counts for nothing but the two shells of the system: it has folders that every user can write.
- Whether an installer left a folder below a program folder open to every user is not looked at.
- A host that is not elevated finds the shells it found before.
- The person's own settings in these variables do not reach a command of an elevated host either: a .NET that only `DOTNET_ROOT` names is not found, and switches such as `DOTNET_CLI_TELEMETRY_OPTOUT` do not count. A command that needs one sets it itself. A host that is not elevated hands everything on.
- What else a shell loads or calls once it runs is another matter: modules, the `PATH`, every other variable (threat 19).
