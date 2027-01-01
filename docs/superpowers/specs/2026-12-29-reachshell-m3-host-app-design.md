# reachshell milestone 3 — the app: getting help in a window

Date: 2026-12-29 · Status: approved by the user on 2026-12-29, with its seven open questions answered (decisions 13 to 19). The section "Command files of an elevated host" was written after that and approved by the user on its own, with its parts A, B and C; revised since after an independent reading. Part D of that section was proposed and then decided by the user, on 2026-12-29 too. One thing in this document is marked **Proposed** and still to be confirmed by the maintainer: what happens on Wayland if the frame watch has no signal there. It was not needed: GNOME on Wayland gives the signal, so the app runs there as anywhere, with the watch on ([ADR 0015](../../adr/0015-live-view-in-a-window.md), threat 28) · Builds on: [v1 design](2026-12-26-reachshell-v1-design.md), [milestone 2](2026-12-28-reachshell-m2-helper-cli-design.md)

Vocabulary: [GLOSSARY.md](../../../GLOSSARY.md). Shape today: [architecture overview](../../architecture/overview.md). Attacks and defences: [threat model](../../architecture/threat-model.md). Mockups the user approved: `.superpowers/mockups/m3-host/index.html` (six screens, German; not in the repository).

**The work starts from** `main` after the pre-release workflow (merged, `4dea097`) and after the integrity label on the pipe (branch `elevated-pipe`, about to merge; ADR 0011, invariant 10 and the functions that build and read back a mandatory label are its).

**Delivery** (*author's call*). The milestone is built on one long-lived branch, `m3-host-app`, and reaches `main` as one pull request after the whole-branch review, as milestone 2 did. So no half-built app is ever among the pre-release artifacts, which are built from `main`. Inside the branch the live view is drawn and tested before `Host::start` is wired to the window: no commit has a session that can be approved without live view and Disconnect.

Two words are new here and go into the glossary with this milestone. The **app** is the program with a window that a person starts by double-click. The **setup text** is the one text that tells the app which relay to use.

## Intent

After milestone 2 everything works, for people who use a terminal. A host person has to run `reachshell host --no-gui --relay … --relay-token …` in a window of at least 80 columns. The user's first real case is a colleague without technical knowledge, and that person will not do this.

Milestone 3 gives the host person a window: double-click one program, nothing to install, no administrator rights. The window shows the same invite, asks for the same approval, shows the same live view and has the same disconnect control as terminal mode, over the same host core. What is new is only what a window needs: a way to learn the relay without a command line, text in two languages, and the rules that keep a window as honest as the terminal view is.

## Goals

1. A host person who has never opened a terminal starts a session: double-click, paste one setup text (once), copy the invite, type the six-digit code.
2. The app shows everything terminal mode shows. No event of the host core is without a place in the window.
3. Disconnect is in the window, outside anything that scrolls, whenever a helper is connected, and closing the window disconnects.
4. The app needs no installation and no administrator rights on Windows 10/11, a current macOS and a mainstream Linux desktop.
5. English and German, from translation tables, starting in the system's language.
6. On Windows the host person can restart the app with administrator rights from inside it.
7. The parts of the app that decide what is on the screen are tested without a window, against the real host core.
8. The helper's side of the window can later reuse those parts. It is not built now.

## Non-goals

- "Give help" in the window. It is not shown at all, not even greyed out, until it exists. When it comes it manages (relays, setup texts, paste an invite and connect, show the code large, list and end sessions) and watches what one's own agent does in a session. It gets no field for running commands by hand.
- Installers, signing, notarising, updates, a desktop entry on Linux, a disk image on macOS. Milestone 4.
- Screen-reader support (*decided by the user*: not in this milestone, decided in milestone 4). `eframe` can provide it (AccessKit), at the price of a second large dependency tree on Linux.
- A public download. Before milestone 4 the helper fetches the workflow's artifact and forwards the archive (*decided by the user*); no unsigned program is offered to the public.
- A sound or a system notification for an approval request. The app raises its window where the system lets it and asks for attention in the task bar.
- Fonts beyond those built into `egui`. A character they lack is drawn as a box (see "Untrusted text in a window").
- Reading a session again after its end in the app. The audit log is for that; the end screen says where it is.
- A viewer for the audit log.
- Changing the relay while an invite is out or a session runs.
- Elevation controls on macOS and Linux, as the v1 design says. There the app refuses to run as root and names `sudo reachshell host --no-gui`.
- A setup text for `reachshell host`. Terminal mode keeps `--relay` and `--relay-token`.
- A default relay compiled into a build. The settings file beside the program serves prepared installations.
- Linux on ARM, and any Linux without glibc.

## Anti-goals

These would make the milestone a failure even if it works:

- **An app that can run unseen.** No argument, setting, environment variable, file or build option starts it minimised, in a tray, without a task-bar entry, or with a host core and no window. It never registers itself to start at login.
- **An approval that can be clicked through.** No button, key or default lets a session become active without six digits the person typed.
- **A window a helper can make lie.** Text from the helper or from a command that looks like a line of the program, hides what runs, reorders what is beside it, or puts a verification code on the screen.
- **A second security core.** The app decides nothing about authentication, approval, the invite or the kill group. It shows and it asks.
- **The access token on the screen, in a process listing, in the environment or in a log.**
- **A dependency pile beyond what a window costs.** `eframe` is large and accepted ([ADR 0002](../../adr/0002-rust-with-egui.md)). Everything beside it has to earn its place.

## Constraints

- GUI toolkit: `egui`/`eframe` (ADR 0002). Rust 1.101, edition 2024, the workspace lints.
- The stop list of `AGENTS.md` holds. Nothing here lets the relay see content, adds cryptography or weakens an invariant test. `unsafe` appears only in the `platform` module of `reach-gui`.
- Terminal mode behaves as it does today, to the byte.
- Builds are unsigned until milestone 4. Windows SmartScreen and macOS Gatekeeper warn, and the download says how to go on. This is the first thing the colleague will see; it is accepted for this milestone (*decided by the user*: no installer and no signing in milestone 3).
- The builds are artifacts of the pre-release workflow (`.github/workflows/prerelease.yml`, on `origin/main` since this design was begun; the work starts from a branch that has it). They are no release, need a GitHub login to fetch, arrive inside an outer zip and are kept 30 days. The helper fetches one and forwards the archive, with the setup text or with a settings file in it; the README says so.
- The host core's rule stands: an event that says what happens and is not taken within 5 seconds ends the session. The app is built so that this never depends on the window being drawn.

## Approaches considered

### One program or two

**A. One app for both sides, beside `reachshell` (chosen, *decided by the user*).** "Get help" and "Give help" in one window, as with TeamViewer; `reachshell` stays the command-line program for agents and servers. One thing to download and recognise, and a helper is often a host the next day. It costs a start screen with one choice in this milestone, and the name "host app" no longer fits.

**B. A host app only, as the v1 design had it** (author's call 1 there: "GUI on the host side only"). Smaller now. Rejected by the user: a helper who manages relays and sessions by hand wants a window too, and two window programs later is worse than one.

**C. One executable for everything.** Rejected in the v1 design already (call 8): a program a person double-clicks and one an agent calls from a shell cannot be the same file on Windows.

### How the app learns its relay

**A. One pasted setup text (chosen, *decided by the user*).** The helper runs `reachshell setup-text` and sends the result. One gesture, the same as for an invite; survives chat programs by the invite's cleaning rules; a checksum catches a text that was cut; the access token is never read or typed on its own.

**B. Two fields, address and token.** Nothing new to parse. Rejected: two things to send and to mix up, and the token is on the screen as a word of its own.

**C. A settings file only.** Fine for prepared installations, and kept for them *in addition* (*decided by the user*). Rejected as the only way: a colleague would have to put a file in the right place.

**D. A `wss://token@host` address.** One text, readable. Rejected: the token shows in it, chat programs turn it into a link and fetch it, and `RelayUrl` refuses an `@` for good reason.

### Where the screen state lives

**A. A crate of its own without a toolkit, `reach-app`, under a thin `reach-gui` (chosen, *author's call*).** The dependency graph enforces "testable without a window": the crate that decides what is on the screen cannot name `egui`. Its tests run on every CI system without a display, and `reach-e2e` drives it against the real host core.

**B. A module inside `reach-gui`.** One crate less. Rejected: nothing stops window types from leaking into the logic, and every test of it compiles and links the toolkit.

**C. Shared with `reach-term`,** so that both front ends draw from one model. Rejected: terminal mode stays as it is (*decided by the user*), and its model is tied to what a terminal is: text that cannot be taken back, a scrollback that is not ours, lines of 78 columns.

## The design

### Crates

```
reach-text   new  What may be shown of untrusted text: which characters, how many
                  combining marks, the label rule, the UTF-8 reader for output,
                  the form of sizes. Pure. Moved out of reach-term.
reach-app    new  The app without its window: screens as state, the live-view
                  model and its bounds, translations, the driver over the host
                  core, the settings store. No toolkit.
reach-gui    new  The window: draws the state of reach-app with egui, carries out
                  what needs the system (clipboard, files beside the program,
                  elevation, search path). Builds the executable reachshell-app.
```

New dependency edges, top to bottom:

- `reach-gui` → `reach-app`, `reach-host` (to start a host), `reach-proto`
- `reach-app` → `reach-host`, `reach-text`, and `reach-proto` and `reach-audit` for the types the events carry
- `reach-term` → `reach-text` (new)
- `reach-text` → nothing

Nothing depends on `reach-gui`. `reach-app` and `reach-gui` do not depend on `reach-term`, nor it on them. (*Author's calls.*)

**`reach-text`.** The rules for untrusted text are in two places of `reach-term` today, and the second is easy to miss.

- `sanitize.rs` has the judgement about single characters: `printable`, `odd_space`, `combining`, `Marks` (at most two combining marks), `in_line`, `escape_json`, the `Utf8` reader. Beside them, in `view.rs`, are `readable_size` and the label rule (`label_pieces`: no quotation mark, and `#` for every digit of a label with more than three).
- `Block::push` and `Block::push_name`, steered by `Markers::{exact, name}`, have the rules for a command's text and a path: a lone carriage return starts a new line, and in a command's text is shown as a sign; an odd space is a sign; a tab is four spaces, or in a name a sign; a newline in a name is a sign; spaces at the end of a name are signs. The same functions also do what only a terminal needs: the 78 columns, the markers, the isolates.

So `Block` is split (*author's call*). A pure step goes to `reach-text`: text in, with the kind of block (output, command text, name), and out a sequence of lines, each a run of characters that may be shown and the way it began (a line of the text, or what follows a lone carriage return). `reach-term` keeps the step that wraps those lines at 78 columns, puts the marker in front and the isolates around. `name_in_line` is split the same way: the pure form moves, the wrapper that adds isolates around a name that is not all ASCII stays in `reach-term`, because it is made for a terminal. `reach-term` re-exports what `reachshell` uses today (`in_line`, `name_in_line`, `escape_json`, `readable_size`), so `reachshell` does not change, and no test of `reach-term` or `reachshell` changes its expectation. Only then is it true that the window and the terminal judge text by the same code. Two copies would drift, and that drift would be a hole in one front end.

`Shown`, the type of text that passed these rules, is defined in `reach-text` with constructors only there. `reach-app` re-exports the type and not the constructors; `reach-gui` has no edge to `reach-text`.

**`reach-app`** has three layers.

- *The model* is pure: no I/O, no async, no clock (the time is passed in, as in `reach-proto`). It takes three kinds of input and answers each with effects:

  ```rust
  impl App {
      pub fn event(&mut self, event: HostEvent, now: Instant) -> Vec<Effect>;
      pub fn action(&mut self, action: Action, now: Instant) -> Vec<Effect>;
      pub fn tick(&mut self, now: Instant) -> Vec<Effect>;
      pub fn screen(&self) -> &Screen;
  }
  ```

  `Screen` is an enum with one variant for each screen below, each holding everything that screen shows, as text that has already passed `reach-text` (a type `Shown` that only the sanitiser makes) or as a key into the translation tables. `Action` is what a person can do (`GetHelp`, `Digit(u8)`, `Allow`, `Deny`, `Disconnect`, `CloseWindow`, …). `Effect` is what has to happen outside (`StartHost`, `Decide(Decision)`, `Disconnect`, `CopyInvite`, `StoreSetup`, `ShowFolder`, `RestartElevated`, `Exit`, …). Each screen lists the actions it offers; the window draws one control for each and has no other.
- *The driver* is the only async part: a task that takes the host's events as they come, hands each to the model under a lock, carries out the effects that concern the host (`StartHost`, `Decide`, `Disconnect`, waiting for `closed`), passes the others to the window, and wakes the window. It never waits for the window: the channel to it is bounded and written with `try_send`, and a full one counts as a window that no longer draws (see the frame watch). It takes its events through a trait, as `reach_term::run` does, so that tests can feed their own.
- *The settings store* reads and writes the files named under "Setup text". Its checks of owner and mode, and its opening without following a link, differ by system and sit in a `platform` module of `reach-app`, by the project's rule. They need no `unsafe` (`rustix`), so the crate keeps `forbid(unsafe_code)`.

**`reach-gui`** is `eframe::App`, with `ui`, which draws, and `logic`, which runs before it and also while the window is hidden. `ui`: lock, copy what the visible part of the screen needs (a `Frame`: the screen's state and the visible rows, never the whole view), unlock, draw from the copy, turn clicks and keys into `Action`s. The lock is never held while drawing, so a window thread that hangs cannot stop the driver from taking events and ticking. It names `HostEvent` nowhere. Its `platform` module holds what needs the system, and is the only place of this milestone with `unsafe`: the crate's manifest carries its own `[lints]` with `unsafe_code = "deny"` and `undocumented_unsafe_blocks = "deny"`, as `reachshell`'s does, which `reach-e2e/tests/manifests.rs` holds every such crate to.

### The app on each system

The window title is `reachshell`, as in the mockups. The file is not called `reachshell`, because that is the command-line program and both may lie in one folder, on file systems that do not tell upper from lower case. (*Author's calls throughout this section.*)

| | Windows | macOS | Linux |
|---|---|---|---|
| File | `reachshell-app.exe` | `reachshell.app` (executable `Contents/MacOS/reachshell-app`) | `reachshell-app` |
| Target | `x86_64-pc-windows-msvc`, C runtime built in, as today | `aarch64-apple-darwin`, `x86_64-apple-darwin` | `x86_64-unknown-linux-gnu` |
| Double-click needs | subsystem `windows` (no console window), an icon and a manifest in the file | a bundle: a bare executable opens Terminal | "Run as program" in the file manager, or a terminal |
| Minimum | Windows 10 (Direct3D 12, which draws in software without a graphics driver) | macOS 11 | glibc 2.35 (the oldest Ubuntu LTS runner), X11 or Wayland, OpenGL 2.0 or GLES 2 |
| Download | `.zip` | `.zip` made with `ditto`, the bundle signed ad hoc | `.tar.gz` |

- **Windows.** `#![windows_subsystem = "windows"]` in every profile. A build script embeds the icon, the version and a manifest (`asInvoker`, per-monitor DPI awareness, long paths). The manifest also switches off Windows' guessing of installers by file name. `assets/reachshell.ico` is made once by hand from `assets/logo.svg` and committed, as are `reachshell.icns` and a PNG for the window.
- **macOS.** The workflow builds the bundle with a few shell lines, no bundling tool: `Info.plist` from a template (`CFBundleIdentifier` `dev.reachshell.app`, the project's own domain, `CFBundleName` `reachshell`, the version, `LSMinimumSystemVersion`, `NSHighResolutionCapable`), the executable, the icon, and `reachshell` beside the executable for "Set up command line". `LSUIElement` and `LSBackgroundOnly` are never set; the workflow fails if the plist has either. The linker already signs the executable ad hoc; `codesign --force --sign -` signs the bundle as a whole, so that its parts agree. Gatekeeper still refuses the download: the person allows it under System Settings, Privacy & Security, "Open Anyway", or removes the quarantine in a terminal. The download's `README.txt` says both.
- **Linux.** A window needs the system's X11, Wayland and GL libraries, which `winit` and `glutin` load at run time. A static musl program cannot load them, so this one target links glibc. The workflow checks that the program needs no version of glibc above the minimum and no library at link time but those of glibc and `libgcc_s`, the compiler's (on Debian and Ubuntu glibc's own package depends on it, on other distributions it is a package of its own). Without a display the app prints one line that names `reachshell host --no-gui` and exits with 2. It never falls back to a terminal mode of its own. Double-click on a bare executable is not something Linux desktops agree on; that is accepted until the installer.
- **Renderer.** `glow` (OpenGL) on macOS and Linux: the smallest tree. On Windows `wgpu` with Direct3D 12 as its only backend: `glow` needs OpenGL 2.0, and a Windows virtual machine without a graphics driver has none, so no window opened there (seen in the first slice), while Direct3D 12 draws in software. The first slice proves the window on the three test machines, a remote-desktop session among them.
- **Version.** The first slice pins the version of `eframe` and `egui` and reads the feature list again against it; this document names none.
- **Arguments.** `--version` prints the version and exits. Every other argument is refused with exit 2 and starts nothing. The app reads no `REACHSHELL_` variable. (It reads what says where a user's files and display are: `HOME`, `XDG_CONFIG_HOME`, `XDG_STATE_HOME`, `LOCALAPPDATA`, `DISPLAY` and the like.)
- **Libraries on Windows.** See "Restart as administrator".
- **The pre-release workflow** gets a second set of jobs beside the command-line ones: build `reachshell-app` for the target above and `reachshell` as the command-line job builds it (Linux: the static musl one), pack them with `LICENSE`, the licences of what is built in (the Unicode data, the fonts, the packages from crates.io, the Rust standard library), a `README.txt` and `SHA256SUMS` as `reachshell-app-<commit>-<target>`. The job packs the archive itself, because the artifact store drops permissions and would break a bundle. Checks: `--version` on each system; Windows, the subsystem is GUI and no Visual C++ runtime is needed; macOS, `plutil -lint`, the two forbidden keys, `codesign --verify`; Linux, the glibc check, a start without a display that exits 2 with its line, and a start under `xvfb-run` that stays up, ends within 10 seconds of `SIGTERM` and exits 0.

### Setup text

**Format** (*author's call*; the invite codec is the model):

`"rss1."` followed by unpadded base64url of: version `0x01`, token length (`u8`, 0 for none), token, relay URL length (`u16`, big endian), relay URL, and the first 4 bytes of SHA-256 over everything before them.

- It carries the relay address and the relay's access token, and nothing else: no name to display, no expiry (the codec has no clock, and a token is withdrawn at the relay).
- The prefix is the mockup's. It is the invite's `rs1.` with one letter more, so that each parser can tell the other's text and say so. The digit is the version, where the invite has it. A text that starts with `rss`, a number from 2 to 255 without a leading zero, and a dot is `UnsupportedVersion`, not "not a setup text"; so is a version byte other than 1 under a checksum that holds. With 0, a leading zero or a number over 255, which no version has, it is `NotASetupText`. `AnInvite` and the version in the prefix are told before `TooLong`: an invite or a later version need not keep to this limit.
- Base64 hides nothing. It keeps the token from being read off at a glance or typed on its own, and makes the text one word that survives a chat program.
- `reach_proto::setup::RelaySetup { relay: RelayUrl, access_token: Option<AccessToken> }` with `encode` (a `Zeroizing<String>`, sized once) and `decode`. `Debug` shows no token.
- **Reading.** The cleaning of the invite (`is_mangling`: whitespace, quotes, invisible characters), shared. At most `MAX_SETUP_TEXT_LEN` = 1024 characters after cleaning, asserted at compile time to hold the largest text (648 bytes before base64). Nothing is interpreted before the checksum holds. Token and address go through `AccessToken::parse` and `RelayUrl::parse`, so a `ws://` address to anything but loopback is refused here too. Bytes left over are damage. Decoding into the program's own wiped buffer, as the invite does.
- **Errors**, none of which quotes the text:

  | Error | What the app says |
  |---|---|
  | `AnInvite` (starts with `rs1.`) | This is an invite, not a setup text. Ask the person helping you for the setup text. It starts with rss1. |
  | `NotASetupText` | This is not a setup text. A setup text starts with rss1. |
  | `Damaged` | The setup text is damaged. Copy the whole text and paste it again. |
  | `UnsupportedVersion(n)` | This setup text was made by a newer version of reachshell. Get the current version of this program. |
  | `TooLong` | This text is too long to be a setup text. |
  | `BadRelay(_)` | The setup text names a relay address this program does not accept. Ask the person helping you for a new one. |

  The invite codec gains the mirror image, `InviteError::ASetupText`, so that `reachshell connect` says the same of a setup text.

**Making one.**

```
reachshell setup-text --relay <URL> [--relay-token <TOKEN>]
```

The two options are those of `host`, with the same environment variables (`REACHSHELL_RELAY`, `REACHSHELL_RELAY_TOKEN`) and the same advice in the help to prefer the variable. It prints the setup text as one line on standard output and nothing else there. `--output <FILE>` writes it to a new file instead (UTF-8, one line, on Unix its owner's alone from creation, an existing file refused), and the help names it as the way to make the settings file beside the program: a redirect in Windows PowerShell 5.1 writes UTF-16, which the app does not read (*author's call*). With a token the text is a secret: the help says so, and when standard output is a terminal one line on standard error says who may have it (anyone who gets it can use the relay; it gives no access to any computer). A wrong address or token is exit 125 with the reason, nothing typed repeated. Exit 0 otherwise.

**Where the app takes it from**, first match wins (*author's call*):

1. **The stored setting:** what this person pasted. `reachshell/relay_setup` in the per-user configuration directory, beside the device key (`$XDG_CONFIG_HOME` or `~/.config`; macOS `~/Library/Application Support`; Windows `%LOCALAPPDATA%`).
2. **The settings file beside the program:** `reachshell-setup.txt` in the folder of the executable; on macOS in the folder of the bundle. It holds one setup text, so that whoever prepares an installation makes it with `reachshell setup-text --output reachshell-setup.txt`.
3. Neither: the first-start screen.

No `REACHSHELL_` variable is read. A double-clicked program has no environment anybody set for it, and a token in the environment can be read by every command of the session that looks for it (threat 25). The person's own paste wins over the file because it is the one they can change from the window: if the file won, Settings could not replace a stale one. A prepared installation never stores anything, so there the file always counts.

- **Both files hold the setup text itself**, one line. One format, one parser, one fuzz target.
- **Stored file.** Unix: written beside its name with mode 0600 at creation and renamed; the directory made 0700 if missing. Read without following a link, only from a regular file of this user that group and others cannot open, at most 4 KiB; anything else is refused, and the first-start screen names the file and the reason. Windows: a regular file that is no link; what protects it is the access list the profile hands down, as for the device key.
- **No silent change of relay.** "First match wins" is about files that are absent. A stored file that is there and cannot be used (wrong owner or mode, damaged, too long) stops the start at the setup screen with the file and the reason, also when a good file lies beside the program. A file beside the program that cannot be used, while a good setting is stored, is said in Settings.
- **File beside the program.** Read at start and after "Forget", at most 4 KiB, UTF-8, a regular file, no link followed. One that is there and cannot be used is said on the first-start screen, with the reason; it is never passed over in silence. On macOS a downloaded app that still has its quarantine runs from a random read-only place, where its neighbour is not; then the first-start screen comes.
- **Who may have written that file** is not something its owner and mode can settle: it lies in a folder of downloads or on a share, a prepared installation needs it readable by everyone who starts the program, and a shell redirect makes it so anyway. It is read whatever its rights. On Unix, Settings says when others than the user can write it or read it (it may hold a token). What a planted file gains is exactly what a relay has: the host registers at the planter's relay, the invite names that relay, and the helper dials it too. That relay sees both addresses, the times and the sizes, and can refuse service. It cannot read or change the session, which is SSH end to end to the host key in the invite, and it cannot start one, which takes the invite and the approval. The relay is untrusted by design (threat 1), so a planted file is a relay operator the two people did not choose, and no more. Two things limit even that: the file counts only while nothing is stored, and the invite screen and Settings name the relay's host and port. This goes into the threat model as it stands here.
- **In memory** the token is in `AccessToken`, which wipes itself and prints nothing. The model holds the relay's host and port, whether there is a token, and which source it came from. It has no field that can hold the token; the driver keeps the `RelaySetup` for `Host::start`.
- **On the screen** the field shows a dot for each character of the pasted text and never the text (*author's call, which the maintainer looks at at the end of the milestone*; the mockup shows the text). A screen can be shared or looked at, and the text has the token in it. The toolkit gets the dots too, so what it keeps of a field, its undo history among it, has no letter of the text; a test types undo after acceptance. What it costs: nobody can compare what they pasted. The field is emptied by "Continue", also if the text is refused, and an empty field takes no reason away that is shown. After that the app shows the relay's host and port and "with access token" or "without", never the token and never the text again.
- **On the clipboard** the setup text stays after the paste, as an invite does after "Copy invite"; a clipboard history or one that is synchronised keeps it longer. The app does not clear what it did not put there. Threat 4 says this of the invite; the new threat for the setup text says it too. What it costs is the use of the relay.
- **In logs.** The app installs no log subscriber, as `host` does not. There is no crash report and no diagnostic file.
- **Settings** (reached from the start screen only, so that a relay never changes under a running host): the relay and its source; "Replace setup text"; "Forget", which removes the stored file and looks again: with a usable file beside the program the app goes to Start, which names that relay and "from the file beside the program", and else to Setup, which names a file beside the program that cannot be used (*decided on 2026-12-31*); the log folder; the version; "Set up command line".

### Screens

English wording is given here. German follows the mockups, in their voice (*du*), with these fixed words: relay → *Relay* (*decided by the user*; the mockup's first screen still says "Vermittlungsserver" in one sentence, which becomes "über welches Relay die Verbindung läuft"), invite → *Einladung*, setup text → *Einrichtungs-Text*, helper → *Helfer*, session → *Sitzung*, audit log → *Protokoll*, disconnect → *Trennen*, device fingerprint → *Geräte-Kennung*. German for lines the mockups do not have is written by the builder and read by the user.

Every screen has the language switch (EN, DE) in a row at the top of the window, and the app asks for a window of at least 640 by 480. A window manager may not keep to that: a smaller window is drawn all the same, down to one point, and "Disconnect", which is drawn before all that is below the language switch, keeps its place in the upper right corner as long as it fits, with nothing over it. On every screen the buttons at the bottom stand at the same distance from the lower edge, whatever is above them. The keyboard does not enlarge what is drawn (the toolkit would do that on Ctrl or Cmd and plus), since that could push "Disconnect" out of the window; the scaling of the system applies. The tab key goes through the controls in reading order.

**1. Setup** (only without a stored setting and without a usable file beside the program). "Setup. The person who wants to help you has sent you a setup text. Paste it here. This is needed only once." A field ("Paste the setup text here (it starts with rss1.)"), "Paste from clipboard", "Continue". Below: "The text tells this program which relay the connection goes through. It does not yet let anyone onto this computer."

**2. Start.** "What would you like to do?" One card: "Get help. Someone you know will be able to run commands on this computer with their AI agent. You see everything and can disconnect at any time." with the button "Get help". No second card (*decided by the user*; the mockup shows a greyed one). Along the bottom: "Running without administrator rights" and, on Windows, "Restart as administrator"; or "Running with administrator rights", marked red. "Settings".

**3. Invite.** ("Copy invite", how long it is valid and what to do with it stand at the bottom and do not scroll, so that they are in sight whatever is above them.) The warning stands above the invite on the same screen (*decided by the user*): "**Only continue if you know the person helping you and asked for this help yourself.** (*Nur fortfahren, wenn du die Person kennst, die dir hilft, und selbst um diese Hilfe gebeten hast.* *Decided by the user*; the mockup lacks the second half.) Whoever gets this invite and is approved by you can run commands and transfer files on this computer." Then "Your invite", the invite in a field, "Copy invite" (which says "Copied" for two seconds), "Valid for another 9:42 minutes · works once", "Send the invite to the person helping you. Then wait here until they connect.", "Waiting for the helper …" and "Cancel". Until the relay holds the host's place there is no invite: the screen says "Connecting to the relay {host and port} …" and, if it cannot, why, and that it goes on trying. "Cancel" disconnects and returns to Start. Between the click on "Get help" and the first event the screen says "Starting …" with "Cancel": `Host::start` clears away what earlier hosts left, which can take two seconds, and there is no handle yet. "Cancel" or closing the window then drops the start, as `reachshell host` does on a signal.

**4. Approval.** "Someone wants to connect". Three rows: "Calls themselves", the label and the tag "not verified"; "Device fingerprint", whole (the mockup shortens it; the audit log names the whole one, and so does terminal mode); "Rights of this program", "normal user rights" with the tag "not an administrator", or, red, "administrator rights: the helper can change anything on this computer". A notice: "What this computer outputs goes to the AI service your helper uses." Then "**Ask your helper for their six-digit code and type it here.**", six boxes and, beside them while they take keys, do not have the focus and are not full, "Click the boxes, then type the code.", which moves nothing when it comes or goes; "A wrong code refuses the connection and uses up the invite.", the time left, "Deny" and "Allow connection". The event carries no time; the model counts `reach_proto::limits::APPROVAL_TIMEOUT` from the arrival of the request.

- The boxes take the digits 0 to 9 and nothing else; a paste counts if it is six digits, spaces and hyphens aside. The digits are shown as typed.
- "Allow connection" is disabled until there are six. Enter does the same as the button and nothing before that. Nothing is sent at the sixth digit: a typo can still be corrected, and a wrong code costs the invite.
- There is no other way to allow. The app answers a request with `Decision::Code` of the typed code or with `Decision::Deny`, exactly once.
- The host core no longer sends three candidates (*decided by the user*): `ApprovalRequested` loses the field, `approval::candidates` and `VerificationCode::try_candidates` go with their tests. `Decision::Pick` becomes `Decision::Code`, since nothing is picked (*author's call*; a rename, in the same change). The comparison of the typed code in `Pending::decide` does not change. (*Decided by the user*: the code is typed, as in terminal mode. [ADR 0008](../../adr/0008-random-verification-code.md) and the code are the authority, not the v1 design's "pick one of three", which the documents still carry in places; see "Documents and ADRs".)
- The label is shown under the rule of terminal mode: at most 64 characters, no digits if it has more than three.
- The window raises itself and asks for attention. The boxes take keys only after a click in the window or one second after the screen appeared, so that digits and an Enter meant for another program do not land in them. Even then they take them only while they have the focus, and no control has it until the person clicks one or goes to it with the tab key: on macOS a raised window gets the keyboard at once, and a second is short for somebody who types. The box that takes the next digit is marked only while the boxes have the focus, and the pointer over them has the shape for typing. Where the system lets a program neither restore nor raise its window (Wayland), only attention is asked for.

**5. Live view.** A bar that never scrolls: "Connected to {label} (not verified)", "for 04:12 · 3 commands · 1 file", and "Disconnect" in red. Below it one running view (*decided by the user*, not a list beside a detail). At the bottom: "Every command and every file transfer is recorded in a log on this computer." and "Show log folder".

| Entry | Rows |
|---|---|
| Command | `#4 · powershell`; the text, every line with `>` in the margin; standard output; standard error in another colour and with `!` in the margin, since colour alone does not tell everyone; then "ended with code 0 · 0.4 s", "stopped because it took too long" or "stopped", or while it runs "running for 3 s …" |
| Transfer to this computer | `#5 · File to this computer (2.1 MiB)`, with "may replace a file that is there" when the helper allowed that; the path with `>`; then "written", "replaced the file that was there" or "failed: {reason}"; the whole SHA-256 on a row of its own, if it did not fail |
| Transfer from this computer | `#6 · File from this computer`; the path; then "sent 18.4 MiB" with the SHA-256 on a row of its own, or "failed: {reason}" |
| Information | "The helper asked what kind of computer this is." |
| Notes of the program | output left out, a long command announced, earlier entries no longer shown, files of earlier commands that stay |

A failed transfer has no size and no hash: they are of the part there was, or of more than left. One from this computer that failed, or was still open at the end of the session, has one more row if content may have left: "Some or all of its content may have left this computer." (*Der Inhalt dieser Datei kann diesen Computer ganz oder teilweise verlassen haben.*). It has it exactly when the end screen counts it as broken off. All rows of an entry stand together, in the order in which the entries began, whatever runs at once.

The view follows the end. Scrolled up, it stands still: from one scroll of the person to the next it shows exactly what there was at the first of them. An entry that ran then keeps the rows, the text and the time it had, a line that was still being written included; its later output and its end, entries that began since and late notes are kept and counted, but not shown. Scrolling again takes in what has come until then, around the row the person scrolled to, which is named by which row it is and not by its number, so that it is the row they saw.

Only dropping, which keeps the view within its bound, changes something while the view stands still: the rows of a dropped entry go, the ones below move up, and the row about earlier entries appears or counts one more. The model says where the row at the top is now, so that what goes above it moves nothing in the window. If the entry of that row itself is dropped, the first row below it that is still there is at the top instead, so what the person reads on stays in sight; if there is none, the row about earlier entries is. The view never goes to the end by itself.

For a screen reader the rows are called "What happens in this session", which is not drawn.

While the view follows its end, output of an older command can arrive above the rows in sight. Then a line in the place of "New activity below", which is there only while the view stands still, says "New output above, from command #3". It is a text and no control, outside what scrolls, and moves nothing. It names one command: the one whose output came last of those whose newest row is not in sight; in sight is a row of which half a line or more was drawn in that frame, whichever edge cuts it. If several wrote, they are named one after the other, each once the one before it is dismissed, was in sight or is too old, and only as long as it is not too old itself. A command is no longer named once its newest output was in sight, once its rows are dropped, or 5 seconds after it ended; the next output of it counts anew. A person who scrolls away from the end has done with every output that was named, and with every one that came while the view followed its end. One that came while the view stood still and was not in sight is still to be named once the view follows its end again, however the person brought it there, also if its command has written more since, unless its command ended more than 5 seconds before its turn comes. One that is named stays for 3 seconds at least, also over the 5, unless its output comes into sight, the person scrolls away or its rows are dropped. Of output that is in no row (over the 256 KiB of a command) nothing is said, since it is not above either. The model tells the window of the newest output of what runs, at most 8 commands, and of the last 1024 that ended in the last 8 seconds, whatever was sent.

The bar goes on counting, and "New activity below", which is there just while something is kept that the view does not show, brings the view back to the end. So do the End key and the handle of the bar at the very bottom: both mean the end, whatever is hidden, and the view follows it. Scrolling down to the last row (the wheel, the arrows, Page Down) does so too, but only if nothing is hidden at that moment, also nothing that came after the window last drew. If something is, that scroll is one like any other: the view goes on standing still, with what was hidden now below what the person saw, and they scroll on. For that the window reports scrolling at the bottom also when it cannot move any further, or the view would go on standing still with nothing hidden; and it reports at most one scroll for each frame it draws, or the second would go past rows that no frame has contained. Durations are those the window measured between two events. Sizes have the form of `readable_size`, with the decimal sign of the language.

**Closing.** After "Disconnect" the button reads "Disconnecting …" and is disabled, and the rows go on arriving (the commands that were stopped). After a close request with a host the window shows "Ending the session … Everything the helper started is being stopped." (*Die Sitzung wird beendet … Alles, was der Helfer gestartet hat, wird gestoppt.*) and nothing to click but the language switch, until the host core is closed or 30 seconds have passed. Once the host core is closed, so is the window. If it is not closed in time, the window stays and shows the end screen "Closing took too long" (screen 6), because the person has to learn that something may still be running; closing it then ends the program without waiting again.

**6. Ended.** "The session has ended", the reason in one plain sentence, and "Nobody has access to this computer through reachshell any more." Then: helper (label, "not verified"), duration, commands ("4, 1 of them stopped"), files ("1 sent from this computer, 0 received"), and the path of the audit log. "Show log folder", "Close", "New invite". Where no session became active, whatever the reason (an invite spent without one, a log that could not be made, a host that did not start, a relay that was not reached), the screen says "No session took place" (*Es gab keine Sitzung*), the reason, and "Nobody had access to this computer." (*Niemand hatte Zugriff auf diesen Computer.*), and has no summary.

The line about access stands only once the host is known to be over. If the host did not close in time, the heading is "Closing took too long" (*Das Beenden hat zu lange gedauert*), the sentence is the last one of the table, and no line says that nobody has access, also when the host closes later after all. If the host closes without having said so and without having been told to, the app disconnects it, and the line appears once that is answered. A session that becomes active behind the end screen then is told: the heading changes to "The session has ended", and the summary is there.

If "Show log folder" fails, here or in the live view, the screen says "The folder could not be shown. Here are its place and the reason:" (*Der Ordner konnte nicht angezeigt werden. Hier stehen sein Ort und der Grund:*), with the folder and what the system said on rows of their own.

An app that runs elevated on Windows does not open the folder (decision 25). Both screens then say from the begin "This program runs with administrator rights, so it does not open the folder. You find it here:" (*Dieses Programm läuft mit Administratorrechten und öffnet den Ordner deshalb nicht. Du findest ihn hier:*), and below it the whole path of the folder. On the live view it stands above the rows and outside what scrolls, and takes at most 45 percent of the height that is there for both; on the end screen it stands above the buttons and is at most 100 points high. A longer path scrolls in there. The end screen also names the log of the session, beside "Log" in the summary; the folder stands below with its own sentence.

Beside the path, for either reason, "Copy path" (*Pfad kopieren*) puts it on the clipboard, and says "Copied" for two seconds as the invite's button does. It copies on a press only, and the path itself: not the text as it is drawn and wrapped, and nothing before or behind it. If what is drawn is not the path, since it has a character that is not printed or that is no text, the button is not there. It has a place of its own beside the text, so it stays in sight and moves nothing.

If the host did not start because that very folder could not be made, the screen names it with that and does not say that it is to be found. A missing file manager is another reason, and nothing is said of it.

"Stopped" counts every command that did not end by itself, also one that still ran at the end. "Sent" and "received" count the files that went over whole, and the bar of the live view counts the same ones, sent and received together; a transfer that failed or is on its way has its row. The helper chooses the numbers of its transfers, and the end of one does not say which way it went; if two under one number go both ways, a file counts as sent, and a failed one as broken off.

A helper can take the whole content of a file and break off before the end, so a transfer from this computer that failed is not simply left out: "Broken off while being sent: 1. Some or all of their content may have left this computer." (*Beim Senden abgebrochen: 1. Der Inhalt dieser Dateien kann diesen Computer ganz oder teilweise verlassen haben.*), on a row of its own if there are any. That counts every failed one of which bytes had been handed over, one that was cut short or stood still (also at a size of 0: the host core counts every block that leaves, and the screen rather says too much than rely on it), and one whose end was never said. So whatever may have left is in "sent" or in "broken off"; a failure that came before anything was read is in neither.

If the frame watch, or a full channel, ends a host before a session is active, the end screen comes at once, without the line about access until the host is closed: the screen before it would go on offering what only a running host can do. The sentence is then chosen again with every cause that is heard after it (that the log could not be made, that a session became active, `SessionEnded`, `InviteSpent`), so also if `InviteSpent` never comes, and whatever was done here before the window failed. For the host core can have ended the host for another reason before: it looks at whether it was told to end before it looks at the helper, the connection and a fault of the session, so if it names one of those, that had ended the connection already.

Which sentence: otherwise the model waits for `InviteSpent`, the last event. The host core sends `SessionEnded { HostDisconnected }` before it for a refusal, a wrong code and an unanswered request alike, so the end reason alone would say "You disconnected" of a wrong code. If the session never became active and the spend reason is not `SessionEnded`, the spend reason chooses the sentence; otherwise the end reason does (*author's call*). The end reasons that can come without a session have another sentence there, because the one for a session would be untrue.

| What happened | Sentence |
|---|---|
| `HostDisconnected`, by the button or the window | You disconnected. |
| `HostDisconnected`, by the frame watch or a full channel to the window | the `HostClosed` sentence below |
| `HostDisconnected`, and nobody pressed anything (a signal, or the program itself) | The connection was ended on this computer. (*Die Verbindung wurde auf diesem Computer beendet.*) |
| `HelperDisconnected` | The helper ended the session. |
| `HelperDisconnected`, no session (the helper left while the request was open, whatever was answered) | The helper left before a session began. The invite cannot be used again. (*Der Helfer ist gegangen, bevor eine Sitzung begonnen hat. Die Einladung kann nicht noch einmal verwendet werden.*) |
| `ConnectionLost` | The connection to the helper was lost. |
| `ConnectionLost`, no session | The connection to the helper was lost before a session began. The invite cannot be used again. (*Die Verbindung zum Helfer ist abgebrochen, bevor eine Sitzung begonnen hat. Die Einladung kann nicht noch einmal verwendet werden.*) |
| `HelperStalled` | The helper stopped responding. |
| `TooManyRefusals` | The session ended because too many of the helper's commands were refused. |
| `AuditFailed`, after `AuditLogUnavailable` | The session did not begin because its log could not be made. Below it, on a row of its own, what the system said. |
| `AuditFailed`, otherwise | The session has ended. Its log could not be completed. (*Die Sitzung ist beendet. Ihr Protokoll konnte nicht vollständig geschrieben werden.*) No cause is named: the host core puts this reason in place of any other if the log cannot be closed. |
| `AuditFailed`, otherwise, no session (the window took neither the session nor the reason) | No session began, and the log could not be completed. (*Es hat keine Sitzung begonnen, und das Protokoll konnte nicht vollständig geschrieben werden.*) |
| `HostClosed` | The session ended because this window could no longer show what happens. |
| `HostClosed`, no session | No session began because this window could no longer show what happens. (*Es hat keine Sitzung begonnen, weil dieses Fenster nicht mehr zeigen konnte, was passiert.*) |
| No reason, or one that cannot be (`TooManyRefusals` or `HelperStalled` without a session), or a host that closed without a word and without being told to | The reason is an error in this program. (*Der Grund ist ein Fehler in diesem Programm.*) |
| Spent: `Denied`, the model sent `Deny` | You refused the connection. The invite cannot be used again. |
| Spent: `Denied`, the model sent `Disconnect` while the request was open | You disconnected. The invite cannot be used again. |
| `HostDisconnected`, no session, not spent as a refusal (nothing the host core does if every event is heard: it says that the session is active before it looks at whether it was told to end), the model sent `Disconnect` while the request was open | the same |
| Spent: `Denied`, the frame watch or a full channel to the window ended the host while the request was open, and nothing was answered before | the `HostClosed` sentence for no session |
| Spent: `Denied`, no `Deny` or `Disconnect` sent while there was time, and the time over (a code sent at the last moment is no cause: a wrong one is spent as `WrongCode`) | The request was not answered in time. The invite cannot be used again. |
| Spent: `Denied`, anything else (nothing the host core does today; the sentence is the default, so that a cause added later is never called the person's doing) | The connection was refused. The invite cannot be used again. |
| Spent: `WrongCode` | The code did not match. The connection was refused and the invite cannot be used again. |
| Spent: `TooManyFailures` | Too many failed attempts to connect. The invite cannot be used again. |
| Spent: `Expired` | The invite has expired. Nobody connected. |
| `RelayFailed`, refused access | The relay did not accept this program. Ask the person helping you for a new setup text. (with "Settings") |
| `RelayFailed`, other | The connection to the relay could not be made: {reason}. |
| Spent: `HostClosed` | No sentence of its own: after "Cancel" the Start screen; after `RelayFailed` its sentence; otherwise, after the frame watch, and always once a helper has asked, the `HostClosed` sentence above |
| `Host::start`: `AuditDir` | The folder for the log cannot be used. (*Der Ordner für das Protokoll kann nicht benutzt werden.*) Below it the folder and what the system said, on rows of their own. |
| `Host::start`: `Runner` | The folder for the helper's commands cannot be used. (*Der Ordner für die Befehle des Helfers kann nicht benutzt werden.*) Below it what the system said. |
| `Host::start`: `Randomness` | This computer gave no random numbers, so no invite can be made. (*Dieser Computer hat keine Zufallszahlen geliefert; es kann keine Einladung erstellt werden.*) |
| Not closed within 30 seconds | This program did not finish closing in time. Check that nothing the helper started is still running. |

The host core does not say why it spent an invite as `Denied`; the model knows what it sent, and of that the first counts. Its clock starts later than the host core's: the request can wait up to `EVENT_SEND_TIMEOUT` (5 seconds) for its place among the events. So the time counts as over from 5 seconds before the end of the countdown. If one of the two last events is missing, no cause is guessed: without `InviteSpent` an unanswered request reads "The connection was refused.", since it can have been a wrong code, and a spend reason that is no refusal is never called one.

**The order.** One function makes the sentence, and takes the first of these that applies: without a session, a spend reason that names the cause (a wrong code, too many failures, expiry, and a refusal, of which the model knows whose it was); an end reason that names the cause (the helper, the connection, events nobody took, the audit log, and the two only a session has); without a session, a log that could not be made, also before its end reason is heard; without a session, a host that is spent as `HostClosed` after a helper has asked, which it is only if nobody took its events, whatever the person pressed; what the model did to end the host, by the person or by the frame watch; what is left of the host core's words (a refusal heard only as the end of the connection, and a host that closed without being told to, which it does if nobody takes its events); and last the error of the program. What the model did comes before a `HostClosed` without a request, because a host that is told to end before a helper has signed in says `HostClosed` too.

**If the driver fails** (its task ends, by a panic or with the runtime), the app disconnects the host, nothing can be started any more, and the end screen says only what was heard, by the same function. Events can be lost then, unless the host had said how it ended or was closed already. Every end screen then has one line more, also the one of a host that did not close in time, since "New invite" stays disabled: "This program has had an error and cannot create another invite. Close it and open it again." (*In diesem Programm ist ein Fehler aufgetreten. Es kann keine neue Einladung mehr erstellen. Schließe es und öffne es neu.*) It stands apart from the reason, which it neither replaces nor explains, and never without such a failure. Otherwise an end screen that was made of the end that was heard stays word for word, also the one the frame watch put up, which was made again with each cause that was heard. Any other is made of what was heard. For that one:

- The summary is shown only if nothing of the session can be missing: its end was heard, or the host was closed.
- A session is spoken of if one was heard to become active, and also if events are lost, the code was sent and nothing said what came of it: "No session took place" could be untrue then, so the heading is "The session has ended" and the line about access, once the host is closed, "Nobody has access to this computer through reachshell any more." With a log that could not be made there was none.
- The reason is what was heard, in the order above; a cancel stays "You disconnected.", a refusal "You refused the connection.", a window that could not show what happens its sentence, and with nothing known it is the error of the program.
- After a cancel before any invite was on the screen the sentence is "You disconnected." alone, under "No session took place": there is no invite to speak of.
- The line about access comes once the host is closed, and "Closing took too long" stands as for any host.

`crates/reach-app/src/ended.rs` has the table of every kind of end with the failure before, between and after its events, as a test.

### Every event, and what the window shows

Nothing terminal mode shows is missing. The column on the right names what the terminal does where the window differs.

| `HostEvent` | The window | Terminal mode |
|---|---|---|
| `LeftoversRemain` | A note on the invite screen and as the first rows of the live view: a sentence of the program, and under it the directory, the first entry and the reason, each on a row of its own | one line |
| `CleanUpUnavailable` | The same place: "Files of earlier commands are not cleared away, because the file system cannot lock files:" and the directory on its row | one line |
| `RelayConnecting` | Invite screen without an invite: "Connecting to the relay" and beside it, in a widget of its own, the host and port | one line |
| `RelayUnreachable` | Before the invite: the reason in its place, "Still trying", "Cancel". After it: a notice above the invite, which stays | one line |
| `RelayRestored` | The notice goes | one line |
| `InviteReady` | Invite screen: warning, invite, countdown from `expires_in` | warning, then invite |
| `ApprovalRequested` | Approval screen. The window comes to the front and asks for attention in the task bar. The event has no candidates any more | request and prompt |
| `SessionActive` | Live view, with the path of the audit log (see "Changes to the host core") | "Session active. …" |
| `CommandStarted` | A command entry, the text whole. Over 4 KiB it is announced before and after with bytes and lines | the same |
| `CommandOutput` | Rows under its command, up to the bound; the first byte over it puts "the rest of its output is not shown here" | the same, with 64 KiB |
| `CommandFinished` | The end row with the duration. `output_skipped` over 0: "bytes of output missing above, because this window could not keep up: {n}". Bytes over the bound: "further bytes of output that are not shown: {n}" | the same |
| `TransferStarted` | A transfer entry | the same |
| `TransferFinished` | Its end row. `Failure::Mismatch` reads "it was cut short, or the content is not what was announced"; the other reasons are translated from the closed set, not from their English line | the same |
| `InfoSent` | The information row | the same |
| `RelayFailed` | Ended screen, the two relay rows above | one line |
| `AuditLogUnavailable` | Its reason is kept for the first `AuditFailed` sentence | one line |
| `SessionEnded` | Commands still open get their rows closed, as "stopped"; a transfer still open says "The session was over before the end of this transfer was reported." (*Die Sitzung war vorbei, bevor das Ende dieser Übertragung gemeldet wurde.*), since it can have been whole. What begins after that (its begin was on its way) is shown as ended at once. The reason is kept; the screen waits for `InviteSpent` | the same |
| `InviteSpent` | Ended screen, with the sentence chosen as said under screen 6. After "Cancel": Start. Nothing if no invite was ever shown | one line, or none |

| What the front end sends | When |
|---|---|
| `Decision::Code(code)` | "Allow connection" or Enter with six digits on the approval screen |
| `Decision::Deny` | "Deny" |
| `HostHandle::disconnect` | "Disconnect", "Cancel", closing the window, a signal, the frame watch |
| nothing | every other moment; the host core ignores a decision nobody asked for, and the model sends none |

Lines of terminal mode that have no event: "Disconnecting." becomes the disabled button "Disconnecting …"; the screen that fell behind or holds too much becomes the `HostClosed` sentence; the refusals for no terminal and a narrow one have no counterpart, since the window has a minimum size; the line where root's log is has none, since the app does not run as root on Unix.

### Changes to the host core

The decision is that nothing about the security core changes. Two changes that do touch it were the user's to allow, and are allowed: the candidates leave it (screen 4), and the command files of an elevated host are hardened (its own section). Apart from those, nothing touches authentication, approval, the invite, the runner or the audit log. The window needs three things of the surface around the core that terminal mode does not (*author's calls*):

1. **A kind for relay trouble, from `reach-tunnel` up.** `ConnectorError::Unavailable(String)` is made from `TunnelError`, whose `Unreachable(String)` and `Protocol(String)` hold only English text, some of it variable (an HTTP status, an `io::ErrorKind`). A German window cannot show that. So `reach-tunnel` gives each of its failures a kind (name not found, certificate not trusted, not a relay, no connection, no answer in time, too many connections, other), `ConnectorError::Unavailable` carries it beside the text, and `Display` of both stays to the letter, so terminal mode prints what it prints today. The tests of `reach-host` and `reach-term` that build these errors change their constructors, not their expectations.
2. **The path of the audit log.** No event says where the log of this session is, and the end screen has to. `SessionActive` gains `audit_log: Option<PathBuf>`: `reach_host::serve` can run without a log and sends the event too; `Host::start` always gives the path. Terminal mode ignores it.
3. **A disconnect that is not async.** `HostHandle::disconnect` is an `async fn` whose body waits for nothing. The app has to call it where no runtime can be entered: in a panic hook and when the process exits (see "The window's life"). `HostHandle::disconnect_now` is that body as a plain function, and `disconnect` calls it.

Beside these, the per-user directories (`config_dir`, `state_dir`) move from the `platform` module of `reachshell` into `reach-host`, next to `system_directories`, so that both executables have one definition of where files are. `reachshell host` without `--no-gui` no longer says that the window comes later; it names `reachshell-app`.

### Untrusted text in a window

The helper's label, a command's text, output, a transfer's path, and the names in `LeftoversRemain` are untrusted. A window is not a terminal: nothing in it interprets escape sequences. What remains of threat 24 is a text that looks like the program's own, hides what runs, reorders its surroundings, floods, or spells a code. (*Author's calls.*)

- **One way in.** All of it becomes `Shown` in `reach-app`, through `reach-text`, when the event arrives. `reach-gui` cannot make a `Shown` and draws nothing else of foreign origin. Controls, bidi controls and invisible characters become U+FFFD, combining marks beyond two as well, bytes that are not UTF-8 as well. A tab is four spaces in output; in a command's text every carriage return and odd space is a sign; in a path also every tab, newline and space at the end (after the sign of a newline a new row begins, as in terminal mode; only a name inside a sentence's row stays one line). These are terminal mode's rules, and after the split of `Block` they come from the same code.
- **No isolates.** Terminal mode wraps untrusted text in bidi isolates, because a terminal may reorder. The window puts none in: they are themselves characters that are not shown. Instead every piece of untrusted text is laid out on its own, in its own widget, so that whatever a toolkit does with direction stays inside that piece. `egui` lays text out left to right today. Whether that changed is looked at with each upgrade of `egui`, and the change description says so.
- **Program and foreign text never share a piece of text.** A sentence of the program is a translated constant with numbers of the program's own in it, and nothing from outside is ever put into it. Where the two stand together, the foreign value is a widget of its own beside the constant: the label after "Connected to" and before "(not verified)", the relay's host and port after "Connecting to the relay". A path, a name from the file system and a text the operating system wrote get a row of their own under the sentence. So no foreign text can end a sentence of the program, start one, or reorder it.
- **Rows of the live view have a margin the program draws:** `>` for a line of a command's text or a path, blank for output, `!` for standard error, `+` for the rest of a line the model cut, `^` for what follows a lone carriage return. A hash and what the system said have a blank one, and no row of foreign text is without. A row the toolkit wraps has on each further line the sign of its kind and `+`, as terminal mode has (`>+`, `!+`, and `+` alone for output), also where its first line is above the view. So a line without a sign is a line of output that begins there, and blanks in a command cannot bring a part of it to a line that looks like output. `+` and `^` do not say in what a line goes on, and output that begins with a carriage return stands right below the command's text: so the model says of every row whether it is of a text, of output or of standard error, and the window draws that too, at least by its colour. So a line of the text, a wrapped rest and a row of the program cannot be taken for one another: terminal mode's three markers, in a margin.
- **A command's text is always whole**, however long: it is what runs. The model cuts a line of more than 1024 characters into pieces, so that no single widget is unbounded. Over 4 KiB the command is announced before and after, as in terminal mode.
- **Output** is shown up to 256 KiB for each command, both streams together, the first bytes; the rest is counted and announced. Terminal mode has 64 KiB; a window can be scrolled and takes more.
- **What is kept.** An entry keeps its text as one buffer of the bytes that are shown, with the offset of each row beside it. It counts as: the bytes of the buffer, 4 for each row, and 256 for the entry. The live view holds at most 96 MiB of that (`VIEW_KEPT_BYTES`). Over it, the oldest entries that have ended go, whole, and one row at the top says how many and that the audit log has them. The notes about files of earlier commands stand above it, count too and never go, since the log does not have them. A sentence of the program counts nothing of its own: it is made when it is drawn, from what the 256 bytes of its entry hold. An entry that still runs never goes, and a command's text is never cut. That this always fits is arithmetic, not hope:
  - One byte of a command's text costs at most 7: a lone carriage return is a sign of three bytes and a new row of four. (A tab is four spaces, a newline a row of four, a control character a sign of three; the cut at 1024 characters adds one row for at least 1024 bytes.) A text of 1 MiB is at most 7 MiB.
  - One byte of output costs at most 8: 4 for itself (a tab, or a newline's row; a byte that is not UTF-8 is a sign of three), and 4 more because a change between standard output and standard error starts a row, which a command can force with every byte. 256 KiB shown are at most 2 MiB.
  - Each text also costs one first row, a name one more for an empty last line, and the cut at 1024 characters one row for each 1024 characters: under 1/256 of the text, and in the assertion.
  - A path of 4096 bytes is at most 28 KiB, less than a command, and a transfer takes a place a command could have.
  - So the 8 places hold at most 8 × (7 + 2) MiB = 72 MiB, and a little for rows and entries. 96 MiB leaves over 23 MiB for what has ended. A compile-time assertion states the sum from `MAX_CONCURRENT_COMMANDS`, `MAX_COMMAND_LEN` and the two constants of the window, and the property test feeds texts of carriage returns, tabs and newlines, and output that changes stream with every byte.
  - This is what the model holds, by length. The buffers of an entry that runs have room to grow, so they can take up to twice that; it is given back when the entry ends. Beside it are the host core's 16 MiB of waiting events and what the toolkit lays out of the visible part. The counts in the bar and on the end screen are not affected by what goes.
- **Cost of a frame** is bounded by what is visible, not by what is kept. How (row heights kept per width, `ScrollArea::show_viewport`) is the builder's.
- **Never outside our own widgets.** Untrusted text does not go into the window title, a system dialog, a notification or the clipboard by the program's doing. The title is one of three fixed texts in each language: `reachshell`; `reachshell · someone wants to connect` (*reachshell · jemand möchte sich verbinden*) while a request waits; `reachshell · session active` (*reachshell · Sitzung aktiv*). (A person may select rows of the live view and copy them; that is their act, and what they get is the sanitised text.)
- **The label** appears on three screens, each time with "not verified", never beside the code boxes.
- **Missing glyphs.** The built-in fonts cover Latin, Greek, Cyrillic, Armenian and Georgian, and many signs such as arrows, lines and blocks. A character they lack is drawn as a box, visibly, never as nothing. A command in a script the fonts do not have is therefore not readable in the window; the audit log has it. Stated in the threat model as a limit of this milestone.

### The window's life, against the invariants

(*Author's calls*, each against decision 12, the rule that the host program never runs hidden, and against invariants 5 and 6. What an undrawn window means for a session is *decided by the user*.)

**How the kill is guaranteed today, and what the window relies on.** Three things end the kill group. `HostHandle::disconnect` kills first, before it tells the host core anything. The host core's task kills when it ends, and `Runner` kills when it is dropped. All three need the process to be alive and running its code. Beyond them, on Windows every command is in a Job Object that closes with the host program *however* it ends. On Unix there is no such thing: threat 12 says that a host program killed by a signal or aborted leaves its commands running, and that front ends must turn a signal into an orderly end. Terminal mode does that with its signal handlers, registered before the invite exists. A window has more ways to end than a terminal program, so the app has more to catch:

| The app ends by | What kills |
|---|---|
| "Disconnect", "Cancel", the close button, the frame watch | the driver calls `disconnect`, then waits for `closed` |
| `eframe::run_native` returning, for any reason | `main` disconnects and waits up to 30 seconds before the process ends |
| The event loop's exit callback (`eframe::App::on_exit`) | the same, in the callback, blocking |
| `SIGINT`, `SIGTERM`, `SIGHUP`, `SIGQUIT`, `SIGTSTP` (Unix; the list of `reachshell host`) | the driver disconnects, the window closes in order; a second signal ends the program at once |
| A panic on any thread (a dependency's; the project's code has none) | a panic hook, set before the window exists, calls `disconnect_now`, writes to standard error where the panic was and not what it said, since that can quote foreign text or a secret (so the earlier hook is not called; terminal mode says it in the same words), waits a second at most for that, and ends the program with exit code 101, also for a panic that the runtime would catch. Nothing after the hook is relied on. On macOS a panic in a frame that the run loop started was seen to run the hook and the `atexit` functions and to exit; by the toolkit's source one from `drawRect:` or an input callback may abort, without `atexit`. The kill is therefore in the hook |
| The process calling `exit` without returning to `main`: Quit in the macOS menu or Dock and log-out there (`terminate:`), a lost X11 connection | a function registered with `atexit` (Unix, one `unsafe` call in the `platform` module) calls `disconnect_now`. The audit log then has no last record and reads as not closed |
| Log-off and shut-down on Windows, which reach a window program as messages `winit` does not hand on; the task manager | the Job Objects. The audit log has no last record |
| `SIGKILL`, an abort without a panic, a crash in a graphics driver (Unix) | nothing. This is threat 12's residual risk as it stands today for `reachshell host`, and stays |

Each row but the last two has a test (see "Tests"); Quit on macOS is also in the manual session, because whether it goes through `on_exit`, `exit` or both is not known here.

- **A host core exists only behind a window.** `Host::start` is called in one place, as the effect of "Get help" or "New invite", which only a window that is drawn can produce. If the window cannot be created, `eframe` returns an error before any of that: on Windows a system message box says so, elsewhere a line on standard error, and the program exits with 2.
- **The window is built visible and makes itself visible.** One function makes the `ViewportBuilder`; it never sets it invisible, minimised or without a task-bar entry, and a test holds it to that. That is not enough: a shortcut set to "run minimised", or a launcher that passes a hidden show state, can override the first show on Windows. So the first frame's effects are `Visible(true)`, `Minimized(false)` and a request for focus, once, whatever the builder said; and since a host starts only by a click on a drawn screen, a launcher cannot have a host without a person at a visible window. Afterwards it does this for an approval request only, because nothing can go on without the person; otherwise where the window is is the person's business. `deny.toml` bans the tray crates (`tray-icon`, `ksni`), so that one cannot arrive unnoticed.
- **Where the window opens.** On Windows in the middle of the main screen, because the system's own choice can put the bottom row, with its buttons, behind the task bar (seen on a desktop of 1280 × 800, VM, 2027-01-01). The builder names the size, 800 × 600 points, because the toolkit makes only a named size no larger than the screen; without that the title bar would be above the edge of a screen lower than 600 points. On a screen on which the bottom row would be behind the task bar all the same, the first frame maximises the window, after it was shown (revised 2027-01-01, when the row was seen hidden at 125 % and 150 % on that desktop, and a maximised window showed everything). What counts is the work area of the screen that the window has opened on, asked of Windows in the first frame: if any of the window is outside it, behind the task bar at whichever edge or off the screen, it is maximised. If Windows does not say, it is a calculation: the window in the middle of the whole screen, 39 points for its title bar and border, and a task bar of 48 points at the bottom, which comes to every screen lower than 774 points. 1280 × 800 is 800 points at 100 %, where it is not maximised, 640 at 125 % and 533 at 150 %, where it is. Known limits: who restores the maximised window gets the usual size, with its bottom row behind the task bar on such a screen (seen at 125 % and 150 %, VM, 2027-01-01), and maximises it again to reach that row; "Disconnect" is at the top and stays in sight. A task bar that hides itself leaves the whole screen free and covers the bottom row only while it is out. Below about 560 points even the maximised window may not show all by calculation, since it is never lower than 480 points without its title bar; at 533 points it was seen to. With several screens the toolkit limits the size to the largest and not to the main one, on which the window opens; that one is what counts here, so a low main screen has the window maximised also beside a higher one (not seen on a desktop). On macOS and Linux the system places it.
- **Closing is disconnecting.** A close request, in any state with a host, is `Action::CloseWindow`: the window stays and says that the session is being ended (see "Closing" under the screens), the driver disconnects (which kills first), and the window closes when the host core is closed. After 30 seconds (`CLOSE_TIMEOUT`, terminal mode's) without that it says that closing took too long, and the next close ends the program. There is no "really close?" question: a way out must not ask.
- **Events are taken whether or not the window draws.** A window that is minimised, covered, on another workspace or behind a locked screen is not drawn on every system. The driver takes events on its own task and the model keeps them, so the host core's 5 seconds never run out because of that.
- **An undrawn window** (*decided by the user*). The app never hides itself. A person may minimise it, cover it, switch workspace or lock the screen, and the session goes on: that is what a person does who puts another window over a terminal, and invariant 5 already says that a terminal is all the program can check. The app stays in the task bar or dock with "session active" in its title, has no tray icon to go to, and what happened meanwhile is in the view when the person looks again. It raises itself for an approval request. While the window is away, neither the live view nor Disconnect is before the person's eyes; that is the cost, the same as a covered terminal's, and the threat model says it. Only a window that should draw and does not for 10 seconds ends the session.
- **The frame watch.** A window that *should* draw and does not is no live view: a hung window thread, a lost graphics device. Each frame tells the model the revision of the model it has drawn (a counter that every event raises; whether a row is in view does not matter) and what the system says of the window (minimised, hidden, covered, where it says so). If something that says what happens (session active, a command or transfer started or finished, information sent, the approval request) is in a revision that has not been drawn 10 seconds after it arrived (`VIEW_DEADLINE`, terminal mode's), `tick` returns `Disconnect` and the end screen has the `HostClosed` sentence. So does a full channel to the window, at once, if the window is asked to draw and has drawn since it last came back: one that filled while it was away says nothing. While a session is active a frame is owed as such: if none comes for 10 seconds, whatever its revision, the session ends too, since one command can go on writing for as long as a session lasts. Output alone owes no frame of its own revision, so that a window that draws, but always a little behind, keeps its session; terminal mode is stricter there. A frame is owed only while the system asks the window to draw; how each system says that, and that Wayland reports no minimising at all, is on the list to verify, and the watch is built on "the system asked for a frame and none came", not on "is minimised". Once a window is reported away, a window thread that then hangs is not noticed until the window is asked to draw again, nor is a full channel taken for one; accepted. What keeps a window in sight from drawing is no excuse: on Windows an open window menu, and a button of the title bar that is held, kept the toolkit from it and so ended the session. The window is now drawn from outside the toolkit's loop while the menu is open, and takes the press on such a button itself (added 2027-01-01). Known limits: to slide off such a button and back does nothing, where an ordinary window counts it, and a button that was left while it was held can stay lit until it is let go. On a Windows that does not say where its buttons are (`WM_GETTITLEBARINFOEX`), or says another place than that of the press, the press is left to Windows, and the button works on a click. While such a button is held, either the window is drawn from outside, as with a menu, and the session goes on in sight, or no frame comes and the frame watch ends the session; which of the two was not tried with a session. A press during which the window moves or changes its size does nothing, and the next one works. The choice of layouts of Windows 11 over maximise lies over "Disconnect" while it is open, like any other window on top. Not tried: Windows 10, which is the oldest that the app is meant for, a locked screen, two screens, touch, pen. **Proposed, and not built, since the signal was seen on GNOME (ADR 0015); still to be confirmed by the maintainer:** if on Wayland no signal tells "not asked to draw" from "hung", the app runs through X11 (XWayland) on Linux, if that gives the signal; if neither does, the frame watch is off on that system, and this document, the threat model and the app's Settings say so in plain words. The driver ticks once a second; a gap of more than 5 seconds between two ticks means the process itself may not have run (sleep, a stop signal). That time is not counted, except for its begin, up to 5 seconds, if the window says in them that it goes away, since the program ran until then; and it gives nothing back of what was counted before: otherwise a gap now and then, which the load of a command can cause, would keep a hung window's session. Time in which the window is away is not counted either. When it comes back, what is owed and not late yet gets the 10 seconds afresh, once; if it goes and comes again without paying, the count goes on. So whatever is owed is late before 20 seconds of counted time, at whatever moments the window goes and comes, and the first tick after that ends the session, also if the window is away at that tick. What remains: if every tick comes more than 5 seconds after the one before, nothing is counted and the watch ends nothing. The ticks therefore never wait for the window. The watch ends the session by `disconnect`, which kills first; the audit log says that the front end could not show the session (since 2027-01-01; before, that the host disconnected), and the screen says why. Closing the event channel instead would end it too, since the host core watches for that, but the log would say that the front end stopped, and the kill would wait until a task of the runtime comes to it, while `disconnect` kills in the call.
- **One instance for each user.** The app holds a lock on `reachshell/app.lock` in the configuration directory (`File::try_lock`, in the standard library). A second start shows a window that says reachshell is already open, and nothing else. On a file system that cannot lock, the app starts all the same. Two invites on one screen confuse; this is not a security rule, and `reachshell host` may still run beside it.
- **Sleep.** Nothing special. After waking, the host core finds a dead connection by its keepalives within about a minute, and the end screen says the connection was lost. The countdown of the invite uses the clock the host core uses.
- **"New invite"** starts a new host with the setup that is in force, once the old one is closed. An invite appears only by a click: an expired one is not renewed by itself, so that a window left open does not hold a place at the relay for ever.
- **No click lands on something else.** Screens follow each other at moments that whoever holds the invite can choose, and "New invite", "Cancel" and "Allow connection" lie in one place. So on a screen that is new, "Get help", "New invite" and "Allow connection" (Enter in the code boxes too) ignore a press that begins in the first second, the same second for which the code boxes wait; also after the person's own start, if that host is over at once. They are not shown as disabled. A way out ("Cancel", "Deny", "Disconnect", "Close") works at once, with one exception: "Cancel" and "Close" are not pressed by the second press of a double click whose first press brought them. That holds for 0.6 seconds, which is longer than a double click is on a system that nobody changed, in the same place and for nothing else, and never for "Disconnect" and "Deny". Every other button takes only the first press of a double or triple click, on the same screen and on the next, and a key that is held as one press: so a double click on "Continue" does not open the settings on a Start that nobody has read. On a screen that has just come they take no press at all for 0.6 seconds, because systems let a double click be slower than the toolkit counts it (Windows up to 0.5 seconds, GNOME 0.4), and the first press may have met a disabled button. Start is a new screen too when the relay that it names changes. "Allow connection" needs typed digits besides. The approval screen is a screen, not a dialog over another. "Disconnect" does not move when rows arrive.
- **Root.** On Unix the app refuses to run as root, with a line that names `sudo reachshell host --no-gui`. The rules for root's files live in `reachshell` and are not built a second time.

### Restart as administrator (Windows)

(*Decided by the user*: the control exists on Windows only, with the normal prompt, and it is built after the command files of an elevated host are hardened. The rest is the *author's call*.)

- **Where.** On the start screen only, where no host runs. So there is never a pending invite to lose, and the question of what happens to one does not arise.
- **How.** `ShellExecuteExW` with the verb `runas` on the app's own path, without arguments (since 2027-01-01 with the computer's own registry entry for programs, because one of the user's could take the app's place: threat 16). `windows-sys` is in the tree; the call is about thirty lines of `unsafe` in `reach-gui`'s `platform/windows.rs`, each block with its `// SAFETY:`. The app gives up its instance lock, makes the call, and exits when Windows says the new one started. If the person says no at the prompt, it takes the lock again and stays as it is; any other failure is shown with what the system said, on a row of its own.
- **Afterwards** the new instance is on the start screen with "Running with administrator rights" in red and no restart control. The approval screen marks the rights red and adds the sentence that the helper can change anything on this computer, as terminal mode does.
- **Another account.** If the prompt asked for another person's password, the new instance runs as that account and has that account's files: no stored setup text, so it asks for one again, unless a settings file lies beside the program. Nothing is handed from the old instance to the new one, by argument, environment or file: the first two would show the token, and the third would be an input to an elevated program that an unelevated one wrote. Accepted for this milestone.
- **Not offered** when the app is elevated already.
- **Libraries planted beside the program.** The app is started from a folder of downloads, where a browser can put a file without the person running anything. Windows looks for a library in the program's own folder before the system's, for every library that is not on its short list of known ones, and a window program loads several such late (the Direct3D libraries `d3d12.dll`, `dxgi.dll`, `dcomp.dll`, `d3dcompiler_47.dll` and, unless the shader compiler is chosen in code, `dxcompiler.dll`; what the graphics stack pulls in; `dwmapi.dll`, `uxtheme.dll`). A planted one would run inside the app, and after "Restart as administrator" with administrator rights. Three things close this, on every start and not only the elevated one:
  - The program is linked with `/DEPENDENTLOADFLAG:0x800`, so that the libraries it names itself are taken from the system directory only (Windows 10 version 1607 and later, which is the minimum here). The C runtime is linked in already, so there is no runtime library to look for.
  - The first statement of `main` is `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`, in the `platform` module, so that everything loaded by name later comes from there too.
  - Neither says anything about a library that is asked for by an explicit path. The renderer has one such way in: `eframe`'s default setup for `wgpu` reads the environment, and with `WGPU_DX12_AGILITY_SDK_PATH` and `WGPU_DX12_AGILITY_SDK_VERSION` it asks Direct3D to load its runtime from a directory named there, which a program without elevation can choose. The setup is therefore built in code and takes nothing from the environment: Direct3D 12 as the only backend, the system's shader compiler (`Fxc`), no such runtime, and nothing from `WGPU_BACKEND`, `WGPU_ADAPTER_NAME` or `WGPU_POWER_PREF` either.
  - Tests: the workflow reads the flag out of the built program (`dumpbin /loadconfig`); a test on Windows puts a library of its own beside a test program that has made the call and sees that loading it by name fails; another prints the renderer's setup with those variables set and without, and sees no difference.
  - What remains: a library that some part of the system loads into the process by a full path of its own choosing (a graphics driver, a shell extension) is the system's; and whoever can write the folder can replace the program itself, which the prompt then elevates. That is a program of the same user tampering with the app, as threat 16 says of the host program, and no manifest or flag helps against it. The prompt names an unsigned program by its file name until milestone 4 signs it.
- **Threat 19.** An elevated host on Windows is hardened first; see the next section. The button is the slice after it.

### Command files of an elevated host

> **Written after the approval of the rest.** The user decided that the gap of threat 19 is closed within this milestone, before "Restart as administrator", and has since approved this section with its parts A, B and C, including that A applies at every level, that C takes a per-user `pwsh` away from an elevated host, and that one more `platform` module gets `unsafe`. An independent reading then corrected A, B and C; those corrections are in the text. **Part D was proposed after that, and the user has decided for it** (2026-12-29); on 2027-01-01 the maintainer had it taken out again. Everything else here is the *author's call*.
>
> **Changed after the final review of the milestone:** where this section names `%LOCALAPPDATA%`, an elevated host takes the profile from Windows and not from the environment, and refuses a folder that is not on a drive that Windows reports as fixed, with NTFS (threat 19, [ADR 0016](../../adr/0016-command-files-of-an-elevated-host.md)). Its settings, its audit logs and the directory in which its commands start come from the same profile. What was seen on Windows of the variables, `PSModulePath`, `AutoRun` and the installed shells that this section leaves open is in the plan's "Verified facts" (Tasks 25 and 26).

**What is there today** (`crates/reach-host/src/runner`). The runner makes a run directory `run-<16 random characters>` with a lock file beside it in `%LOCALAPPDATA%\reachshell\run`. For each command `Script::create` writes `command-<random>.ps1` (or `.cmd`, `.sh`) there, closes it, and starts the shell with the file's path as an argument. Output comes back through pipes. When it starts, a runner removes run directories whose lock nobody holds. Everything has the access list the profile hands down: the user, SYSTEM, Administrators. On Unix a host run by root keeps all of this under `/run/reachshell` or `/private/var/db/reachshell`, which only root can write, and asks no environment; so `sudo reachshell host` has no such gap, and nothing changes there.

**What a program of the same account without elevation can do to an elevated host today.** Under Windows' usual elevation the elevated program has the same user as every other program of that person, so the access list does not tell them apart:

1. **Change a command before or while it runs.** Rewrite or replace the file between its closing and the shell's opening; `cmd` reads its script while it runs, so there the window is the whole run. The elevated shell runs the other text.
2. **Have the elevated host remove files.** A junction that already stands where a run directory was is skipped, and a test holds that. What is open is the race threat 19 describes: another directory put in place between the look at an entry and its clearing, so that the elevated host removes up to 64 files there with its rights.
3. **Choose the shell.** `pwsh`, `bash` and `sh` are taken from `PATH`, and `pwsh` is the default shell when it is found. The user's part of `PATH` names folders the user can write (`%LOCALAPPDATA%\Microsoft\WindowsApps` on every Windows). A `pwsh.exe` put there is what an elevated host starts for every command without a named shell, wherever no `pwsh` stands earlier on the path (the machine's part comes first). This needs no race, and is the worst of the five.
4. **Read the text of commands.** Not output, which is not in a file.
5. **Stop the host from working:** remove the lock or the run directory.

Where the prompt asked for another account's password, the elevated host runs in that account's profile; none of this applies.

**The defence.**

- **A. A command file is held while it runs, at every level.** The runner writes the file, closes it, opens it again for reading with read sharing only, reads it back through that handle and compares it with what it wrote, and keeps the handle until the shell has exited. (The other order cannot work: no handle that shares reading only can be opened while the writing one is open.) While it is held nobody can open the file for writing, rename it, replace it or remove it. A file that cannot be held after a few tries (a virus scanner may hold it for a moment) or that reads back otherwise is not run: the command fails as one that could not be started, exit 125. The held handle is dropped before the file is removed, also when the run is dropped. Safe Rust (`OpenOptionsExt::share_mode`). **A is defence in depth and is not claimed to close attack 1 by itself:** between the closing and the holding a program may open the file and keep a writable mapping of it, which outlives its handle and, if Windows lets it survive the hold, changes the bytes after the compare. The task tries that, and an already open write handle, before any code; whatever it finds, for an elevated host B is what closes the rewrite, and for a host that is not elevated the other program has the host's rights anyway. *Tried in Task 23 (see "Verified facts" in the plan):* on NTFS the hold is refused while such a mapping or an open write handle exists, so neither changes a held file. What A leaves open is another thing. At any time while no command file is held, so between two commands and without hitting a moment, the run directory or a folder above it can be renamed away and replaced by a junction. The next command file is made through it, the file it leads to is what is compared and held, and the junction can be switched before the shell opens the path; only that switch has to be timed. A link in the place of the file itself is refused. B closes this for an elevated host **only if** the path that is used for the run directory, the command file and the shell's argument is the resolved path of the held folder, as B demands below; a held folder alone does not, because `reachshell` above it can still be a junction. *Built so in Task 24:* closed for an elevated host on NTFS, against programs of a lower level; still open for a host that is not elevated, where such a program has the host's rights.
- **B. An elevated host has a folder that lower levels cannot write.** It keeps its run directories in `%LOCALAPPDATA%\reachshell\run-elevated`, not in `run`. It creates that folder with a mandatory label of its own integrity level and the policies "no write up" and "no read up", handed down to what is made inside, in the call that creates it. A folder of that name that is already there is used only if it is a directory and no link and reads back with that label; otherwise the host does not start and names the folder and the reason. The folder is opened first, without sharing deletion, and everything is asked of that handle: the label check, and the making of the run directory, whose own label is read back too. The handle is held for the runner's life, so the folder cannot be swapped through its parent, which lower levels can write. **Every path that is used from then on is the resolved path of that held folder,** with no link or junction in any component: taken from the handle, or canonicalised and then shown to be the same object as the held one. The run directory, the command file and the argument of the shell are all built from it. Otherwise a program at a lower level makes `reachshell` a junction before the host starts, the host labels and holds the folder it leads to, and the junction is switched afterwards: the handle holds the folder and not the junction, and the shell would open the other file. (*Added after the review of Task 23.*) The elevated host looks at nothing in `run` and clears nothing there. This closes 1, 2, 4 and 5. "No read up" is taken here although ADR 0011 left it off the pipe: there a refused client had to read owner and label to learn why; here nobody below has anything to ask.
- **C. An elevated host takes its shells from places the system names, and runs the path it checked.** Where the system directory and the program folders are is asked of Windows (`GetSystemDirectoryW`, the known folders for Program Files), never of the environment: a program of the user can write `HKCU\Environment`. That holds for every host, also for `powershell` and `cmd`, which come from the system directory. `pwsh`, `bash` and `sh` count for an elevated host only if the file the `PATH` search finds lies, after links and junctions are resolved, under one of the Program Files folders, and not in `WindowsApps` or `ModifiableWindowsApps` there, which packages installed by a user without rights fill (*added after the review of Task 25*). The Windows directory is no such root: it has folders ordinary users can write. The resolved path is the one that is started, so that a junction cannot be switched between the check and the start. Otherwise the shell does not count: the default falls back to `powershell`, `info` lists only the shells that count, and a command that names one is refused with a line that says why (it is installed where programs without administrator rights can change it), not as a shell that is missing. This closes 3 for the shell's own file.
- **D. Built, and taken out again on 2027-01-01 by decision of the maintainer:** a command has to behave as if the person had typed it in a terminal of their own ([ADR 0016](../../adr/0016-command-files-of-an-elevated-host.md)). What follows under D is what was decided before that, and holds no longer, but for `-NoProfile` and `/D`, which stay. **Decided by the user on 2026-12-29:** an elevated host starts its shells without the variables that make a shell load code from elsewhere. The runner's rule today is that a command gets the host program's environment unchanged, but for the relay token; D changes that for an elevated Windows host, which is why it was the user's to decide. Removed from the environment of every shell it starts (names compared without regard to case):
  - every variable whose name begins with `COR_`, `CORECLR_`, `COMPlus_` or `DOTNET_` (the .NET profilers `COR_PROFILER*` and `CORECLR_PROFILER*`, `DOTNET_STARTUP_HOOKS`, and the rest of the runtime's switches, which name files to load in more ways than a list would keep up with);
  - `BASH_ENV` and `ENV`, which name a file `bash` and `sh` run first.
  - Already there, checked in `runner/shell.rs`: PowerShell is started with `-NoProfile`, so the user's profile script is not run, and `cmd` with `/D`, so no AutoRun command from the registry is.
  - **`PSModulePath` is not solved by D.** PowerShell loads a module by name when a command of it is used, and looks first in the user's `Documents`, which lower levels can write. Whether a `PSModulePath` set by the host keeps that folder out is different in Windows PowerShell 5.1 and in `pwsh`, and not known here; the task tries it, and only if one value works in both is it added. Until then this is in "what remains".
  - Without D, each of these would stay a way in that needs no race. D is one task that nothing else rests on.

**Where the shared code lives** (*author's call*, after the reading). The functions that build a label, apply it at creation and read it back exist in `reach-client`'s `platform/windows.rs` since the pipe change; C needs two more calls into Windows. They go to the `platform` module of `reach-transfer`: both cores depend on it already (the overview's dependency direction has both edges, so none is new), it already allows `unsafe` in exactly that module, and its code there already works on files by handle. So no further crate gets `unsafe`, and `reach-audit`, which parses hostile logs, stays without. The price is a name that no longer fits everything in it; when a third use arrives, a small crate for shared platform code is due, and the move is mechanical. The helpers that lower a thread's level for tests stay test code: under `cfg(test)` where they are used, not in the product.

**Invariant 11** (new, *author's call*, with its named test as `AGENTS.md` asks): on Windows an elevated host runs only command files, and only shells, that a process below its integrity level cannot change.

**What remains,** said plainly:

- The environment of an elevated host is the person's: `PATH` for the programs a command *calls* names folders lower levels can write, as in any elevated terminal. So do PowerShell modules in the user's `Documents`, which can replace even `Get-ChildItem` (seen in Task 24). The working directory, the user's home, is one more such folder; there `cmd` and `CreateProcess` looked first. *Built after the review of Task 24:* an elevated host sets `NoDefaultCurrentDirectoryInExePath` for its commands, which closes that. It adds one variable and removes none; those that D lists are handed on, since D was taken out.
- C checks the place, not the access list: a program installed under Program Files that loosened its own folder is taken.
- An elevated host loses shells installed for one user: `pwsh` from the Store or as a package by `winget` (its entry on the path is an alias in the user's profile), a per-user Git for Windows and its `bash`, Scoop and the like. The default is then Windows PowerShell 5.1, with other syntax and encoding; the helper sees it in `info` and in the refusal's line.
- Where the prompt is switched off, or for the built-in Administrator, every program runs at the high level: B and C then protect nothing, and C still takes shells away.
- The app itself, the device key, the stored setup text and the audit logs are files of the same account that lower levels can write (ADR 0011 says so of the helper's). A program that can replace `reachshell-app.exe` before the prompt gets elevated with it. The directory of the audit logs can be swapped for a junction before a session.
- An integrity label is no boundary Microsoft promises between the programs of one administrator. This hardening removes the paths that are ours; it does not make an elevated session safe on a machine that runs hostile programs as the same person, which the trust assumptions leave out of scope.
- Anyone at the lower level can keep elevated hosts from starting by making a plain `run-elevated`. That fails closed.
- Unix is unchanged, and so is its residual risk: `sh` and `bash` from root's `PATH`.

**Tests,** each guard seen red with the guard removed:

| Guard | Test | Where |
|---|---|---|
| The file is held until the shell exits | `a_command_file_cannot_be_written_renamed_or_removed_while_it_runs` | `reach-host`, Windows, any level |
| The file is read back and compared | `a_command_file_changed_before_it_was_held_is_not_run` (a hook under `cfg(test)` between closing and holding changes the file) | `reach-host`, Windows |
| A link in the place of the file is not followed | `a_link_in_the_place_of_a_command_file_is_not_run` | `reach-host`, Windows |
| The elevated parent is another folder, with the label | `as_elevated_the_command_files_are_in_a_folder_labelled_with_this_level` | `reach-host`, Windows, elevated |
| An existing folder without the label, or a link, is refused | `as_elevated_a_folder_without_the_label_is_refused_and_named`, `as_elevated_a_link_in_its_place_is_refused` | the same |
| The path in use is the resolved one of the held folder | `as_elevated_a_junction_above_the_folder_that_is_switched_changes_nothing` (`reachshell` is a junction, switched between the hold of the command file and the start of the shell) | the same |
| No real folder above it can be exchanged, also between two commands | `as_elevated_no_folder_above_can_be_renamed_while_the_host_is_idle` | the same |
| The place it really is in is inside the profile | `as_elevated_a_junction_out_of_the_profile_is_refused` | the same |
| The run directory has the label | `as_elevated_a_run_directory_without_the_label_is_not_used` | the same |
| The parent is held from the check on | `as_elevated_the_folder_cannot_be_swapped_after_it_was_checked` (a hook between check and use tries to rename it away through its parent) | the same |
| Lower levels cannot write there | `as_elevated_a_lowered_token_cannot_create_or_change_a_command_file` | the same |
| An elevated host clears nothing in `run` | `as_elevated_nothing_is_removed_from_the_folder_of_other_levels`: a real left-behind run directory with a file in `run`, and the file stays | the same |
| Places come from the system | `the_system_directory_is_not_taken_from_the_environment` (`SystemRoot` and `windir` set to a folder of the test: `powershell` and `cmd` are still the system's) | `reach-host`, Windows |
| A command gets the environment of the host as it is, but for the relay token | `a_command_gets_the_environment_of_the_host_as_it_is` | `reach-host`, every system, elevated or not |
| Shells of an elevated host | `an_elevated_host_takes_no_shell_from_a_folder_of_the_user`, `the_windows_directory_is_no_root`, `the_path_that_was_checked_is_the_path_that_runs` | `reach-host`, unit |
| Invariant 11, through the full stack | `invariant_11_an_elevated_host_runs_what_it_wrote_with_a_shell_of_the_system` | `reach-e2e`, Windows, elevated |

Tests named `as_elevated_…`, and the test of invariant 11, follow the rule for `as_root_…`: they skip themselves visibly where the process is not elevated, and the Windows job of CI, whose runner is elevated, sets `REQUIRE_ELEVATED_TESTS` and fails if none ran.

**Documents.** Threat 19: the gaps as closed, the tests by name, and the list above as what remains; its sentence "nothing here hardens either" goes. Invariant 11. Overview, "Commands": where the command files of an elevated Windows host are, that a file is held and read back, where shells and the system directory come from, and with D the sentence about the environment. testing.md: the `as_elevated_…` rule and the new `cfg(test)` hooks. ADR 0016, "Command files of an elevated host are held, labelled and run by shells of the system", with the options not taken: a folder under `%ProgramData%` (anyone may create there first), an access list instead of a label (the two levels have the same user), the label alone, and handing the text to the shell on standard input (PowerShell reads a script from there line by line and differently from a file, and `cmd` cannot).

**Stop-and-ask.** Nothing here is on the list of `AGENTS.md`: no relay, no hidden mode, no cryptography, no invariant test weakened, `unsafe` only in a `platform` module that has it already, no new dependency. A, B, C and D are approved.

### Set up command line

*Decided by the user*: Settings has the button, and real installers are milestone 4. How much the button does in this milestone is the *author's call*, and it is the smaller version, said plainly: with "Give help" not in the window yet, the button serves a helper who downloaded the app and wants `reachshell` in their terminal. That is worth a copy and, on Windows, one registry value. It is not worth editing people's shell start files.

- **Where the command-line program comes from.** It is shipped beside the app in the same download: Windows `command-line\reachshell.exe` in the folder (so that the top of the folder has one program to double-click), macOS inside the bundle, Linux in the archive. Embedding it in the app was rejected: the build would have to order two executables, and a program that writes another program out of itself is what endpoint protection looks for. Without the file beside it, the button is disabled and says why.
- **The copy.** Written beside the target and renamed onto it, never through a link at the target (a link there is replaced, not followed). A `reachshell.exe` that is running cannot be replaced on Windows; the panel then says so with the system's reason and changes nothing. Whether the download's mark (quarantine on macOS, the zone mark on Windows) travels with the copy, and what the system then says at the first start from a terminal, is on the list to verify; the panel says what was found.
- **What is asked first.** A panel that says exactly what will happen, with the paths, and "Set up" and "Cancel". If a `reachshell` is at the target, it says that it will be replaced.
- **Windows.** Copy to `%LOCALAPPDATA%\Programs\reachshell\reachshell.exe`; append that folder to the user's `Path` in `HKCU\Environment`, at the end, so that it shadows nothing, keeping the value's type; tell running programs that the environment changed. No administrator rights. The registry calls are `unsafe` in the `platform` module; working out the new value from the old one is a pure function in `reach-app` with its tests.
- **macOS and Linux.** Copy to `~/.local/bin/reachshell`, mode 0755, the folder made if missing. No shell start file is edited. The panel shows the one line that puts the folder on the search path, with "Copy", and says where it goes (`~/.zprofile` on macOS). On most Linux desktops the folder is on the path once it exists.
- **Undoing.** "Remove command line" deletes the file if its content is that of the one shipped beside the app, and otherwise asks a second time, naming the file: it may not be one the app put there. On Windows it takes the folder out of `Path` if the entry is exactly ours.
- **Not offered** when the app is elevated: it would write into another account, or into the user's own with rights it does not need.
- It is the last slice of the milestone (*decided by the user*: the smaller form, last).

### Languages

(*Decided by the user*: English and German, from tables, the system's language at first, a switch in the window.)

- `enum Language { En, De }` and `enum Text { … }`, one variant for each sentence. Two functions, one for each language, each a `match` over every variant. A sentence without a translation does not compile. No translation crate.
- Numbers of the program's own go in by name (`{n}`), never by order. A value from outside is never put into a sentence; it is a widget or a row of its own (see "Untrusted text in a window").
- The first language is German if the system's language tag starts with `de`, else English. The switch stores `en` or `de` in `reachshell/language`, which is read strictly and otherwise ignored.
- The fixed English lines of the core (`Failure::line`, `ConnectorError`'s words) are not shown in German: the window translates from the enum.
- Text the operating system wrote (the reason an audit log cannot be made, a folder cannot be used) is shown as it came, in the system's language, through `in_line`, on a row of its own under a translated sentence.

## Decisions

*Decided by the user:*

1. One app for both sides, separate from `reachshell`. Milestone 3 is "Get help", whole. "Give help" is not shown until it exists, and will be managing and watching only.
2. The relay is set up by one pasted text that carries address and token; the app remembers it; the token is never shown on its own; a settings file beside the program is read as well; changeable under Settings; `reachshell` gets a command that makes the text.
3. In German the relay is called "Relay".
4. The warning stands above the invite, on the same screen.
5. Approval is the typed six-digit code, with the label marked unverified, the device fingerprint, the AI-service notice and the rights of the program. No bare Allow button.
6. One running live view. Disconnect always visible; closing disconnects. It follows the end and stops when scrolled up.
7. The end screen: the reason in plain words, a short summary, where the audit log is, "New invite".
8. English and German from tables; system language first; a switch in the window.
9. "Restart as administrator" on Windows; nothing of the kind on macOS and Linux.
10. No installer. "Set up command line" in Settings. Installers are milestone 4.
11. A layer between the host core and the window that can be tested without a window; terminal mode as it is; `egui`/`eframe`; nothing of the security core changes.
12. The host program never runs hidden.
13. The app never hides itself. A person may minimise it. It raises itself for an approval request. Only a window that should draw and does not for 10 seconds ends the session. Invariant 5 is reworded accordingly, with ADR 0015.
14. The command files of threat 19 are hardened within this milestone, and "Restart as administrator" is built after that. The section "Command files of an elevated host" is approved with A at every level, C taking a per-user `pwsh` from an elevated host, and `unsafe` in one more `platform` module (which, after the reading, is one that has it already).
15. The three candidates leave the host core.
16. The warning says "and asked for this help yourself", in both languages.
17. "Set up command line" in the smaller form, as the last slice.
18. No screen-reader support in this milestone; decided in milestone 4.
19. Before milestone 4 the helper downloads the workflow's artifact and forwards the archive. No public download of unsigned programs.

*Author's calls* (each with its reason above):

1. Three new crates: `reach-text`, `reach-app`, `reach-gui`; the state layer is `reach-app`, with no toolkit in its tree.
2. `Block` and `name_in_line` are split: the rules for characters, lines, command text and names go to `reach-text` as a pure step; columns, markers and isolates stay in `reach-term`. `Shown` is made only in `reach-text`.
3. The app is `reachshell-app` (`reachshell.app` on macOS), window title `reachshell`, bundle identifier `dev.reachshell.app`.
4. Linux: `x86_64-unknown-linux-gnu`, glibc 2.35, an archive; no terminal fallback inside the app.
5. Renderer `glow` on macOS and Linux, `wgpu` with Direct3D 12 on Windows; the version of `egui` is pinned in the first slice.
6. The app takes `--version` and no other argument, and reads no `REACHSHELL_` variable.
7. Setup text: `rss1.`, the invite's layout without the session fields, 1024 characters, its own errors, `rss` with another digit read as a newer version, and the invite codec learns to name a setup text.
8. `reachshell setup-text` takes the options and variables of `host`, and `--output`.
9. The stored paste wins over the file beside the program; both hold the setup text itself; the stored one is `reachshell/relay_setup`, owner only; a stored file that cannot be used stops the start and never falls through to the other.
10. The file beside the program is read whatever its rights; Settings says when others can read or write it.
11. The model holds no token and no verification-code candidate. The setup field is emptied with its undo history.
12. The code boxes take digits only, accept a paste of six, send nothing before the button or Enter, and take keys only after a click or one second.
13. The device fingerprint is shown whole.
14. The end sentence is chosen at `InviteSpent`: by the spend reason if the session never became active, else by the end reason. `Denied` has four sentences, `AuditFailed` three.
15. A "Starting …" state that can be cancelled, and a closing screen for the up to 30 seconds.
16. Margins instead of line markers; no bidi isolates; each untrusted text laid out on its own; no foreign value inside a sentence of the program.
17. 256 KiB of output for each command; 96 MiB kept, counted with 4 bytes a row and 256 an entry; oldest ended entries dropped with a note.
18. Untrusted text never in the title, a system dialog or a notification.
19. Closing never asks. The app shows and restores its window at its first frame and for an approval request, and at no other time.
20. A frame watch of 10 seconds, counted in revisions of the model, ends by `disconnect` a session whose window should draw and does not; the driver never waits for the window.
21. The kill is also reached from a panic hook, from `on_exit` and from `atexit`, through a new `HostHandle::disconnect_now`.
22. One instance for each user, where the file system can lock; the app refuses root on Unix.
23. "Restart as administrator" only on the start screen, by `ShellExecuteExW`; nothing handed to the new instance; libraries from the system directory only (`/DEPENDENTLOADFLAG`, `SetDefaultDllDirectories`), and a renderer setup that takes nothing from the environment.
24. "Set up command line" copies a program shipped beside the app, beside-and-rename, never through a link; Windows gets the per-user `Path` entry; Unix gets the copy and a line to add, no edited shell files; "Remove" deletes only the shipped content without asking again.
25. The audit log is shown as a path, with "Show log folder" (`explorer.exe` from the system directory, `/usr/bin/open`, `/usr/bin/xdg-open`; without the last the button is disabled; so it is on Windows for an app that runs elevated, since Explorer would take its variables from it and a program without elevation can set those, and there the screen says so and names the folder); the app opens no log file.
26. Additions around the host core: kinds for relay trouble from `reach-tunnel` up, the log's path in `SessionActive`, `disconnect_now`; the user directories defined once in `reach-host`.
27. Translations as two exhaustive `match`es; `sys-locale` for the first language.
28. `egui_kittest` as a development dependency, without pixel comparison.
29. A fuzz target for the text step of `reach-text`.
30. One branch `m3-host-app`, one pull request; the live view drawn before a host is wired to the window.
31. The shared Windows code (labels, the system's folders) lives in `reach-transfer`'s `platform` module.
32. A command file is closed, held, then compared; A is defence in depth, B is what closes the rewrite for an elevated host. The elevated folder is held from its check on.
33. Shells and the system directory are found by asking Windows, not the environment; the Windows directory is no root for `pwsh`, `bash` and `sh`; the resolved path runs; the refusal says why.
34. Invariant 11 for an elevated Windows host.
35. The window draws from a copy and never holds the model's lock while drawing.
36. "Copy path" / "Pfad kopieren" beside the path of the folder, and four sentences, by the maintainer on 2026-12-31: beside the code boxes "Klicke in die Felder und tippe dann den Code ein.", below the live view "Neue Ausgabe weiter oben, von Befehl #{n}", and for the name of the rows "Was in dieser Sitzung passiert"; and where an elevated app on Windows does not open the folder of the logs, the one in "Ended". In English as above.
37. "Forget" looks again for a setup text, and goes to Start with a usable file beside the program. After 10 seconds without an answer of the disk the person can leave the screen, and Setup, Settings and Start say so until it comes; no host starts before the answer.
38. The sentences of Setup and Settings, by the maintainer on 2026-12-31, and "a step on the disk did not finish" as the detail of an error, in English only:

   | English | German |
   |---|---|
   | This file belongs to another user of this computer and is not used. Paste your setup text again. | Diese Datei gehört einem anderen Benutzer dieses Computers und wird nicht verwendet. Füge deinen Einrichtungs-Text noch einmal ein. |
   | Other users of this computer have access to this file, so it is not used. Paste your setup text again. | Andere Benutzer dieses Computers haben Zugriff auf diese Datei, deshalb wird sie nicht verwendet. Füge deinen Einrichtungs-Text noch einmal ein. |
   | This file is saved as UTF-16. Save it as UTF-8, or make it with "reachshell setup-text --output". | Diese Datei ist als UTF-16 gespeichert. Speichere sie als UTF-8 oder erstelle sie mit „reachshell setup-text --output“. |
   | This file is not a text file. | Diese Datei ist keine Textdatei. |
   | This is a link or a folder, not a file, and is not used. | Das ist eine Verknüpfung oder ein Ordner und keine Datei. Sie wird nicht verwendet. |
   | This file could not be read. Here is the reason: | Diese Datei konnte nicht gelesen werden. Hier ist der Grund: |
   | The setup text could not be stored. Here is the reason: | Der Einrichtungs-Text konnte nicht gespeichert werden. Hier ist der Grund: |
   | The setup text could not be removed completely. Here is the reason: | Der Einrichtungs-Text konnte nicht vollständig entfernt werden. Hier ist der Grund: |
   | The disk has not answered yet. You can go on here as soon as it does. (*Decided, number 149.*) | Der Datenträger hat noch nicht geantwortet. Sobald er antwortet, geht es hier weiter. |
   | The settings file beside the program cannot be used: | Die Einstellungsdatei neben dem Programm kann nicht verwendet werden: |
   | Others can read the settings file beside the program, and an access token that is in it. | Andere können die Einstellungsdatei neben dem Programm lesen, auch einen Zugangsschlüssel darin. |
   | Others can change the settings file beside the program, and with it the relay. | Andere können die Einstellungsdatei neben dem Programm ändern und damit das Relay. |
   | On this system the program cannot tell whether its window is still being drawn. If it hangs, a session is not ended by itself. | Auf diesem System kann das Programm nicht erkennen, ob sein Fenster noch gezeichnet wird. Wenn es hängt, wird eine Sitzung nicht von selbst beendet. |
   | Relay | Relay |
   | with access token | mit Zugangsschlüssel |
   | without access token | ohne Zugangsschlüssel |
   | from your setup text | aus deinem Einrichtungs-Text |
   | from the file beside the program | aus der Datei neben dem Programm |
   | Back | Zurück |
   | Replace setup text | Einrichtungs-Text ersetzen |
   | Forget | Vergessen |
   | Audit logs | Protokolle |
   | Version | Version |

*Proposed, and decided by the user on 2026-12-29:*

- **D:** an elevated Windows host starts its shells without `COR_*`, `CORECLR_*`, `COMPlus_*`, `DOTNET_*`, `BASH_ENV` and `ENV`. It changes the rule that a command gets the host program's environment unchanged. *Taken out again by the maintainer on 2027-01-01.*

*Proposed, and not built, since it was not needed; still to be confirmed by the maintainer:*

- **Wayland:** if no signal there tells "not asked to draw" from "hung", the app runs through X11 on Linux if that gives one; if neither does, the frame watch is off on that system and the documents and Settings say so.

> **Note of 2027-01-01:** no work waits for that confirmation. The fallback was not built.

## Tests

By the layers of [testing.md](../../engineering/testing.md). The window is thin over a model that is fully tested; a few tests of the drawn window close the gap between the two.

| What | Where | How |
|---|---|---|
| Character rules | `reach-text` | The unit tests of `sanitize.rs` move with the functions they test. New: unit tests of the line step for each kind of block, and property tests (never a character that is not `printable`; the cost of a text stays under the bytes a byte that the bound assumes, with the constant for its first row). `reach-term`'s tests, its property test over `render` among them, stay where they are and pass with unchanged expectations. |
| Character rules | `fuzz/` | No target covers this code today (`helper_label` fuzzes `reach_host::ssh::sanitise_label`, which stays in `reach-host`). A new target `shown_text` feeds bytes through the `Utf8` reader and the line step of each kind. |
| Setup text | `reach-proto` | Unit: the wire form built by hand, round trip, `rss2.` and a version byte of 2 as a newer version, with and without token, at the largest size, every single changed character, every truncation, an invite pasted, chat mangling, leftover bytes, `ws://` to a public host, an unknown version, `Debug` without the token, buffers sized once. Property: `decode(encode(x)) == x`; `decode` never panics on any text nor on checksummed bytes. |
| Setup text | `fuzz/` | Target `setup_text` with seeds, and a dictionary with the prefix. Listed in testing.md and threat 13. |
| `setup-text` command | `crates/reachshell/tests/` | Output decodes to what was given; nothing else on standard output; `--output` writes UTF-8 without a mark, owner only on Unix, and refuses a file that is there; the token is in no error; exit codes. |
| The model | `reach-app`, unit | For every `HostEvent` in every screen: the next screen and the effects. The table "Every event" is the list of cases. Every row of the table of end sentences is a case, each with the order of events the host core really sends (`SessionEnded { HostDisconnected }`, then `InviteSpent { WrongCode }`). Cancel while starting. Time passed in: countdowns, the approval time, durations, the frame watch by revisions, by any frame at all while a session is active, and by counted time (gaps, a window that goes and comes), a full channel to the window. |
| The model | `reach-app`, property | Over any sequence of events and actions: it never panics; `Decide(Code(c))` is returned only on the approval screen, only for `Allow`, and `c` is the six digits typed since that request came; kept bytes, counted with rows and entries, never exceed the bound, with texts made of carriage returns, tabs and newlines among the inputs; no entry that runs is dropped and no command text is cut; a `Shown` holds only what `printable` allows. |
| Translations | `reach-app`, unit | Every `Text` in both languages is not empty and has the same names to fill in; no German sentence has "Vermittlungsserver"; no sentence is the same in both languages unless it is on a short list (`Relay`, `OK`). Completeness itself is the compiler's. |
| Settings store | `reach-app`, component | On a real disk in a directory of the test: a stored file open to others is refused (Unix), a link is not followed, a file over 4 KiB is refused, the stored one wins over the file beside, a stored one that cannot be used stops and does not fall through, a file in UTF-16 is refused with its sentence, "Forget" removes it, the written file is 0600 from creation. |
| Search-path value | `reach-app`, unit and property | Adding is idempotent, removing takes exactly our entry, other entries and their order survive, with and without a trailing semicolon. |
| The app against the real host core | `crates/reach-e2e/tests/app.rs` | The driver and the model, no window: a relay, a real host core, the real helper. A whole session with a command, both streams, a transfer each way and `info`; the end by each side; a wrong code; deny; no answer; expiry; a relay that refuses the token; a relay that is not there and comes back. |
| The window | `reach-gui`, with `egui_kittest` | Each screen state in both languages is drawn without a panic at 640 by 480, and in windows down to one point; every action the screen offers has an enabled control with its translated name, and there is no control beyond those; "Allow connection" is disabled with five digits and enabled with six; typing into the boxes produces the `Action`s, and not in the first second; after a setup text is accepted, undo leaves the field empty; the first frame asks for a visible, restored window. No pixels are compared. |
| Platform | `reach-gui`, on its system | Windows: the `Path` value round trip in a registry key of the test's own; a library beside a test program is not loaded by name after `SetDefaultDllDirectories`; the renderer's setup is the same whatever `WGPU_*` variables are set. Unix: a small program that starts a host with a command and a grandchild running and then calls `std::process::exit`, and one that panics on another thread: nothing of the command survives either. The elevation prompt cannot be automated; it is in the manual session. |
| Command-line copy | `reach-gui`, component | A link at the target is replaced and not followed; a failed copy leaves the old file; "Remove" leaves a file with other content until asked again. |
| The program | pre-release workflow | The checks listed under "The app on each system". |
| By hand | before the milestone is called done | A session on a freshly set up machine of each system, from the download, German and English; on Windows also "Restart as administrator" under the same and under another account, a remote-desktop session, and the window minimised, covered and behind a locked screen during a session. On macOS: Quit from the menu and from the Dock, and log-out, each with a command running, and a look for what survived. On Windows: the app started from a shortcut set to "run minimised". |

**Security invariants, the window's side.** The numbers are those of the threat model; the full-stack ones live in `reach-e2e`.

- `invariant_1_the_app_cannot_approve_without_the_typed_code` (e2e): for sequences of actions that do not contain the right six digits followed by `Allow`, the session never becomes active and the helper's channel is never opened. With the property test of the model above.
- `invariant_1_the_code_is_not_on_the_screen_before_it_is_typed` (e2e, since the model never receives the code and only a real handshake has one to look for): after `ApprovalRequested` and before any digit is typed, the helper's real code is in no copy of the screen the window is handed and in no text the model hands out; afterwards the typed digits are in the boxes and nowhere else.
- `invariant_5_the_window_is_built_visible_and_shows_itself` (`reach-gui`): the viewport is not invisible, not minimised, in the task bar; the first frame commands it visible and restored; later only an approval request does, and nothing ever commands it hidden or minimised.
- `invariant_5_a_host_starts_only_from_a_drawn_screen` (`reach-app`): `StartHost` is an effect of `GetHelp` and `NewInvite` and of nothing else, in any state.
- `invariant_5_disconnect_is_offered_wherever_a_helper_is_connected` (`reach-app`, and drawn in `reach-gui`): the approval screen and the live view offer `Disconnect` or `Deny`, and the invite screen `Cancel`, in every state they can be in.
- `invariant_5_a_window_that_draws_nothing_ends_the_session` (e2e): frames stop while a command runs; the session ends within the limit and the command's process is gone. Its counterpart, `invariant_5_a_window_the_system_does_not_ask_to_draw_keeps_its_session`: no frame is owed for longer than the limit while the window is minimised, and the session lives.
- `invariant_6_closing_the_window_ends_every_process` (e2e): `CloseWindow` while a command with a grandchild runs; nothing of it survives, and the audit log is closed.
- `invariant_6_an_exit_or_a_panic_ends_every_process` (`reach-gui`, Unix): the two small programs of the platform row. What no test can hold, and the threat model says so: `SIGKILL`, an abort without a panic.
- `invariant_7_the_access_token_is_on_no_screen_and_in_no_log` (e2e): a session through a relay with a known token; the token is in no screen state, no translated text, no diagnostic line and neither audit log, searched in the forms the existing test of invariant 7 uses.

Every guard gets its test seen red, as testing.md asks; the change descriptions list guard, test and observed failure. The new entry points for tests (`reach_proto` needs none; `reach-app` exposes the driver's event trait, which is its real interface) are added to testing.md's table only if one turns out to be needed.

## New dependencies

| Crate | For | Why existing code does not serve | Maintained by | `cargo deny` |
|---|---|---|---|---|
| `eframe`, `egui` | the window | ADR 0002 | Emil Ernerfeldt and Rerun | see below |
| `wgpu` (Windows) | choosing Direct3D 12 for `eframe`'s renderer | `glow` opens no window without a graphics driver; `eframe` itself chooses no backend | the gfx-rs community | MIT or Apache-2.0 |
| `sys-locale` | the system's language at first start | on macOS and Windows that is a system call behind `unsafe`, which this would otherwise add to the `platform` module twice | 1Password | MIT or Apache-2.0 |
| `winresource` (build, Windows) | icon, version and manifest in the `.exe` | compiling a resource file needs the system's resource compiler found and called | Benjamin Richner, the maintained fork of `winres` | MIT |
| `egui_kittest` (development) | drawing a screen without a window and asking what is on it | `egui` can run a frame headless by itself, but finding a control by name and role in what it drew is what this crate is | the `egui` maintainers, released with it | as `egui`; it finds controls through the AccessKit tree, for which it brings `accesskit_consumer`, in the development tree only |

Features: `eframe` with `default-features = false`, then `clipboard` and `default_fonts`; on macOS and Linux `glow`, `x11`, `wayland`; on Windows `wgpu_no_default_features`, with `wgpu` named beside it for the feature `dx12` alone. Not `accesskit`, `persistence` or anything for the web. AccessKit's core, its data types (`accesskit`, and `uuid` behind it), is in the program all the same: `egui` has it as a fixed part since 0.34. No platform adapter is, so there is no screen-reader support and no D-Bus stack; `deny.toml` bans the adapters until milestone 4 decides. `egui_kittest` without its `wgpu` and `snapshot` features.

Nothing new for: the clipboard (`egui`'s own, through `arboard`, with `eframe`'s feature `clipboard`; without it, copy and paste stay inside the program), opening the log folder (the system's file manager started by its full path with `std::process`, the folder as one argument, no shell), the instance lock (`std`), the files (`rustix`, in the tree), translations and settings (a few lines each), elevation, the library search and the search path (`windows-sys`, in the tree, with the features `Win32_UI_Shell`, `Win32_UI_WindowsAndMessaging`, `Win32_System_LibraryLoader` and `Win32_System_Registry`), `atexit` (`libc`, in the tree).

What `eframe` brings: `winit` and `raw-window-handle` (the rust-windowing group), `glutin` and `glow` (not on Windows), `wgpu` with `naga` and Microsoft's `windows` crates (Windows), `arboard` (1Password) and `smithay-clipboard`, `epaint` with its fonts, `image` with `png` for the icon, the `objc2` family on macOS, `x11-dl` or `x11rb` and the `wayland-*` and `smithay-client-toolkit` crates on Linux. It is by far the largest addition the project has made.

- **Licences.** `cargo deny check` will name some that are not allowed today; each is added only when it is named, with the crate in the comment, as `deny.toml` does now. Expected: `Zlib` and `BSL-1.0` for small crates in the tree, and for the built-in fonts `OFL-1.1` and the Ubuntu font licence, which go in as `exceptions` for the font crate alone.
- **Duplicates.** `multiple-versions` warns and does not fail. The `windows-sys`, `objc2` and `bitflags` families will have second copies; each gets a `skip` line with its reason.
- **Advisories.** `unmaintained = "all"` with an empty `ignore` list is the project's rule. If the tree has a crate marked unmaintained that no feature choice removes, that is a stop: the user decides before an `ignore` is written.
- **Bans.** `tray-icon` and `ksni` are added to `[bans] deny`.

A green `cargo deny check` on the real tree is an exit condition of the first slice, before anything is built on it.

## Documents and ADRs

In the change that makes each true:

- **GLOSSARY.md.** New: *App* ("the program with a window, which a person starts by double-click; `reachshell` is the command-line program"; avoid: host app, GUI, client, desktop) and *Setup text* ("the text a helper hands to a host person once, which tells the app which relay to use and carries the relay's access token; it gives nobody access to the host"; avoid: configuration, key, token, activation code). Corrected: *Verification code* loses "(in a window: picks out)".
- **overview.md.** Two executables: `reachshell` and the app. The crate list and the dependency direction. A section "The app" in the manner of "Terminal front end": screens, bounds, the frame watch, closing. "The executable" gains `setup-text`. "Files" gains the stored setup, the language, the lock and the file beside the program. Connection step 1 (where the relay comes from) and step 7 (the sentence about the three candidates). `SessionActive` and `ConnectorError`.
- **threat-model.md.**
  - Threats 4 and 8: the code is typed in the window too; the sentences about picking from three go.
  - Threat 12: the table of ways the app ends and what kills in each; what remains (`SIGKILL`, an abort without a panic, on Unix).
  - Threat 19, as the section "Command files of an elevated host" lists.
  - A new threat: a library planted beside the app. The two defences, their tests, and what remains.
  - Threat 13: the setup text, the two settings files and the language file among the parsers; the fuzz target.
  - Threat 24 is the terminal's. A new threat beside it for the window: the same aims, the defences under "Untrusted text in a window", and the residual risk (glyphs the fonts lack, look-alike letters, a long command that scrolls, a toolkit that may one day reorder text, copies of the invite and of a pasted setup text that `egui` keeps and does not wipe).
  - Threat 25: the app reads no environment variable and takes no secret as an argument; the stored setup text is a secret in a file.
  - A new threat: a setup text that leaks, or that a stranger hands to a host person. Who holds one can use that relay (threat 17) and reach no computer. A stranger's setup text points the app at the stranger's relay, which sees what any relay sees and can deny service; it is also the first step of a fraud by telephone, which the sentence on the setup screen and the warning with the invite answer. The same for a settings file planted beside the program, with the answer given under "Setup text". The setup text on the clipboard and in its history. Residual: an elevated app reads a setting that unelevated programs of the same account can write, which changes the relay and nothing else.
  - A new threat: the app changes the user's search path and puts a program there. Per-user folder, appended last, asked first, undone by a button; residual as for every per-user installation.
  - Invariant 5 says "on a terminal or in a window", with what a window can and cannot check and the new tests by name: the program never hides the window; a person can minimise or cover it, as a terminal; a window that should draw and does not for 10 seconds ends the session.
- **testing.md.** The GUI row names `reach-app` and `reach-gui` and what each tests; the fuzz row gains `setup_text`.
- **rust-guidelines.md.** "Structure": the window draws only what `reach-app` hands it; untrusted text reaches a screen only as `Shown`.
- **README.md.** Status, "How it works" (a window for the host person), where the pre-release builds are and what the system says about an unsigned one.
- **The v1 design** is dated and stays as it was approved. The ADRs below say what replaced which part.

ADRs:

Numbers start at 0012: 0011 is the integrity label on the pipe, which merges first. If another record lands before these, they take the next free numbers.

- **0012 — One app for both sides, beside the command-line program.** Replaces "GUI on the host side only" of the v1 design.
- **0013 — The relay is set up by one pasted text.** Format family, what it carries, why not two fields, a file alone or an address with a token in it.
- **0014 — The verification code is typed in every front end.** Replaces "picks it from three" of the v1 design: a click on one of three is right one time in three for a person who was told nothing, a typed code one time in a million, and no code on the screen leaves nothing to read out to a caller.
- **0015 — What a live view is in a window.** The reworded invariant 5: what the program guarantees (it never hides itself, it raises itself for an approval request, it ends a session it cannot draw), what it leaves to the person (minimising, covering), and why the stricter reading was not taken (a locked screen would end every long session, and a terminal promises no more).
- **0016 — Command files of an elevated host are held, labelled and run by shells of the system.** See that section.

## Debt paid in this milestone

- Picking from three is gone from the glossary, the overview and the threat model, where it described a window that will not be built; and from the host core.
- An elevated Windows host no longer runs command files, or a shell, that programs without elevation can change (threat 19).
- The code that builds and reads back an integrity label has one home for both cores, and the system directory is no longer taken from the environment.
- The per-user directories are defined once, in a library, instead of in the `reachshell` executable.
- The rules for untrusted text have a crate of their own, and those for command text and names are no longer inside the function that also wraps terminal lines.
- `InviteError` tells a setup text from other text, so that the two cannot be mixed up without a word.

## Order of work

Every slice is tested when it lands. A person can use the result from slice 5 on; slices 2 to 4 are parts (a helper can make a setup text after slice 3). The work starts from a branch that has the pre-release workflow and the integrity label on the pipe.

1. **A window on three systems.** An empty `reach-gui` that opens a window with the start screen's words, built by the pre-release workflow for all four targets and packed as it will be: the Windows program with its subsystem, manifest and library flag, the macOS bundle with its `Info.plist` and ad-hoc signature, the Linux archive. Icons and the workflow's further checks can wait for slice 8. The version of `egui` is pinned. Exit: the download opens by double-click on the three test machines, a Windows virtual machine without a graphics driver and a remote-desktop session among them; it exits 2 without a display on Linux; `cargo deny check` is green on the real tree; the list "To verify while planning" is answered. Nothing else is built before this holds.
2. **`reach-text`.** The split of `Block` and the move, with no change in what any program prints; the fuzz target.
3. **Setup text.** The codec, its fuzz target, `reachshell setup-text`, `InviteError::ASetupText`, ADR 0013, glossary and threat model.
4. **The app without a window.** `reach-app`: model, translations, driver, with the additions around the host core and the move of the user directories. The whole of "Get help" runs in `reach-e2e` against the real host core, and the window-side invariant tests are there. ADR 0014 and the corrected documents.
5. **The window, from Start to Approval.** Start, "Starting …", Invite and Approval over the model, with the relay taken from a settings file beside the program; closing, the ways the app ends, one instance, the first frame. Usable: an invite and an approval from a window; the session is then shown only as "active", with Disconnect.
6. **The live view and the end.** Screen 5 with its bounds, the frame watch, the closing screen, screen 6. Usable: "Get help", whole, for a prepared installation. ADR 0012 and 0015, overview, threat model, testing.md.
7. **Setup and Settings.** The settings store, screen 1, Settings, the language file. Usable: "Get help" for someone who was sent a setup text.
8. **Packaging, the rest.** Icons, version resource, the workflow's checks, the download's `README.txt`, README.
9. **Command files of an elevated host.** A, B and C of that section, D if the user says yes, invariant 11, ADR 0016, threat 19 and the overview.
10. **Restart as administrator.**
11. **Set up command line.**
12. **The manual sessions**, and what they turn up.

## To verify while planning

None of `egui`, `eframe`, `winit`, `glutin`, `arboard`, `sys-locale`, `winresource` or `egui_kittest` was built or read for this document; what it says of them is from memory. Slice 1 answers these before anything rests on them:

- The version of `egui` and `eframe` to pin, the shape of `eframe::App` in it, and whether its features can be cut down as listed, read from `cargo tree`; whether AccessKit can be left out of the program at all in that version.
- That `eframe` builds on a bare Linux runner without development packages, and which system packages the `xvfb` check needs.
- The renderer on a Windows virtual machine without a graphics driver and over remote desktop.
- Licences in the tree, and crates marked unmaintained.
- How `eframe` reports a window it cannot create, on each system, and that it does so before the app's code starts anything.
- Whether the window is drawn, and what the system reports, when it is minimised, fully covered, hidden (Cmd-H on macOS), on another workspace, and behind a locked screen or a sleeping display, on each system; that Wayland reports no minimising.
- Whether a program can restore and raise its own window: Wayland (expected: neither), Windows (its rules against taking the focus), macOS.
- Which path Quit in the menu, Quit in the Dock and log-out take on macOS (`on_exit`, `exit`, both), what a lost X11 connection does, and whether `atexit` functions run in each.
- That a panic in a window callback runs the panic hook before the process ends, on each system.
- That a launcher's show state (a shortcut set to "run minimised", `STARTUPINFO`) is overridden by the first frame's commands.
- That emptying a text field's state removes its undo history.
- That `/DEPENDENTLOADFLAG` and `SetDefaultDllDirectories` leave the window working on Windows, the graphics libraries included.
- That a Wayland session under GNOME gives the window a title bar with a close button.
- That `egui` still lays text out left to right without reordering.
- That `egui_kittest` works with the program's feature set, and what it adds to the development tree.
- Whether the quarantine and the zone mark travel with a copied `reachshell`.
- For the command files of an elevated host (slice 9, on the Windows test machine, before the code of each part): that `powershell`, `pwsh`, `cmd` and a `bash` for Windows each open a script while another handle holds it for reading and shares reading only, and start from a resolved (`\\?\`) path or need it stripped; whether a writable mapping, or a write handle opened before, survives the hold; that a held file keeps each directory above it, up to `reachshell`, from being renamed; that a folder can be created with a label of the caller's level and "no write up, no read up" without a privilege, that files and folders made inside get it, and that a process one level down is refused to create, write, remove, list and rename there, and to rename or remove the folder itself through its parent; where `winget`, the Store and Git for Windows put `pwsh.exe` and `bash.exe`; and for D, what each PowerShell does with a `PSModulePath` it is given.
