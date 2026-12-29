# reachshell milestone 3 — the app: getting help in a window

Date: 2026-12-29 · Status: proposed, not yet approved by the user · Builds on: [v1 design](2026-12-26-reachshell-v1-design.md), [milestone 2](2026-12-28-reachshell-m2-helper-cli-design.md)

Vocabulary: [GLOSSARY.md](../../../GLOSSARY.md). Shape today: [architecture overview](../../architecture/overview.md). Attacks and defences: [threat model](../../architecture/threat-model.md). Mockups the user approved: `.superpowers/mockups/m3-host/index.html` (six screens, German; not in the repository).

Two words are new here and go into the glossary with this milestone. The **app** is the program with a window that a person starts by double-click. The **setup text** is the one text that tells the app which relay to use.

## Intent

After milestone 2 everything works, for people who use a terminal. A host person has to run `reachshell host --no-gui --relay … --relay-token …` in a window of at least 80 columns. The user's first real case is a colleague without technical knowledge, and that person will not do this.

Milestone 3 gives the host person a window: double-click one program, nothing to install, no administrator rights. The window shows the same invite, asks for the same approval, shows the same live view and has the same disconnect control as terminal mode, over the same host core. What is new is only what a window needs: a way to learn the relay without a command line, text in two languages, and the rules that keep a window as honest as the terminal view is.

## Goals

1. A host person who has never opened a terminal starts a session: double-click, paste one setup text (once), copy the invite, type the six-digit code.
2. The app shows everything terminal mode shows. No event of the host core is without a place in the window.
3. Disconnect is on the screen whenever a helper is connected, and closing the window disconnects.
4. The app needs no installation and no administrator rights on Windows 10/11, a current macOS and a mainstream Linux desktop.
5. English and German, from translation tables, starting in the system's language.
6. On Windows the host person can restart the app with administrator rights from inside it.
7. The parts of the app that decide what is on the screen are tested without a window, against the real host core.
8. The helper's side of the window can later reuse those parts. It is not built now.

## Non-goals

- "Give help" in the window. It is not shown at all, not even greyed out, until it exists. When it comes it manages (relays, setup texts, paste an invite and connect, show the code large, list and end sessions) and watches what one's own agent does in a session. It gets no field for running commands by hand.
- Installers, signing, notarising, updates, a desktop entry on Linux, a disk image on macOS. Milestone 4.
- Screen-reader support. `eframe` can provide it (AccessKit), at the price of a second large dependency tree on Linux. Decided with milestone 4 (open question 4).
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

**`reach-text`.** `reach-term`'s `sanitize.rs` holds two things. One is a judgement about characters that any front end needs: `printable`, `odd_space`, `combining`, `Marks` (at most two combining marks), `in_line`, `name_in_line`, `escape_json`, the `Utf8` reader, and beside them `readable_size` and the label rule from `view.rs` (`label_pieces` without its line breaking: no quotation mark, and `#` for every digit of a label with more than three). The other is what a terminal needs: `Block`, `Markers`, the 78 columns, the isolates. The first moves to `reach-text` with its tests and its fuzz target (`helper_label` keeps its entry point in `reach-host`). The second stays. `reach-term` re-exports what `reachshell` uses today, so `reachshell` does not change. The move is mechanical: no test of `reach-term` or `reachshell` changes its expectation. Two copies of this judgement would drift, and that drift would be a hole in one front end.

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
- *The driver* is the only async part: a task that takes the host's events as they come, hands each to the model under a lock, carries out the effects that concern the host (`StartHost`, `Decide`, `Disconnect`, waiting for `closed`), passes the others to the window over a bounded channel, and wakes the window. It takes its events through a trait, as `reach_term::run` does, so that tests can feed their own.
- *The settings store* reads and writes the files named under "Setup text".

**`reach-gui`** is `eframe::App::update`: lock, copy what the visible part of the screen needs, unlock, draw, turn clicks and keys into `Action`s. It names `HostEvent` nowhere. Its `platform` module holds what needs the system.

### The app on each system

The window title is `reachshell`, as in the mockups. The file is not called `reachshell`, because that is the command-line program and both may lie in one folder, on file systems that do not tell upper from lower case. (*Author's calls throughout this section.*)

| | Windows | macOS | Linux |
|---|---|---|---|
| File | `reachshell-app.exe` | `reachshell.app` (executable `Contents/MacOS/reachshell-app`) | `reachshell-app` |
| Target | `x86_64-pc-windows-msvc`, C runtime built in, as today | `aarch64-apple-darwin`, `x86_64-apple-darwin` | `x86_64-unknown-linux-gnu` |
| Double-click needs | subsystem `windows` (no console window), an icon and a manifest in the file | a bundle: a bare executable opens Terminal | "Run as program" in the file manager, or a terminal |
| Minimum | Windows 10 | macOS 11 | glibc 2.35 (the oldest Ubuntu LTS runner), X11 or Wayland, OpenGL 2.0 or GLES 2 |
| Download | `.zip` | `.zip` made with `ditto`, the bundle signed ad hoc | `.tar.gz` |

- **Windows.** `#![windows_subsystem = "windows"]` in every profile. A build script embeds the icon, the version and a manifest (`asInvoker`, per-monitor DPI awareness, long paths). The manifest also switches off Windows' guessing of installers by file name. `assets/reachshell.ico` is made once by hand from `assets/logo.svg` and committed, as are `reachshell.icns` and a PNG for the window.
- **macOS.** The workflow builds the bundle with a few shell lines, no bundling tool: `Info.plist` from a template (`CFBundleIdentifier` `io.github.reachshell.app`, `CFBundleName` `reachshell`, the version, `LSMinimumSystemVersion`, `NSHighResolutionCapable`), the executable, the icon, and `reachshell` beside the executable for "Set up command line". `LSUIElement` and `LSBackgroundOnly` are never set; the workflow fails if the plist has either. `codesign --force --sign -` gives the bundle an ad-hoc signature, without which an Apple Silicon Mac does not run it at all. Gatekeeper still refuses the download: the person allows it under System Settings, Privacy & Security, "Open Anyway", or removes the quarantine in a terminal. The download's `README.txt` says both.
- **Linux.** A window needs the system's X11, Wayland and GL libraries, which `winit` and `glutin` load at run time. A static musl program cannot load them, so this one target links glibc. The workflow checks that the program needs no version of glibc above the minimum and no library outside glibc at link time. Without a display the app prints one line that names `reachshell host --no-gui` and exits with 2. It never falls back to a terminal mode of its own. Double-click on a bare executable is not something Linux desktops agree on; that is accepted until the installer.
- **Renderer.** `glow` (OpenGL) on all three: the smallest tree. It needs OpenGL 2.0, which a Windows machine without a graphics driver (a fresh virtual machine, some remote-desktop sessions) does not have. The first slice proves the window on the three test machines, the Windows virtual machine among them. If it does not open there, Windows alone builds with `wgpu` restricted to Direct3D 12, whose software adapter is part of Windows; the plan records which it is.
- **Arguments.** `--version` prints the version and exits. Every other argument is refused with exit 2 and starts nothing. The app reads no `REACHSHELL_` variable.
- **The pre-release workflow** gets a second set of jobs beside the command-line ones: build `reachshell-app` for the target above and `reachshell` as the command-line job builds it (Linux: the static musl one), pack them with `LICENSE`, a `README.txt` and `SHA256SUMS` as `reachshell-app-<commit>-<target>`. The job packs the archive itself, because the artifact store drops permissions and would break a bundle. Checks: `--version` on each system; Windows, the subsystem is GUI and no Visual C++ runtime is needed; macOS, `plutil -lint`, the two forbidden keys, `codesign --verify`; Linux, the glibc check, a start without a display that exits 2 with its line, and a start under `xvfb-run` that stays up, ends within 10 seconds of `SIGTERM` and exits 0.

### Setup text

**Format** (*author's call*; the invite codec is the model):

`"rss1."` followed by unpadded base64url of: version `0x01`, token length (`u8`, 0 for none), token, relay URL length (`u16`, big endian), relay URL, and the first 4 bytes of SHA-256 over everything before them.

- It carries the relay address and the relay's access token, and nothing else: no name to display, no expiry (the codec has no clock, and a token is withdrawn at the relay).
- The prefix is the mockup's. It is the invite's `rs1.` with one letter more, so that each parser can tell the other's text and say so. The digit is the version, where the invite has it.
- Base64 hides nothing. It keeps the token from being read off at a glance or typed on its own, and makes the text one word that survives a chat program.
- `reach_proto::setup::RelaySetup { relay: RelayUrl, access_token: Option<AccessToken> }` with `encode` (a `Zeroizing<String>`, sized once) and `decode`. `Debug` shows no token.
- **Reading.** The cleaning of the invite (`is_mangling`: whitespace, quotes, invisible characters), shared. At most `MAX_SETUP_TEXT_LEN` = 1024 characters after cleaning, asserted at compile time to hold the largest text (648 bytes before base64). Nothing is interpreted before the checksum holds. Token and address go through `AccessToken::parse` and `RelayUrl::parse`, so a `ws://` address to anything but loopback is refused here too. Bytes left over are damage. Decoding into the program's own wiped buffer, as the invite does.
- **Errors**, none of which quotes the text:

  | Error | What the app says |
  |---|---|
  | `AnInvite` (starts with `rs1.`) | This is an invite, not a setup text. Ask the person helping you for the setup text. It starts with rss1. |
  | `NotASetupText` | This is not a setup text. It starts with rss1. |
  | `Damaged` | The setup text is damaged. Copy the whole text and paste it again. |
  | `UnsupportedVersion(n)` | This setup text was made by a newer version of reachshell. Get the current version of this program. |
  | `TooLong` | This text is too long to be a setup text. |
  | `BadRelay(_)` | The setup text names a relay address this program does not accept. Ask the person helping you for a new one. |

  The invite codec gains the mirror image, `InviteError::ASetupText`, so that `reachshell connect` says the same of a setup text.

**Making one.**

```
reachshell setup-text --relay <URL> [--relay-token <TOKEN>]
```

The two options are those of `host`, with the same environment variables (`REACHSHELL_RELAY`, `REACHSHELL_RELAY_TOKEN`) and the same advice in the help to prefer the variable. It prints the setup text as one line on standard output and nothing else there. With a token the text is a secret: the help says so, and when standard output is a terminal one line on standard error says who may have it (anyone who gets it can use the relay; it gives no access to any computer). A wrong address or token is exit 125 with the reason, nothing typed repeated. Exit 0 otherwise.

**Where the app takes it from**, first match wins (*author's call*):

1. **The stored setting:** what this person pasted. `reachshell/relay_setup` in the per-user configuration directory, beside the device key (`$XDG_CONFIG_HOME` or `~/.config`; macOS `~/Library/Application Support`; Windows `%LOCALAPPDATA%`).
2. **The settings file beside the program:** `reachshell-setup.txt` in the folder of the executable; on macOS in the folder of the bundle. It holds one setup text, so that whoever prepares an installation makes it with `reachshell setup-text > reachshell-setup.txt`.
3. Neither: the first-start screen.

Environment variables are not read. A double-clicked program has no environment anybody set for it, and a token in the environment can be read by every command of the session that looks for it (threat 25). The person's own paste wins over the file because it is the one they can change from the window: if the file won, Settings could not replace a stale one. A prepared installation never stores anything, so there the file always counts.

- **Both files hold the setup text itself**, one line. One format, one parser, one fuzz target.
- **Stored file.** Unix: written beside its name with mode 0600 at creation and renamed; the directory made 0700 if missing. Read without following a link, only from a regular file of this user that group and others cannot open, at most 4 KiB; anything else is refused, and the first-start screen names the file and the reason. Windows: a regular file that is no link; what protects it is the access list the profile hands down, as for the device key.
- **File beside the program.** Read once at start, at most 4 KiB, a regular file, no link followed. One that is there and cannot be used is said on the first-start screen, with the reason; it is never passed over in silence. On macOS a downloaded app that still has its quarantine runs from a random read-only place, where its neighbour is not; then the first-start screen comes.
- **In memory** the token is in `AccessToken`, which wipes itself and prints nothing. The model holds the relay's host and port, whether there is a token, and which source it came from. It has no field that can hold the token; the driver keeps the `RelaySetup` for `Host::start`.
- **On the screen** the pasted text is visible in the field until it is taken, then the field is emptied. After that the app shows the relay's host and port and "with access token" or "without", never the token and never the text again.
- **In logs.** The app installs no log subscriber, as `host` does not. There is no crash report and no diagnostic file.
- **Settings** (reached from the start screen only, so that a relay never changes under a running host): the relay and its source; "Replace setup text"; "Forget", which removes the stored file; the log folder; the version; "Set up command line".

### Screens

English wording is given here. German follows the mockups, in their voice (*du*), with these fixed words: relay → *Relay* (*decided by the user*; the mockup's first screen still says "Vermittlungsserver" in one sentence, which becomes "über welches Relay die Verbindung läuft"), invite → *Einladung*, setup text → *Einrichtungs-Text*, helper → *Helfer*, session → *Sitzung*, audit log → *Protokoll*, disconnect → *Trennen*, device fingerprint → *Geräte-Kennung*. German for lines the mockups do not have is written by the builder and read by the user.

Every screen has the language switch (EN, DE) in a row at the top of the window, and the window is never smaller than 640 by 480.

**1. Setup** (only without a stored setting and without a usable file beside the program). "Setup. The person who wants to help you has sent you a setup text. Paste it here. This is needed only once." A field ("Paste the setup text here (it starts with rss1.)"), "Paste from clipboard", "Continue". Below: "The text tells this program which relay the connection goes through. It does not yet let anyone onto this computer."

**2. Start.** "What would you like to do?" One card: "Get help. Someone you know will be able to run commands on this computer with their AI agent. You see everything and can disconnect at any time." with the button "Get help". No second card (*decided by the user*; the mockup shows a greyed one). Along the bottom: "Running without administrator rights" and, on Windows, "Restart as administrator"; or "Running with administrator rights", marked red. "Settings".

**3. Invite.** The warning stands above the invite on the same screen (*decided by the user*): "**Only continue if you know the person helping you.** Whoever gets this invite and is approved by you can run commands and transfer files on this computer." Then "Your invite", the invite in a field, "Copy invite" (which says "Copied" for two seconds), "Valid for another 9:42 minutes · works once", "Send the invite to the person helping you. Then wait here until they connect.", "Waiting for the helper …" and "Cancel". Until the relay holds the host's place there is no invite: the screen says "Connecting to the relay {host and port} …" and, if it cannot, why, and that it goes on trying. "Cancel" disconnects and returns to Start.

**4. Approval.** "Someone wants to connect." Three rows: "Calls themselves", the label and the tag "not verified"; "Device fingerprint", whole (the mockup shortens it; the audit log names the whole one, and so does terminal mode); "Rights of this program", "normal user rights" with the tag "not an administrator", or, red, "administrator rights: the helper can change anything on this computer". A notice: "What this computer outputs goes to the AI service your helper uses." Then "**Ask your helper for their six-digit code and type it here.**", six boxes, "A wrong code refuses the connection and uses up the invite.", the time left of the 5 minutes, "Deny" and "Allow connection".

- The boxes take the digits 0 to 9 and nothing else; a paste counts if it is six digits, spaces and hyphens aside. The digits are shown as typed.
- "Allow connection" is disabled until there are six. Enter does the same as the button and nothing before that. Nothing is sent at the sixth digit: a typo can still be corrected, and a wrong code costs the invite.
- There is no other way to allow. The app answers a request with `Decision::Pick` of the typed code or with `Decision::Deny`, exactly once.
- The three candidates the host core sends are dropped when the event arrives. No screen state holds them. (*Decided by the user*: the code is typed, as in terminal mode. [ADR 0008](../../adr/0008-random-verification-code.md) and the code are the authority, not the v1 design's "pick one of three", which the documents still carry in places; see "Documents and ADRs".)
- The label is shown under the rule of terminal mode: at most 64 characters, no digits if it has more than three.

**5. Live view.** A bar that never scrolls: "Connected to {label} (not verified)", "for 04:12 · 3 commands · 1 file", and "Disconnect" in red. Below it one running view (*decided by the user*, not a list beside a detail). At the bottom: "Everything is recorded in a log on this computer." and "Show log folder".

| Entry | Rows |
|---|---|
| Command | `#4 · powershell`; the text, every line with `>` in the margin; standard output; standard error in another colour and with `!` in the margin, since colour alone does not tell everyone; then "ended with code 0 · 0.4 s", "stopped because it took too long" or "stopped", or while it runs "running for 3 s …" |
| Transfer to this computer | `#5 · File to this computer (2.1 MiB)`, with "may replace a file that is there" when the helper allowed that; the path with `>`; then "written", "replaced the file that was there" or "failed: {reason}", with the whole SHA-256 |
| Transfer from this computer | `#6 · File from this computer`; the path; then "sent 18.4 MiB" with the SHA-256, or "failed: {reason}" |
| Information | "The helper asked what kind of computer this is." |
| Notes of the program | output left out, a long command announced, earlier entries no longer shown, files of earlier commands that stay |

The view follows the end. Scrolled up, it stands still, the bar goes on counting, and "New activity below" brings it back. Durations are those the window measured between two events. Sizes have the form of `readable_size`, with the decimal sign of the language.

**6. Ended.** "The session has ended.", the reason in one plain sentence, and "Nobody has access to this computer any more." Then: helper (label, "not verified"), duration, commands ("4, 1 of them stopped"), files ("1 sent from this computer, 0 received"), and the path of the audit log. "Show log folder", "Close", "New invite". An invite that was spent without a session has the same screen without the summary.

| What happened | Sentence |
|---|---|
| `HostDisconnected`, by the button or the window | You disconnected. |
| `HelperDisconnected` | The helper ended the session. |
| `ConnectionLost` | The connection to the helper was lost. |
| `HelperStalled` | The helper stopped responding. |
| `TooManyRefusals` | The session ended because too many of the helper's commands were refused. |
| `AuditFailed` | The session ended because the log could not be written: {what the system said}. |
| `HostClosed` | The session ended because this window could no longer show what happens. |
| Spent: `Denied`, by the button | You refused the connection. The invite cannot be used again. |
| Spent: `Denied`, no answer in 5 minutes | The request was not answered in time. The invite cannot be used again. |
| Spent: `WrongCode` | The code did not match. The connection was refused and the invite cannot be used again. |
| Spent: `TooManyFailures` | Too many failed attempts to connect. The invite cannot be used again. |
| Spent: `Expired` | The invite has expired. Nobody connected. |
| `RelayFailed`, refused access | The relay did not accept this program. Ask the person helping you for a new setup text. (with "Settings") |
| `RelayFailed`, other | The connection to the relay could not be made: {reason}. |
| `Host::start` failed | This program could not start a session: {reason}. |
| Not closed within 30 seconds | This program did not finish closing in time. Check that nothing the helper started is still running. |

The host core does not say whether `Denied` was the button or the clock; the model knows which answer it sent.

### Every event, and what the window shows

Nothing terminal mode shows is missing. The column on the right names what the terminal does where the window differs.

| `HostEvent` | The window | Terminal mode |
|---|---|---|
| `LeftoversRemain` | A note on the invite screen and as the first row of the live view: the directory, the first entry, the reason, each through `in_line` | one line |
| `CleanUpUnavailable` | The same place: files of earlier commands are not cleared away from {directory} | one line |
| `RelayConnecting` | Invite screen without an invite: "Connecting to the relay {relay} …" | one line |
| `RelayUnreachable` | Before the invite: the reason in its place, "Still trying", "Cancel". After it: a notice above the invite, which stays | one line |
| `RelayRestored` | The notice goes | one line |
| `InviteReady` | Invite screen: warning, invite, countdown from `expires_in` | warning, then invite |
| `ApprovalRequested` | Approval screen. The window comes to the front and asks for attention in the task bar. `candidates` are dropped | request and prompt |
| `SessionActive` | Live view, with the path of the audit log (see "Changes to the host core") | "Session active. …" |
| `CommandStarted` | A command entry, the text whole. Over 4 KiB it is announced before and after with bytes and lines | the same |
| `CommandOutput` | Rows under its command, up to the bound; the first byte over it puts "the rest of its output is not shown here" | the same, with 64 KiB |
| `CommandFinished` | The end row with the duration. `output_skipped` over 0: "{n} bytes of output are missing above; this window could not keep up". Bytes over the bound: "{n} more bytes of output are not shown" | the same |
| `TransferStarted` | A transfer entry | the same |
| `TransferFinished` | Its end row. `Failure::Mismatch` reads "it was cut short, or the content is not what was announced"; the other reasons are translated from the closed set, not from their English line | the same |
| `InfoSent` | The information row | the same |
| `RelayFailed` | Ended screen, the two relay rows above | one line |
| `AuditLogUnavailable` | Kept for the `AuditFailed` sentence that follows | one line |
| `SessionEnded` | Commands still open get their rows closed; Ended screen | the same |
| `InviteSpent` | Ended screen for a spend without a session. After "Cancel": Start. Nothing if no invite was ever shown | one line, or none |

| What the front end sends | When |
|---|---|
| `Decision::Pick(code)` | "Allow connection" or Enter with six digits on the approval screen |
| `Decision::Deny` | "Deny" |
| `HostHandle::disconnect` | "Disconnect", "Cancel", closing the window, a signal, the frame watch |
| nothing | every other moment; the host core ignores a decision nobody asked for, and the model sends none |

Lines of terminal mode that have no event: "Disconnecting." becomes the disabled button "Disconnecting …"; the screen that fell behind or holds too much becomes the `HostClosed` sentence; the refusals for no terminal and a narrow one have no counterpart, since the window has a minimum size; the line where root's log is has none, since the app does not run as root on Unix.

### Changes to the host core

The decision is that nothing about the security core changes, and nothing here touches authentication, approval, the invite, the runner or the audit log. The window needs two things of the event surface that terminal mode does not (*author's calls*; open question 1 has a third):

1. **A kind for relay trouble.** `ConnectorError::Unavailable` carries an English sentence, which a German window cannot show. It gains the kind beside it (name not found, certificate not trusted, not a relay, no connection, no answer in time, too many connections, other). `Display` stays to the letter, so terminal mode prints what it prints today.
2. **The path of the audit log.** No event says where the log of this session is, and the end screen has to. `SessionActive` gains `audit_log: PathBuf`. Terminal mode ignores it.

Beside these, the per-user directories (`config_dir`, `state_dir`) move from the `platform` module of `reachshell` into `reach-host`, next to `system_directories`, so that both executables have one definition of where files are. `reachshell host` without `--no-gui` no longer says that the window comes later; it names `reachshell-app`.

### Untrusted text in a window

The helper's label, a command's text, output, a transfer's path, and the names in `LeftoversRemain` are untrusted. A window is not a terminal: nothing in it interprets escape sequences. What remains of threat 24 is a text that looks like the program's own, hides what runs, reorders its surroundings, floods, or spells a code. (*Author's calls.*)

- **One way in.** All of it becomes `Shown` in `reach-app`, through `reach-text`, when the event arrives. `reach-gui` cannot make a `Shown` and draws nothing else of foreign origin. Controls, bidi controls and invisible characters become U+FFFD, combining marks beyond two as well, bytes that are not UTF-8 as well. A tab is four spaces in output; in a command's text every carriage return and odd space is a sign; in a path also every tab, newline and space at the end. These are terminal mode's rules, from the same code.
- **No isolates.** Terminal mode wraps untrusted text in bidi isolates, because a terminal may reorder. The window puts none in: they are themselves characters that are not shown. Instead every piece of untrusted text is laid out on its own, in its own widget, so that whatever a toolkit does with direction stays inside that piece. `egui` lays text out left to right today. Whether that changed is looked at with each upgrade of `egui`, and the change description says so.
- **Program and foreign text never share a line.** The program's rows are made of translated constants and numbers. Foreign text is in rows of its own, each with a margin the program draws: `>` for a line of a command's text or a path, blank for output, `!` for standard error, `+` for the rest of a line the model cut, `^` for what follows a lone carriage return. A row the toolkit wraps has an empty margin on its further lines. So a line of the text, a wrapped rest and a line of the program cannot be taken for one another: terminal mode's three markers, in a margin.
- **A command's text is always whole**, however long: it is what runs. The model cuts a line of more than 1024 characters into pieces, so that no single widget is unbounded. Over 4 KiB the command is announced before and after, as in terminal mode.
- **Output** is shown up to 256 KiB for each command, both streams together, the first bytes; the rest is counted and announced. Terminal mode has 64 KiB; a window can be scrolled and takes more.
- **What is kept.** The live view holds at most 48 MiB (`VIEW_KEPT_BYTES`), counted as the bytes of the text after sanitising plus 64 for each row. Over that, the oldest entries that have ended go, whole, and one row at the top says how many and that the audit log has them. An entry that still runs never goes. That always fits: 8 running commands of 1 MiB each, every byte replaced by a sign of three, are 24 MiB, and a compile-time assertion ties the constant to those limits. The counts in the bar and on the end screen are not affected.
- **Cost of a frame** is bounded by what is visible, not by what is kept. How (row heights kept per width, `ScrollArea::show_viewport`) is the builder's.
- **Never outside our own widgets.** Untrusted text does not go into the window title, a system dialog, a notification or the clipboard by the program's doing. The title is one of three fixed texts. (A person may select rows of the live view and copy them; that is their act, and what they get is the sanitised text.)
- **The label** appears on three screens, each time with "not verified", never beside the code boxes.
- **Missing glyphs.** The built-in fonts cover Latin, Greek and Cyrillic. A character they lack is drawn as a box, visibly, never as nothing. A command in a script the fonts do not have is therefore not readable in the window; the audit log has it. Stated in the threat model as a limit of this milestone.

### The window's life, against the invariants

(*Author's calls*, each against decision 12, the rule that the host program never runs hidden, and against invariants 5 and 6.)

- **A host core exists only behind a window.** `Host::start` is called in one place, as the effect of "Get help" or "New invite", which only a window that is drawn can produce. If the window cannot be created, `eframe` returns an error before any of that: on Windows a system message box says so, elsewhere a line on standard error, and the program exits with 2.
- **The window is built visible.** One function makes the `ViewportBuilder`; it never sets it invisible, minimised or without a task-bar entry, and a test holds it to that. `deny.toml` bans the tray crates (`tray-icon`, `ksni`), so that one cannot arrive unnoticed.
- **Closing is disconnecting.** A close request, in any state with a host, is `Action::CloseWindow`: the window stays for the moment, the driver disconnects (which kills first), and the window closes when the host core is closed or after 30 seconds (`CLOSE_TIMEOUT`, terminal mode's). There is no "really close?" question: a way out must not ask. When `eframe::run_native` returns for any reason, a caught panic of the window thread included, `main` does the same once more before the process ends.
- **Signals.** On Unix `SIGINT`, `SIGTERM`, `SIGHUP`, `SIGQUIT` and `SIGTSTP` disconnect and end the app in order, the list of `reachshell host`. On Windows log-off and shut-down reach a window program as messages that `winit` does not hand on; there the Job Objects end the commands with the process, and the audit log stays without its last record. That goes into threat 12.
- **Minimising is allowed.** The rule forbids the *program* to hide. A person who puts a window away has done what a person does who puts another window over a terminal, and invariant 5 already says that a terminal is all the program can check. The app stays in the task bar or dock, its title says "session active", and it has no tray icon to go to. The alternative, ending a session when its window is minimised, would punish the ordinary case: a session of twenty minutes during which the host person goes on working. For an approval request the app restores itself and asks for attention, because nothing can go on without the person. This reading of the rule changes the text of invariant 5 and is the user's to confirm (open question 5).
- **Events are taken whether or not the window draws.** A minimised window is not drawn on every system. The driver takes events on its own task and the model keeps them, so the host core's 5 seconds never run out because of that.
- **A window that should draw and does not is no live view.** Each frame tells the model how far it has drawn and whether the window is minimised. If something that says what happens (session active, a command or transfer started or finished, information sent, the approval request) has not been drawn 10 seconds after it arrived (`VIEW_DEADLINE`, terminal mode's), while the window is not minimised, `tick` returns `Disconnect` and the end screen has the `HostClosed` sentence. The driver ticks once a second; a gap of more than 5 seconds between two ticks means the process itself did not run (sleep, a stop signal), and the time starts again. This is terminal mode's "a terminal that takes nothing ends the session" for a window: a hung window thread or a lost graphics device.
- **One instance for each user.** The app holds a lock on `reachshell/app.lock` in the configuration directory (`File::try_lock`, in the standard library). A second start shows a window that says reachshell is already open, and nothing else. Two invites on one screen confuse; this is not a security rule, and `reachshell host` may still run beside it.
- **Sleep.** Nothing special. After waking, the host core finds a dead connection by its keepalives within about a minute, and the end screen says the connection was lost. The countdown of the invite uses the clock the host core uses.
- **"New invite"** starts a new host with the setup that is in force, once the old one is closed. An invite appears only by a click: an expired one is not renewed by itself, so that a window left open does not hold a place at the relay for ever.
- **No click lands on something else.** The one consequential control, "Allow connection", needs typed digits. The approval screen is a screen, not a dialog over another. "Disconnect" does not move when rows arrive.
- **Root.** On Unix the app refuses to run as root, with a line that names `sudo reachshell host --no-gui`. The rules for root's files live in `reachshell` and are not built a second time.

### Restart as administrator (Windows)

(*Decided by the user*: the control exists on Windows only, with the normal prompt. The rest is the *author's call*.)

- **Where.** On the start screen only, where no host runs. So there is never a pending invite to lose, and the question of what happens to one does not arise.
- **How.** `ShellExecuteExW` with the verb `runas` on the app's own path, without arguments. `windows-sys` is in the tree; the call is about thirty lines of `unsafe` in `reach-gui`'s `platform/windows.rs`, each block with its `// SAFETY:`. The app gives up its instance lock, makes the call, and exits when Windows says the new one started. If the person says no at the prompt, it takes the lock again and stays as it is; any other failure is shown with what the system said.
- **Afterwards** the new instance is on the start screen with "Running with administrator rights" in red and no restart control. The approval screen marks the rights red and adds the sentence that the helper can change anything on this computer, as terminal mode does.
- **Another account.** If the prompt asked for another person's password, the new instance runs as that account and has that account's files: no stored setup text, so it asks for one again, unless a settings file lies beside the program. Nothing is handed from the old instance to the new one, by argument, environment or file: the first two would show the token, and the third would be an input to an elevated program that an unelevated one wrote. Accepted for this milestone.
- **Not offered** when the app is elevated already.

### Set up command line

*Decided by the user*: Settings has the button, and real installers are milestone 4. How much the button does in this milestone is the *author's call*, and it is the smaller version, said plainly: with "Give help" not in the window yet, the button serves a helper who downloaded the app and wants `reachshell` in their terminal. That is worth a copy and, on Windows, one registry value. It is not worth editing people's shell start files.

- **Where the command-line program comes from.** It is shipped beside the app in the same download: Windows `command-line\reachshell.exe` in the folder (so that the top of the folder has one program to double-click), macOS inside the bundle, Linux in the archive. Embedding it in the app was rejected: the build would have to order two executables, and a program that writes another program out of itself is what endpoint protection looks for. Without the file beside it, the button is disabled and says why.
- **What is asked first.** A panel that says exactly what will happen, with the paths, and "Set up" and "Cancel". If a `reachshell` is at the target, it says that it will be replaced.
- **Windows.** Copy to `%LOCALAPPDATA%\Programs\reachshell\reachshell.exe`; append that folder to the user's `Path` in `HKCU\Environment`, at the end, so that it shadows nothing, keeping the value's type; tell running programs that the environment changed. No administrator rights. The registry calls are `unsafe` in the `platform` module; working out the new value from the old one is a pure function in `reach-app` with its tests.
- **macOS and Linux.** Copy to `~/.local/bin/reachshell`, mode 0755, the folder made if missing. No shell start file is edited. The panel shows the one line that puts the folder on the search path, with "Copy", and says where it goes (`~/.zprofile` on macOS). On most Linux desktops the folder is on the path once it exists.
- **Undoing.** "Remove command line" deletes the file and, on Windows, takes the folder out of `Path` if the entry is exactly ours.
- **Not offered** when the app is elevated: it would write into another account, or into the user's own with rights it does not need.
- It is the last slice of the milestone and can move to milestone 4 without touching "Get help" (open question 3).

### Languages

(*Decided by the user*: English and German, from tables, the system's language at first, a switch in the window.)

- `enum Language { En, De }` and `enum Text { … }`, one variant for each sentence. Two functions, one for each language, each a `match` over every variant. A sentence without a translation does not compile. No translation crate.
- Values go in by name (`{n}`, `{relay}`), never by order. A value from outside is never put into a sentence of the program; it has a row of its own.
- The first language is German if the system's language tag starts with `de`, else English. The switch stores `en` or `de` in `reachshell/language`, which is read strictly and otherwise ignored.
- The fixed English lines of the core (`Failure::line`, `ConnectorError`'s words) are not shown in German: the window translates from the enum.
- Text the operating system wrote (the reason an audit log cannot be written) is shown as it came, through `in_line`.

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

*Author's calls* (each with its reason above):

1. Three new crates: `reach-text`, `reach-app`, `reach-gui`; the state layer is `reach-app`, with no toolkit in its tree.
2. The character rules move from `reach-term` to `reach-text`; the terminal's markers and isolates stay.
3. The app is `reachshell-app` (`reachshell.app` on macOS), window title `reachshell`, bundle identifier `io.github.reachshell.app`.
4. Linux: `x86_64-unknown-linux-gnu`, glibc 2.35, an archive; no terminal fallback inside the app.
5. Renderer `glow`, with `wgpu` on Direct3D 12 for Windows if the first slice shows OpenGL missing there.
6. The app takes `--version` and no other argument, and reads no environment variable.
7. Setup text: `rss1.`, the invite's layout without the session fields, 1024 characters, its own errors, and the invite codec learns to name a setup text.
8. `reachshell setup-text` takes the options and variables of `host`.
9. The stored paste wins over the file beside the program; both hold the setup text itself; the stored one is `reachshell/relay_setup`, owner only.
10. The model holds no token and no verification-code candidate.
11. The code boxes take digits only, accept a paste of six, and send nothing before the button or Enter.
12. The device fingerprint is shown whole.
13. Margins instead of line markers; no bidi isolates; each untrusted text laid out on its own.
14. 256 KiB of output for each command, 48 MiB kept, oldest ended entries dropped with a note.
15. Untrusted text never in the title, a system dialog or a notification.
16. Closing never asks; minimising is allowed; the app restores itself for an approval request.
17. A frame watch of 10 seconds ends a session whose window does not draw.
18. One instance for each user; the app refuses root on Unix.
19. "Restart as administrator" only on the start screen, by `ShellExecuteExW`; nothing handed to the new instance.
20. "Set up command line" copies a program shipped beside the app; Windows gets the per-user `Path` entry; Unix gets the copy and a line to add, no edited shell files.
21. The audit log is shown as a path, with "Show log folder"; the app opens no log file.
22. Two additions to the event surface: a kind in `ConnectorError::Unavailable`, the log's path in `SessionActive`; the user directories defined once in `reach-host`.
23. Translations as two exhaustive `match`es; `sys-locale` for the first language.
24. `egui_kittest` as a development dependency, without pixel comparison.
25. No screen-reader support in this milestone.

## Tests

By the layers of [testing.md](../../engineering/testing.md). The window is thin over a model that is fully tested; a few tests of the drawn window close the gap between the two.

| What | Where | How |
|---|---|---|
| Character rules | `reach-text` | The unit and property tests that are in `reach-term` today, moved. `reach-term`'s own tests pass unchanged. |
| Setup text | `reach-proto` | Unit: the wire form built by hand, round trip, with and without token, at the largest size, every single changed character, every truncation, an invite pasted, chat mangling, leftover bytes, `ws://` to a public host, an unknown version, `Debug` without the token, buffers sized once. Property: `decode(encode(x)) == x`; `decode` never panics on any text nor on checksummed bytes. |
| Setup text | `fuzz/` | Target `setup_text` with seeds, and a dictionary with the prefix. Listed in testing.md and threat 13. |
| `setup-text` command | `crates/reachshell/tests/` | Output decodes to what was given; nothing else on standard output; the token is in no error; exit codes. |
| The model | `reach-app`, unit | For every `HostEvent` in every screen: the next screen and the effects. The table "Every event" is the list of cases. Every end and spend reason has its sentence. Time passed in: countdowns, durations, the frame watch and its reset after a gap. |
| The model | `reach-app`, property | Over any sequence of events and actions: it never panics; `Decide(Pick(c))` is returned only on the approval screen, only for `Allow`, and `c` is the six digits typed since that request came; kept bytes never exceed the bound; no entry that runs is dropped; a `Shown` holds only what `printable` allows. |
| Translations | `reach-app`, unit | Every `Text` in both languages is not empty and has the same names to fill in; no German sentence has "Vermittlungsserver"; no sentence is the same in both languages unless it is on a short list (`Relay`, `OK`). Completeness itself is the compiler's. |
| Settings store | `reach-app`, component | On a real disk in a directory of the test: a stored file open to others is refused (Unix), a link is not followed, a file over 4 KiB is refused, the stored one wins over the file beside, "Forget" removes it, the written file is 0600 from creation. |
| Search-path value | `reach-app`, unit and property | Adding is idempotent, removing takes exactly our entry, other entries and their order survive, with and without a trailing semicolon. |
| The app against the real host core | `crates/reach-e2e/tests/app.rs` | The driver and the model, no window: a relay, a real host core, the real helper. A whole session with a command, both streams, a transfer each way and `info`; the end by each side; a wrong code; deny; no answer; expiry; a relay that refuses the token; a relay that is not there and comes back. |
| The window | `reach-gui`, with `egui_kittest` | Each screen state in both languages is drawn without a panic at 640 by 480; every action the screen offers has an enabled control with its translated name, and there is no control beyond those; "Allow connection" is disabled with five digits and enabled with six; typing into the boxes produces the `Action`s. No pixels are compared. |
| Platform | `reach-gui`, on its system | Windows: the `Path` value round trip in a registry key of the test's own. The elevation prompt cannot be automated; it is in the manual session. |
| The program | pre-release workflow | The checks listed under "The app on each system". |
| By hand | before the milestone is called done | A session on a freshly set up machine of each system, from the download, German and English; on Windows also "Restart as administrator" under the same and under another account, a remote-desktop session, and the window minimised during a session. |

**Security invariants, the window's side.** The numbers are those of the threat model; the full-stack ones live in `reach-e2e`.

- `invariant_1_the_app_cannot_approve_without_the_typed_code` (e2e): for sequences of actions that do not contain the right six digits followed by `Allow`, the session never becomes active and the helper's channel is never opened. With the property test of the model above.
- `invariant_1_no_candidate_reaches_a_screen` (`reach-app`): after `ApprovalRequested`, no screen state in its `Debug` form, and no text the model hands out, contains any of the three candidates.
- `invariant_5_the_window_is_built_visible` (`reach-gui`): the viewport is not invisible, not minimised, in the task bar.
- `invariant_5_a_host_starts_only_from_a_drawn_screen` (`reach-app`): `StartHost` is an effect of `GetHelp` and `NewInvite` and of nothing else, in any state.
- `invariant_5_disconnect_is_offered_wherever_a_helper_is_connected` (`reach-app`, and drawn in `reach-gui`): the approval screen and the live view offer `Disconnect` or `Deny`, and the invite screen `Cancel`, in every state they can be in.
- `invariant_5_a_window_that_draws_nothing_ends_the_session` (e2e): frames stop while a command runs; the session ends within the limit and the command's process is gone. And its counterpart: a minimised window keeps its session.
- `invariant_6_closing_the_window_ends_every_process` (e2e): `CloseWindow` while a command with a grandchild runs; nothing of it survives, and the audit log is closed.
- `invariant_7_the_access_token_is_on_no_screen_and_in_no_log` (e2e): a session through a relay with a known token; the token is in no screen state, no translated text, no diagnostic line and neither audit log, searched in the forms the existing test of invariant 7 uses.

Every guard gets its test seen red, as testing.md asks; the change descriptions list guard, test and observed failure. The new entry points for tests (`reach_proto` needs none; `reach-app` exposes the driver's event trait, which is its real interface) are added to testing.md's table only if one turns out to be needed.

## New dependencies

| Crate | For | Why existing code does not serve | Maintained by | `cargo deny` |
|---|---|---|---|---|
| `eframe`, `egui` | the window | ADR 0002 | Emil Ernerfeldt and Rerun | see below |
| `sys-locale` | the system's language at first start | on macOS and Windows that is a system call behind `unsafe`, which this would otherwise add to the `platform` module twice | 1Password | MIT or Apache-2.0 |
| `winresource` (build, Windows) | icon, version and manifest in the `.exe` | compiling a resource file needs the system's resource compiler found and called | Benjamin Richner, the maintained fork of `winres` | MIT |
| `egui_kittest` (development) | drawing a screen without a window and asking what is on it | `egui` can run a frame headless by itself, but finding a control by name and role in what it drew is what this crate is | the `egui` maintainers, released with it | as `egui` |

Features: `eframe` with `default-features = false`, then `default_fonts`, `glow`, `x11`, `wayland`. Not `accesskit`, `persistence` or anything for the web. `egui_kittest` without its `wgpu` and `snapshot` features.

Nothing new for: the clipboard (`egui`'s own, through `arboard`), opening the log folder (the system's file manager started by its full path with `std::process`, the folder as one argument, no shell), the instance lock (`std`), the files (`rustix`, in the tree), translations and settings (a few lines each), elevation and the search path (`windows-sys`, in the tree, with the features `Win32_UI_Shell`, `Win32_UI_WindowsAndMessaging` and `Win32_System_Registry`).

What `eframe` brings: `winit` and `raw-window-handle` (the rust-windowing group), `glutin` and `glow`, `arboard` (1Password) and `smithay-clipboard`, `epaint` with its fonts, `image` with `png` for the icon, the `objc2` family on macOS, `x11-dl` or `x11rb` and the `wayland-*` and `smithay-client-toolkit` crates on Linux. It is by far the largest addition the project has made.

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
  - Threat 12: closing the window, a crash of the window thread, log-off on Windows.
  - Threat 13: the setup text, the two settings files and the language file among the parsers; the fuzz target.
  - Threat 24 is the terminal's. A new threat beside it for the window: the same aims, the defences under "Untrusted text in a window", and the residual risk (glyphs the fonts lack, look-alike letters, a long command that scrolls, a toolkit that may one day reorder text, copies of the invite and of a pasted setup text that `egui` keeps and does not wipe).
  - Threat 25: the app reads no environment variable and takes no secret as an argument; the stored setup text is a secret in a file.
  - A new threat: a setup text that leaks, or that a stranger hands to a host person. Who holds one can use that relay (threat 17) and reach no computer. A stranger's setup text points the app at the stranger's relay, which sees what any relay sees and can deny service; it is also the first step of a fraud by telephone, which the sentence on the setup screen and the warning with the invite answer. Residual: an elevated app reads a setting that unelevated programs of the same account can write, which changes the relay and nothing else.
  - A new threat: the app changes the user's search path and puts a program there. Per-user folder, appended last, asked first, undone by a button; residual as for every per-user installation.
  - Invariant 5 says "on a terminal or in a window", with what a window can and cannot check (minimised, covered) and the new tests by name.
- **testing.md.** The GUI row names `reach-app` and `reach-gui` and what each tests; the fuzz row gains `setup_text`.
- **rust-guidelines.md.** "Structure": the window draws only what `reach-app` hands it; untrusted text reaches a screen only as `Shown`.
- **README.md.** Status, "How it works" (a window for the host person), where the pre-release builds are and what the system says about an unsigned one.
- **The v1 design** is dated and stays as it was approved. The ADRs below say what replaced which part.

ADRs:

- **0011 — One app for both sides, beside the command-line program.** Replaces "GUI on the host side only" of the v1 design.
- **0012 — The relay is set up by one pasted text.** Format family, what it carries, why not two fields, a file alone or an address with a token in it.
- **0013 — The verification code is typed in every front end.** Replaces "picks it from three" of the v1 design: a click on one of three is right one time in three for a person who was told nothing, a typed code one time in a million, and no code on the screen leaves nothing to read out to a caller.
- **0014 — A window the person minimised is still a live view; a window that does not draw is not.** If the user confirms open question 5.

## Debt paid in this milestone

- Picking from three is gone from the glossary, the overview and the threat model, where it described a window that will not be built; and from the host core, if the user agrees (open question 1).
- The per-user directories are defined once, in a library, instead of in the `reachshell` executable.
- The character rules have a crate of their own instead of being a public corner of the terminal front end that `reachshell` reaches into.
- `InviteError` tells a setup text from other text, so that the two cannot be mixed up without a word.

## Order of work

Each slice is usable and tested when it lands.

1. **A window on three systems.** An empty `reach-gui` that opens a window with the start screen's words, built by the pre-release workflow for all four targets. Exit: it opens on the three test machines, the Windows virtual machine and a remote-desktop session among them; it exits 2 without a display on Linux; `cargo deny check` is green on the real tree; the renderer is settled. Nothing else is built before this holds.
2. **`reach-text`.** The move, with no change in what any program prints.
3. **Setup text.** The codec, its fuzz target, `reachshell setup-text`, `InviteError::ASetupText`, ADR 0012, glossary and threat model. Usable: a helper can make one.
4. **The app without a window.** `reach-app`: model, translations, driver, with the two additions to the event surface and the move of the user directories. The whole of "Get help" runs in `reach-e2e` against the real host core, and the window-side invariant tests are there. ADR 0013 and the corrected documents.
5. **The window.** Screens 2 to 6 over the model, closing, signals, the frame watch, one instance. Then the settings store with screen 1 and Settings. Usable: "Get help" from a build, with a relay. ADR 0011 and 0014, overview, threat model, testing.md.
6. **Packaging.** Icon, manifest, bundle, archives, the checks in the workflow, README. Usable: download, double-click.
7. **Restart as administrator.**
8. **Set up command line.**
9. **The manual sessions**, and what they turn up.

## To verify while planning

- That `eframe` builds on a bare Linux runner without development packages, and which system packages the `xvfb` check needs.
- Whether `eframe` calls `update` for a minimised window on each system, and how it reports minimised; the frame watch is specified so that either answer works.
- That a Wayland session under GNOME gives the window a title bar with a close button.
- That `eframe`'s features can be cut down as listed, read from `cargo tree`.
- That `egui` still lays text out left to right without reordering, in the version that is taken.
- How `eframe` reports a window it cannot create, on each system, and that it does so before the app's code starts anything.

## Open questions for the user

1. **Remove the three candidates from the host core?** `ApprovalRequested` still carries the real code among two decoys, for a window that will not use them. The app drops them unread, but they are the real code in a front end's memory with no purpose. Removing the field and the drawing of decoys touches `approval.rs`, which decision 11 leaves alone. *Recommendation:* remove them in slice 4, with ADR 0013; the comparison of the typed code is in the core already and does not change.
2. **The warning's wording.** The mockup says "Only continue if you know the person helping you." Terminal mode adds "and asked for this help yourself", which is the sentence that speaks to a call from a stranger. *Recommendation:* add it in both languages.
3. **"Set up command line" in the smaller form?** A copy and, on Windows, the per-user `Path`; on macOS and Linux a copy to `~/.local/bin` and a line to add by hand, since nothing else works there without administrator rights or edited shell files. *Recommendation:* yes, as the last slice; the full form comes with the installer.
4. **No screen-reader support in this milestone?** It would add AccessKit and, on Linux, a D-Bus stack. *Recommendation:* leave it out now and decide with milestone 4, when the dependency tree of the window is known and settled.
5. **Invariant 5 for a window.** "The app never hides itself; a person may minimise it; a window that should draw and does not ends the session." This rewrites the text of a security invariant. *Recommendation:* accept, with ADR 0014.
6. **The names.** `reachshell-app` for the file, `io.github.reachshell.app` as the bundle identifier. The identifier is hard to change once builds are signed in milestone 4. *Recommendation:* accept both, unless a domain of the project's own is to be used for the identifier.
