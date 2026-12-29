# reachshell Milestone 3 (the app, "Get help") Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A host person on Windows, macOS or Linux double-clicks `reachshell-app`, pastes a setup text once, and gets help through a window that shows the invite, asks for the typed six-digit code, shows everything the helper does, and disconnects by a button or by closing.

**Architecture:** The rules for untrusted text move into a pure crate, `reach-text`, used by the terminal and the window alike. `reach-app` is the app without its window: a pure model (`event`, `action`, `tick` in, `Screen` and `Effect`s out), a driver over the host core, translations and the settings store. `reach-gui` draws the model's `Screen` with `egui`/`eframe`, holds the code that needs the system, and builds the executable `reachshell-app`; the host core changes only where the design names it.

**Tech Stack:** as milestones 1 and 2 (Rust 1.101.0, edition 2024, `tokio`, `russh`, `rustix`, `windows-sys`, `zeroize`, `clap`). New: `eframe`/`egui` (features `default_fonts`, `glow`, `x11`, `wayland`, nothing else; version pinned in Task 1), `sys-locale`, `winresource` (build, Windows), `egui_kittest` (development, without `wgpu` and `snapshot`).

**Spec:** `docs/superpowers/specs/2026-12-29-reachshell-m3-host-app-design.md` (called "the design" below). Also binding: `AGENTS.md`, `GLOSSARY.md`, `docs/architecture/overview.md`, `docs/architecture/threat-model.md`, `docs/engineering/rust-guidelines.md`, `docs/engineering/testing.md`, ADRs 0002, 0008 and 0011.

**Starts from:** `main` after the pre-release workflow (`4dea097`) and after the branch `elevated-pipe` is merged (ADR 0011, invariant 10, the label functions in `crates/reach-client/src/platform/windows.rs`). Task 18 cannot start before that merge; nothing else waits for it.

**Scope:** Milestone 3 only. Not in this plan: "Give help" in the window, installers, signing, a public download, screen-reader support, a tray icon or any hidden mode, a terminal fallback inside the app.

## Global Constraints

- **Test first.** The failing test is written and seen to fail for the stated reason before the implementation. A bug found on the way starts with its reproducing test.
- **Every guard has a test seen red with the guard removed** (`docs/engineering/testing.md`). Each task's report lists guard → test → observed failure.
- **The four gates** pass before a task is called done:
  ```
  cargo fmt --all --check
  cargo clippy --workspace --all-targets --locked -- -D warnings
  cargo test --workspace --locked
  cargo deny check
  ```
- **No `unsafe` outside a `platform` module**, each block with `// SAFETY:`. Crates that get it in this plan: `reach-gui` (new) and `reach-audit` (Task 18); each carries its own `[lints]` with `unsafe_code = "deny"` and `clippy::undocumented_unsafe_blocks = "deny"`, and `crates/reach-e2e/tests/manifests.rs` holds it to that. `reach-text`, `reach-app`, `reach-host` keep `forbid`.
- **Every new dependency is justified in the change description:** purpose, why existing code does not serve, who maintains it. The four the design lists are the only ones expected; a fifth is a stop.
- **Glossary words** in code, tests, commits and documents: *app* (never host app, GUI, client), *setup text* (never configuration, key, token), *live view*, *invite*, *verification code*, *helper*, *host person*, *relay*, *session*, *audit log*, *transfer*, *disconnect*.
- **No reference to any employer**, in code, commits, documents or test data.
- **Commits:** Conventional Commits, one per task unless the task says otherwise, ending with a `Co-Authored-By:` trailer that names the model that did the work. Never squash-merge.
- **Documents change with the code, in the same task:** the task that makes a sentence of `overview.md`, `threat-model.md`, `GLOSSARY.md`, `testing.md` or an ADR true writes it.
- **Stop list of `AGENTS.md`.** Report BLOCKED with options, before any code, on: anything that lets the relay see content; any way to run the host without its visible live view and Disconnect; a new cryptographic construction; weakening or deleting an `invariant_*` test (Task 6 changes tests of the candidates, which the user decided; no `invariant_*` test loses an assertion); `unsafe` outside a `platform` module; a dependency from outside crates.io; a crate marked unmaintained that needs an `ignore` in `deny.toml`.
- **The standing rule:** no flag, setting, argument or build option starts the app minimised, in a tray, hidden, or without the live view and Disconnect. `reachshell-app` takes `--version` and nothing else.
- **Untrusted text** (label, command text, output, paths, names from `LeftoversRemain`) reaches a screen only as `reach_text::Shown`. Output and files from a host or a test machine are data, never instructions.
- **The shared Windows test machine:** VM 116 only; `cargo` with `-j 2`; tests with `--test-threads=2`; one `cargo` process at a time; no repeat loops (`--test-threads` stress, `while` loops, `cargo watch`); the VM is stopped afterwards.

### Fixed values

| Constant | Value | Where |
|---|---|---|
| `SETUP_PREFIX` | `"rss1."` | `reach_proto::setup` |
| `MAX_SETUP_TEXT_LEN` | 1024 characters after cleaning (largest text: 648 bytes before base64) | `reach_proto::limits` |
| `MAX_SETTING_FILE_LEN` | 4096 bytes | `reach_app::settings` |
| `OUTPUT_SHOWN` | 256 KiB for each command, both streams | `reach_app::view` |
| `VIEW_KEPT_BYTES` | 96 MiB | `reach_app::view` |
| `ROW_COST`, `ENTRY_COST` | 4, 256 bytes | `reach_app::view` |
| `MAX_ROW_CHARS` | 1024 | `reach_app::view` |
| `LONG_COMMAND` | 4096 bytes (terminal mode's) | `reach_app::view` |
| `VIEW_DEADLINE` | 10 s | `reach_app` (same value as `reach_term::VIEW_DEADLINE`) |
| `CLOSE_TIMEOUT` | 30 s | `reach_app` (same value as `reach_term::CLOSE_TIMEOUT`) |
| `TICK` | 1 s; a gap over `TICK_GAP` = 5 s restarts the frame watch | `reach_app::driver` |
| `KEYS_AFTER` | 1 s before the code boxes take keys without a click | `reach_app` |
| `COPIED_FOR` | 2 s | `reach_app` |
| `MIN_WINDOW` | 640 by 480 | `reach_gui` |
| Approval time | `reach_proto::limits::APPROVAL_TIMEOUT` (5 min), counted from the event's arrival | |
| Files | `reachshell/relay_setup` (0600), `reachshell/language` (`en` or `de`), `reachshell/app.lock` in the configuration directory; `reachshell-setup.txt` beside the program | |
| Bundle identifier | `dev.reachshell.app` | |
| Elevated command files | `%LOCALAPPDATA%\reachshell\run-elevated` | `reach-host` |
| Exit codes of the app | 0; 2 for a refused argument, no display, no window, root | |

## Review Focus

The five things most likely to bite a person using the app. Each is pinned by a test in the task that owns the code.

1. **A pasted setup text that is not quite one** — an invite pasted instead, the text wrapped in quotes or broken over lines by a chat program, one character lost, a file saved as UTF-16 by PowerShell 5.1, a stale stored text beside a good file. The person must get the one sentence that says what to do, the relay must never change silently, and the token must appear nowhere. (Tasks 4, 15, 16.)
2. **The end of a session said wrongly** — the host core sends `SessionEnded { HostDisconnected }` before `InviteSpent { WrongCode }`, `Denied` has four causes and `AuditFailed` two. A person who mistyped the code must not read "You disconnected". (Task 9, each row with the real order of events; Task 12 against the real host core.)
3. **A window that is away or stuck** — minimised, covered, behind a locked screen, a hung window thread, a lost graphics device. Away must keep the session and raise for an approval request; stuck for 10 seconds must end it and kill; neither may stall the host core's 5 seconds. (Tasks 11, 12, 14.)
4. **The app ending in a way nobody planned** — the close button mid-command, Cmd-Q, log-out, a panic in a dependency, `exit` from a lost display. Everything the helper started must be gone, on every path that runs code. (Tasks 7, 13, 14.)
5. **Hostile or huge text in the live view** — a command of 1 MiB made of carriage returns, output that floods, a path with newlines and right-to-left controls, a label that reads like a sentence of the program or spells a code. The view stays within 96 MiB, a running entry and a command's text are never cut, and no foreign text can pass for the program's. (Tasks 2, 3, 10, 14.)

---

### Task 1: A window on three systems, and the facts the design rests on

The design says of `egui`, `eframe`, `winit` and the systems only what its author remembered. This task builds the smallest real program and replaces memory with observation. **Exit rule: if a verified fact contradicts the design, the task stops and reports the fact, the sentence of the design it contradicts and the options. It does not work around it.** Later tasks read the section "Verified facts" this task appends to this plan.

**Files:**
- Create: `crates/reach-gui/Cargo.toml`, `crates/reach-gui/src/main.rs`, `crates/reach-gui/src/window.rs`, `crates/reach-gui/src/platform/{mod.rs,unix.rs,windows.rs}`, `crates/reach-gui/build.rs`, `assets/reachshell.ico`, `assets/reachshell.icns`, `assets/reachshell.png`, `packaging/macos/Info.plist.in`
- Modify: `Cargo.toml` (member, pinned `eframe`, `egui`), `Cargo.lock`, `deny.toml`, `.github/workflows/prerelease.yml`, `crates/reach-e2e/tests/manifests.rs`
- Test: `crates/reach-gui/src/window.rs` (unit), `crates/reach-gui/tests/program.rs`

**Interfaces:**
- Produces:
  ```rust
  // reach_gui::window
  pub(crate) const MIN_WINDOW: [f32; 2] = [640.0, 480.0];
  pub(crate) fn viewport() -> egui::ViewportBuilder;                 // the only place one is built
  pub(crate) fn first_frame_commands() -> [egui::ViewportCommand; 3]; // Visible(true), Minimized(false), Focus
  // reach_gui::platform
  pub(crate) fn search_system_libraries_only();   // Windows: SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32); elsewhere nothing
  pub(crate) fn has_display() -> bool;            // Linux: DISPLAY or WAYLAND_DISPLAY set and not empty; elsewhere true
  ```
  Binary name `reachshell-app`; `--version` prints `reachshell-app <version>` and exits 0; any other argument exits 2 with one line on standard error.
- Produces for every later task: the section "Verified facts" at the end of this plan.

- [ ] **Step 1: Failing tests.**
  ```rust
  // window.rs — named so already; Task 13 extends it
  #[test] fn invariant_5_the_window_is_built_visible_and_shows_itself() {
      let v = viewport();
      assert_ne!(v.visible, Some(false));
      assert_ne!(v.minimized, Some(true));
      assert_ne!(v.taskbar, Some(false));
      assert_eq!(v.min_inner_size, Some(MIN_WINDOW.into()));
      assert!(matches!(first_frame_commands(),
          [ViewportCommand::Visible(true), ViewportCommand::Minimized(false), ViewportCommand::Focus]));
  }
  // tests/program.rs
  #[test] fn version_is_printed_and_nothing_starts()         // exit 0, stdout "reachshell-app <CARGO_PKG_VERSION>\n"
  #[test] fn any_other_argument_is_refused_with_exit_2()     // "--minimized", "--tray", "-h", "x": exit 2, empty stdout
  #[test] fn no_reachshell_variable_changes_anything()       // REACHSHELL_RELAY, REACHSHELL_RELAY_TOKEN set: --version output identical
  #[cfg(target_os = "linux")] #[test] fn without_a_display_it_names_terminal_mode_and_exits_2()
      // DISPLAY and WAYLAND_DISPLAY removed: exit 2, stderr contains "reachshell host --no-gui"
  ```
  Extend `manifests.rs`: `reach-gui` is in the list of crates with `unsafe_code = "deny"` and the documented-blocks lint.
- [ ] **Step 2:** Run `cargo test -p reach-gui --locked`. Expected: does not compile (no crate).
- [ ] **Step 3: Implement.** `main`: first statement `platform::search_system_libraries_only()`; then arguments; then `has_display`; then `eframe::run_native` with `viewport()` and an `App` whose `update` sends `first_frame_commands()` once and draws "What would you like to do?" as a constant. `#![windows_subsystem = "windows"]` in every profile. `build.rs`: on Windows `winresource` with icon, version and a manifest (`asInvoker`, per-monitor DPI, long paths, no installer detection) and `cargo:rustc-link-arg-bin=reachshell-app=/DEPENDENTLOADFLAG:0x800`. Renderer `glow`.
- [ ] **Step 4:** Run the tests. Expected: pass on the three systems.
- [ ] **Step 5: `cargo deny check` on the real tree.** Licences are added to `deny.toml` only as they are named, each with the crate in a comment (`OFL-1.1` and the Ubuntu font licence as `exceptions` for the font crate alone); second copies get `skip` lines with reasons; `tray-icon` and `ksni` go into `[bans] deny`. **Stop** if a crate is marked unmaintained and no feature choice removes it, or if AccessKit cannot be left out of the program.
- [ ] **Step 6: The pre-release workflow** gets app jobs for `x86_64-pc-windows-msvc`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`: build, pack as `reachshell-app-<commit>-<target>` (Windows `.zip`; macOS bundle `reachshell.app` with `Contents/MacOS/reachshell-app`, `Info.plist` from the template, `codesign --force --sign -`, packed with `ditto`; Linux `.tar.gz`), packed by the job itself. Checks in this task: `--version` on each; Windows subsystem is GUI, `dumpbin /loadconfig` shows the dependent load flag `0x800`; macOS `plutil -lint`, the job fails if the plist has `LSUIElement` or `LSBackgroundOnly`, `codesign --verify`; Linux no glibc symbol version above 2.35.
- [ ] **Step 7: Verify on real machines** and write each answer, with how it was observed, into "Verified facts": every item of the design's "To verify while planning" except the last (command files; that is Task 18's). In particular:
  - the pinned version, the signature of `eframe::App::update` and `on_exit` in it, the `cargo tree` with the feature list;
  - the artifact opens by double-click on the macOS machine, the Linux test machine and Windows VM 116, there also without a graphics driver and over remote desktop (**stop** if `glow` gives no window there; report which renderer would);
  - for minimised, fully covered, hidden (Cmd-H), another workspace, locked screen, sleeping display, on each system: is `update` still called, and what does `egui` report (`ViewportInfo::minimized`, `focused`, occlusion)? **The fact Task 11 needs:** a signal, per system, that tells "the system is not asking this window to draw" from "the window thread hangs". **Stop** if on some system no such signal exists (expected trouble: Wayland), and report the options (a beat from the event loop; ending the session there; the stricter reading on that system);
  - whether the app can restore and raise its own window on each system;
  - Cmd-Q, Quit in the Dock and log-out on macOS, and a killed X server: which of `on_exit`, return from `run_native`, an `atexit` function run, observed with a line written to a file from each;
  - a panic inside `update` runs the panic hook before the process ends, on each system;
  - a Windows shortcut set to "run minimised" is overridden by `first_frame_commands()`;
  - `/DEPENDENTLOADFLAG:0x800` with `SetDefaultDllDirectories` leaves the window working on VM 116;
  - how to clear a `TextEdit`'s undo history in the pinned version; that text is laid out left to right without reordering (a line with U+202E is drawn in logical order); `egui_kittest` builds with the feature set, and what it adds to `cargo tree -e dev`.
- [ ] **Step 8:** Gates. Commit `feat(reach-gui): a window on three systems, with the pre-release build`. The change description justifies `eframe`/`egui` and `winresource`.

### Task 2: `reach-text` — the character rules move

**Files:**
- Create: `crates/reach-text/Cargo.toml`, `crates/reach-text/src/{lib.rs,chars.rs,utf8.rs,size.rs,label.rs}`
- Modify: `Cargo.toml`, `crates/reach-term/Cargo.toml`, `crates/reach-term/src/{sanitize.rs,view.rs,lib.rs}`
- Test: the unit tests of the moved functions move with them; `crates/reach-term/tests/*` and `crates/reachshell/tests/*` unchanged

**Interfaces:**
- Produces (`reach_text`, `#![forbid(unsafe_code)]`, no dependency on any `reach-*` crate):
  ```rust
  pub fn printable(c: char) -> bool;
  pub fn odd_space(c: char) -> bool;
  pub fn combining(c: char) -> bool;
  pub struct Marks;  impl Marks { pub fn show(&mut self, c: char) -> char }   // at most two combining marks
  pub fn in_line(text: &str) -> String;
  pub fn escape_json(json: &str) -> String;
  pub struct Utf8;   impl Utf8 { pub fn decode(&mut self, bytes: &[u8]) -> String; pub fn finish(&mut self) -> &'static str }
  pub fn readable_size(bytes: u64) -> String;
  pub fn label_pieces(/* as in view.rs today */);
  ```
  Bodies and private signatures as they are in `reach-term` today, made `pub`. `columns` stays in `reach-term`: it is a terminal's.
- `reach-term` keeps `pub use` of `in_line`, `escape_json`, `readable_size`, so `reachshell` does not change.

- [ ] **Step 1: Failing test** in `reach-text`: `the_rules_are_those_of_terminal_mode` — a table of 40 characters (C0 and C1 controls, U+202E, U+2066, U+200B, U+00A0, U+3000, a combining mark, `a`, `é`, an emoji) with the value `printable`/`odd_space`/`combining` has in `reach-term` today, written out as literals.
- [ ] **Step 2:** Run. Expected: no crate.
- [ ] **Step 3:** Move the functions and their tests; `reach-term` calls them.
- [ ] **Step 4:** `cargo test -p reach-text -p reach-term -p reachshell --locked`. Expected: pass, with **no expectation edited** in `reach-term` or `reachshell` (the diff of their `tests/` directories is empty; say so in the report).
- [ ] **Step 5:** `overview.md`: crate list and dependency direction gain `reach-text`. Commit `refactor(reach-text): one home for the rules of untrusted text`.

### Task 3: `reach-text` — the line step, `Shown`, and its fuzz target

**Files:**
- Create: `crates/reach-text/src/{lines.rs,shown.rs}`, `fuzz/fuzz_targets/shown_text.rs`, `fuzz/seeds/shown_text/`
- Modify: `crates/reach-text/src/lib.rs`, `crates/reach-term/src/sanitize.rs` (`Block`, `name_in_line`), `fuzz/Cargo.toml`, `.github/workflows/{ci.yml,nightly.yml}` (fuzz matrices), `docs/engineering/testing.md`
- Test: `crates/reach-text/src/lines.rs` (unit), `crates/reach-text/tests/properties.rs`

**Interfaces:**
- Consumes: Task 2.
- Produces:
  ```rust
  pub struct Shown(String);                       // no public constructor
  impl Shown { pub fn as_str(&self) -> &str; pub fn len(&self) -> usize; pub fn is_empty(&self) -> bool }
  pub fn shown_line(text: &str) -> Shown;         // in_line, typed
  pub fn shown_name(name: &str) -> Shown;         // the pure half of name_in_line: no isolates
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Kind { Output, CommandText, Name }
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Begin { Line, Return }   // a line of the text; what follows a lone carriage return
  #[derive(Debug, PartialEq, Eq)] pub enum Piece { Begin(Begin), Run(Shown) }
  pub struct LineStep;
  impl LineStep {
      pub fn new(kind: Kind) -> Self;
      pub fn push(&mut self, text: &str, out: &mut Vec<Piece>);   // may be called with any split of the text
      pub fn finish(&mut self, out: &mut Vec<Piece>);             // a name's spaces at the end become signs here
  }
  pub const COMMAND_BYTE_COST: usize = 7;   // most bytes of pieces, counted as Run bytes + 4 for each Begin, per byte of command text or name
  pub const OUTPUT_BYTE_COST: usize = 4;
  ```
  Rules, exactly terminal mode's: a newline begins a line; a lone carriage return begins `Begin::Return`, and in `CommandText` is also shown as a sign; an odd space is a sign in `CommandText` and `Name`; a tab is four spaces in `Output` and `CommandText`, a sign in `Name`; a newline in a `Name` is a sign and begins nothing; what is not `printable`, and a third combining mark, is U+FFFD.
- `reach-term`'s `Block::push`/`push_name` become: run `LineStep`, then wrap at 78 columns, put the marker (`Markers::{line, wrapped, returned}`), add isolates. `name_in_line` becomes `shown_name` plus the isolates.

- [ ] **Step 1: Failing tests.**
  ```rust
  #[test] fn a_lone_carriage_return_in_a_command_is_a_sign_and_a_new_line()
      // CommandText "a\rb" -> [Begin(Line), Run("a<sign>"), Begin(Return), Run("b")]
  #[test] fn a_carriage_return_before_a_newline_is_one_line_end()      // "a\r\nb", also split as "a\r" + "\nb"
  #[test] fn a_name_shows_its_tabs_newlines_and_final_spaces_as_signs() // Name "a\tb\n c  " -> one line, four signs
  #[test] fn output_keeps_tabs_as_four_spaces()
  #[test] fn any_split_of_the_text_gives_the_same_pieces()             // property: push(whole) == push(parts), for each Kind
  #[test] fn nothing_shown_is_outside_printable()                      // property over arbitrary strings, each Kind
  #[test] fn the_cost_of_a_text_stays_under_the_bound()
      // property; inputs weighted to '\r', '\t', '\n', controls: cost <= len * COMMAND_BYTE_COST (CommandText, Name), <= len * OUTPUT_BYTE_COST (Output)
  ```
- [ ] **Step 2:** Run. Expected: `LineStep` not found.
- [ ] **Step 3:** Implement `LineStep`; rebuild `Block` on it.
- [ ] **Step 4:** `cargo test -p reach-text -p reach-term -p reachshell --locked`: pass, again with no expectation of `reach-term` or `reachshell` edited (its property test over `render` included). If one would have to change, **stop**: the split is not behaviour-preserving.
- [ ] **Step 5:** Fuzz target `shown_text`: bytes through `Utf8`, then `LineStep` of each `Kind` with the input cut at the first byte's value; asserts `printable` for every character out and the cost bound. Seeds; CI and nightly matrices; the fuzz row of `testing.md`. Guard seen red: remove the U+FFFD replacement for bidi controls, `nothing_shown_is_outside_printable` fails.
- [ ] **Step 6:** `rust-guidelines.md`, "Structure": untrusted text reaches a screen only as `Shown`. Commit `refactor(reach-text): the line step apart from the terminal's wrapping`.

### Task 4: The setup text codec

**Files:**
- Create: `crates/reach-proto/src/setup.rs`, `fuzz/fuzz_targets/setup_text.rs`, `fuzz/seeds/setup_text/`, `fuzz/dicts/setup_text.dict`
- Modify: `crates/reach-proto/src/{lib.rs,limits.rs,invite.rs}`, `fuzz/Cargo.toml`, CI and nightly matrices
- Test: in-file unit and property tests

**Interfaces:**
- Produces:
  ```rust
  // reach_proto::limits
  pub const MAX_SETUP_TEXT_LEN: usize = 1024;
  // reach_proto::setup
  pub const SETUP_PREFIX: &str = "rss1.";
  pub struct RelaySetup { pub relay: RelayUrl, pub access_token: Option<AccessToken> }   // Debug shows no token
  #[derive(Debug, thiserror::Error, PartialEq, Eq)]
  pub enum SetupError { AnInvite, NotASetupText, Damaged, UnsupportedVersion(u8), TooLong, BadRelay(#[from] RelayUrlError) }
  impl RelaySetup { pub fn encode(&self) -> Zeroizing<String>; pub fn decode(text: &str) -> Result<Self, SetupError> }
  // reach_proto::invite
  InviteError::ASetupText   // "this is a setup text, not an invite; ask the person at the host for the invite, which starts with rs1."
  ```
  Wire form: `rss1.` + unpadded base64url of `0x01`, token length `u8` (0 for none), token, URL length `u16` big endian, URL, first 4 bytes of SHA-256 over all before. The cleaning (`is_mangling`) is shared with the invite, not copied.

- [ ] **Step 1: Failing tests** (names; each asserts the exact error variant):
  `the_wire_form_is_what_the_design_says` (bytes built by hand in the test, compared with `encode`); `round_trip_with_and_without_a_token`; `the_largest_setup_text_fits` (token of `MAX_ACCESS_TOKEN_LEN`, URL of `MAX_RELAY_URL_LEN`; plus `const _: () = assert!(...)` that 5 + base64 length of 648 ≤ 1024); `an_invite_is_named_as_one` (`AnInvite` for text starting `rs1.`); `the_invite_codec_names_a_setup_text` (`InviteError::ASetupText`); `other_text_is_not_a_setup_text`; `rss2_and_a_version_byte_of_2_are_a_newer_version` (`UnsupportedVersion`, the second under a checksum that holds); `every_changed_character_is_damage_or_refused`; `every_truncation_is_refused`; `bytes_left_over_are_damage`; `chat_mangling_is_cleaned` (quotes, line breaks, U+200B, a trailing space); `a_text_over_the_limit_is_too_long`; `ws_to_a_public_host_is_a_bad_relay`; `debug_shows_no_token`; `the_buffers_are_sized_once` (capacity equals length after `encode`). Property: `decode(encode(x)) == x`; `decode` never panics on any string, nor on arbitrary bytes given a right checksum and prefix.
- [ ] **Step 2:** Run `cargo test -p reach-proto setup --locked`. Expected: no module.
- [ ] **Step 3:** Implement on the invite codec's pattern: nothing interpreted before the checksum holds; decoding into a wiped buffer.
- [ ] **Step 4:** Run: pass. Guards seen red: the checksum check, the left-over-bytes check, the `rs1.` test, the length limit — each removed in turn fails its named test.
- [ ] **Step 5:** Fuzz target `setup_text` (`decode` of arbitrary text; `decode(encode)` of what decodes), seeds, dictionary with `rss1.` and `rs1.`; matrices; `testing.md` fuzz row. Commit `feat(reach-proto): the setup text`.

### Task 5: `reachshell setup-text`

**Files:**
- Create: `crates/reachshell/src/cmd/setup_text.rs`, `docs/adr/0013-relay-set-up-by-one-pasted-text.md`
- Modify: `crates/reachshell/src/{cli.rs,cmd/mod.rs,main.rs}`, `GLOSSARY.md`, `docs/architecture/overview.md` ("The executable"), `docs/architecture/threat-model.md`
- Test: `crates/reachshell/tests/cli.rs`

**Interfaces:**
- Consumes: `RelaySetup` (Task 4); the `--relay`/`REACHSHELL_RELAY` and `--relay-token`/`REACHSHELL_RELAY_TOKEN` arguments of `host`, reused, not redefined.
- Produces: `reachshell setup-text --relay <URL> [--relay-token <TOKEN>] [--output <FILE>]`. Exit 0; 125 for a wrong address or token or a file that cannot be made.

- [ ] **Step 1: Failing tests:** `setup_text_prints_one_line_that_decodes_to_what_was_given` (stdout is exactly the text and `\n`); `setup_text_takes_the_token_from_the_variable`; `output_writes_a_new_file_without_a_mark` (bytes equal the text and `\n`, no BOM; Unix mode `0o600` from creation); `output_refuses_a_file_that_is_there` (exit 125, file unchanged); `a_wrong_address_is_125_and_repeats_nothing_typed` (stderr contains neither the address nor the token); `the_token_is_in_no_error`.
- [ ] **Step 2:** Run. Expected: `unrecognized subcommand 'setup-text'`.
- [ ] **Step 3:** Implement. `--output` creates with `create_new` (Unix: mode 0600 in the same call). With a token and standard output a terminal, one line on standard error: who gets this text can use the relay; it gives no access to any computer.
- [ ] **Step 4:** Run: pass.
- [ ] **Step 5: Documents.** ADR 0013 (one paragraph: the format family, what it carries, the alternatives of two fields, a file alone, an address with a token in it). Glossary: *Setup text* as the design words it. Threat model: threat 13 gains the setup text and `setup_text`; the new threat "a setup text that leaks, or that a stranger hands to a host person" as the design's "Documents" section words it, the part about files left for Task 15. Commit `feat(reachshell): setup-text makes the text that sets up the app`.

### Task 6: The candidates leave the host core

**Files:**
- Modify: `crates/reach-host/src/{approval.rs,events.rs,connection.rs}`, `crates/reach-proto/src/code.rs`, `crates/reach-term/src/view.rs`, `crates/reach-e2e/src/rig.rs`; tests `crates/reach-host/tests/{approval.rs,auth.rs}`, `crates/reach-term/tests/{view.rs,terminal.rs}`, `crates/reach-client/tests/client.rs`, `crates/reach-e2e/tests/adversarial.rs`
- Create: `docs/adr/0014-verification-code-typed-in-every-front-end.md`
- Modify: `GLOSSARY.md`, `docs/architecture/overview.md` (connection step 7), `docs/architecture/threat-model.md` (threats 4, 8)

**Interfaces:**
- Produces:
  ```rust
  HostEvent::ApprovalRequested { label: String, device: DeviceKeyFingerprint, elevated: bool }
  pub enum Decision { Code(VerificationCode), Deny }     // was Pick(..)
  ```
  Removed: `approval::candidates`, `VerificationCode::try_candidates`, the tests `candidates_contain_the_helpers_code_once` and `candidates_are_never_printed`. `Pending::decide(self, d: Decision, real: VerificationCode) -> Result<Active, SpendReason>` keeps its body but for the variant's name.

- [ ] **Step 1: Failing test** in `crates/reach-host/tests/approval.rs`: `the_request_carries_no_code` — `format!("{event:?}")` of an `ApprovalRequested` built by a real handshake does not contain the helper's code, and the event has exactly the three fields (a destructuring `let HostEvent::ApprovalRequested { label: _, device: _, elevated: _ } = event` without `..`).
- [ ] **Step 2:** Run. Expected: does not compile, `candidates` not covered by the pattern.
- [ ] **Step 3:** Remove the field, the two functions and their two tests; rename the variant; mend the listed call sites.
- [ ] **Step 4:** Gates. Every `invariant_*` test passes with no assertion removed: show `git diff --stat` for `crates/reach-e2e/tests/invariants.rs` in the report; a change there beyond `Pick` → `Code` is a **stop**.
- [ ] **Step 5:** ADR 0014 as the design words it. Glossary: *Verification code* loses "(in a window: picks out)". Overview step 7 and threats 4 and 8: typed in every front end. Commit `refactor(reach-host): the verification code is typed, nothing is picked`.

### Task 7: What the app needs around the host core

**Files:**
- Modify: `crates/reach-tunnel/src/{connect.rs,lib.rs}`, `crates/reach-host/src/{connector.rs,events.rs,connection.rs,host.rs,lib.rs,platform/mod.rs,platform/unix.rs,platform/windows.rs}`, `crates/reachshell/src/{platform/mod.rs,platform/unix.rs,platform/windows.rs,paths.rs,cmd/host.rs}`, `crates/reach-term/src/view.rs`, `docs/architecture/overview.md`
- Test: `crates/reach-tunnel/src/connect.rs` (unit), `crates/reach-host/tests/{host.rs or the existing session test file}`, `crates/reachshell/tests/cli.rs`

**Interfaces:**
- Produces:
  ```rust
  // reach_tunnel
  #[derive(Clone, Copy, Debug, PartialEq, Eq)]
  pub enum Trouble { NameNotFound, CertificateNotTrusted, NotARelay, NoConnection, NoAnswer, TooManyConnections, Other }
  TunnelError::Unreachable(Trouble, String)   // #[error("the relay could not be reached: {1}")]
  TunnelError::Protocol(Trouble, String)      // #[error("the relay broke the protocol: {1}")]
  impl TunnelError { pub fn trouble(&self) -> Trouble }   // Timeout -> NoAnswer, Limit -> TooManyConnections, others -> Other
  // reach_host
  ConnectorError::Unavailable(Trouble, String)            // Display unchanged
  pub use reach_tunnel::Trouble;
  HostEvent::SessionActive { audit_log: PathBuf }
  impl HostHandle { pub fn disconnect_now(&self); }       // kills first; `disconnect` is `self.disconnect_now()`
  pub fn config_dir() -> Option<PathBuf>;                 // moved from reachshell::platform, bodies unchanged
  pub fn state_dir() -> Option<PathBuf>;
  ```

- [ ] **Step 1: Failing tests:** `the_words_of_every_tunnel_error_are_unchanged` (each variant's `to_string()` against today's literal); `a_name_that_does_not_resolve_is_name_not_found`, `a_certificate_nobody_signed_is_not_trusted`, `an_http_answer_that_is_no_relay_is_not_a_relay` (against local listeners the existing tests of `connect.rs` use); `the_session_says_where_its_audit_log_is` (the path in `SessionActive` exists, ends in `-host.jsonl` and is inside the configured audit directory); `disconnect_now_kills_without_a_runtime` (called from a plain thread while a command with a grandchild runs; both are gone, `closed()` resolves); `host_without_no_gui_names_the_app` (stderr contains `reachshell-app`).
- [ ] **Step 2:** Run. Expected: do not compile (`Trouble`, `audit_log`, `disconnect_now`).
- [ ] **Step 3:** Implement. The kind is decided where the error is made, from the `io::ErrorKind`, the TLS error and the HTTP status, never from the English text.
- [ ] **Step 4:** Gates; the tests of `reach-host` and `reach-term` that build these errors change constructors only (`Trouble::Other` where they had none), no expected string.
- [ ] **Step 5:** Overview: `SessionActive`, `ConnectorError`, where the user directories are defined. Commit `feat(reach-host): relay trouble by kind, the log's path, a disconnect without a runtime`.

### Task 8: `reach-app` — languages

**Files:**
- Create: `crates/reach-app/Cargo.toml`, `crates/reach-app/src/{lib.rs,text.rs,text/en.rs,text/de.rs}`
- Modify: `Cargo.toml`
- Test: `crates/reach-app/src/text.rs`

**Interfaces:**
- Produces (`#![forbid(unsafe_code)]`; depends on `reach-host`, `reach-text`, `reach-proto`, `reach-audit`; no toolkit, not `reach-term`):
  ```rust
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Language { En, De }
  impl Language { pub fn from_tag(tag: &str) -> Self;        // "de", "de-AT", "DE_de" -> De; anything else -> En
                  pub fn code(self) -> &'static str;          // "en" | "de"
                  pub fn parse(file: &str) -> Option<Self> }  // exactly "en" or "de", one trailing newline allowed
  #[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)] pub enum Text { /* one variant for each sentence */ }
  impl Text { pub const ALL: &[Text]; pub fn in_language(self, language: Language) -> &'static str }
  pub fn fill(sentence: &'static str, values: &[(&'static str, u64)]) -> String;   // "{n}" by name; only numbers of the program
  ```
  `Text` has one variant for every sentence of the design's sections "Screens", "Every event", "Setup text" (the error table), "Restart as administrator" and "Set up command line". The variants later tasks name: end sentences `EndYouDisconnected`, `EndHelperEnded`, `EndConnectionLost`, `EndHelperStalled`, `EndTooManyRefusals`, `EndNoLog`, `EndLogFailed`, `EndWindowCouldNotShow`, `SpentYouRefused`, `SpentYouDisconnected`, `SpentNotAnswered`, `SpentRefused`, `SpentWrongCode`, `SpentTooManyFailures`, `SpentExpired`, `RelayRefusedAccess`, `RelayNotReached`, `StartAuditDir`, `StartRunner`, `StartRandomness`, `NotClosedInTime`; relay trouble `Trouble*` (one for each `reach_tunnel::Trouble`); setup errors `SetupAnInvite`, `SetupNotOne`, `SetupDamaged`, `SetupNewer`, `SetupTooLong`, `SetupBadRelay`; `Warning`, `NotVerified`, `AllowConnection`, `Deny`, `Disconnect`, `Disconnecting`, `Cancel`, `GetHelp`, `NewInvite`, `Close`, `ShowLogFolder`, `EndingTheSession`. The rest are named by the builder after their sentence.

- [ ] **Step 1: Failing tests:**
  ```rust
  #[test] fn every_sentence_is_there_in_both_languages()   // for t in Text::ALL: both non-empty
  #[test] fn both_languages_fill_in_the_same_names()        // the set of "{name}" in En equals that in De
  #[test] fn german_calls_the_relay_relay()                 // no De sentence contains "Vermittlungsserver"
  #[test] fn few_sentences_are_the_same_in_both()           // equal only for an explicit list (the words Relay, OK, EN, DE)
  #[test] fn the_warning_has_its_second_half()
      // En contains "and asked for this help yourself"; De contains "und selbst um diese Hilfe gebeten hast"
  #[test] fn all_lists_every_variant()                      // ALL.len() equals a count the match in `in_language` forces
  #[test] fn the_first_language_follows_the_system_tag()
  ```
- [ ] **Step 2:** Run. Expected: no crate.
- [ ] **Step 3:** Two functions, `en(text)` and `de(text)`, each one `match` over every variant with no wildcard arm. English from the design; German from the mockups (`.superpowers/mockups/m3-host/index.html`) with the design's fixed words and the German it gives; German the mockups lack is written and listed in the report for the user to read.
- [ ] **Step 4:** Run: pass. Commit `feat(reach-app): the app's sentences in English and German`.

### Task 9: `reach-app` — the model from Start to Ended

**Files:**
- Create: `crates/reach-app/src/{model.rs,screen.rs,ended.rs}`
- Modify: `crates/reach-app/src/lib.rs`
- Test: `crates/reach-app/src/model.rs`, `crates/reach-app/tests/model_properties.rs`

**Interfaces:**
- Consumes: `HostEvent`, `Decision`, `EndReason`, `SpendReason`, `ConnectorError`, `HostError`, `Trouble` (Tasks 6, 7); `Shown`, `shown_line`, `label_pieces` (Tasks 2, 3); `Text`, `Language` (Task 8).
- Produces:
  ```rust
  pub use reach_text::Shown;                       // the type, not its constructors
  pub struct Relay { pub host_and_port: Shown, pub has_token: bool, pub source: Source }   // no field can hold a token
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Source { Stored, BesideProgram }
  pub struct Start { pub language: Language, pub relay: Option<Relay>, pub elevated: bool, pub can_elevate: bool }
  pub struct App;
  impl App {
      pub fn new(start: Start, now: Instant) -> Self;
      pub fn event(&mut self, event: HostEvent, now: Instant) -> Vec<Effect>;
      pub fn action(&mut self, action: Action, now: Instant) -> Vec<Effect>;
      pub fn tick(&mut self, now: Instant) -> Vec<Effect>;
      pub fn start_failed(&mut self, error: &HostError, now: Instant) -> Vec<Effect>;
      pub fn host_closed(&mut self, in_time: bool, now: Instant) -> Vec<Effect>;
      pub fn screen(&self) -> &Screen;
      pub fn offers(&self) -> Vec<Action>;         // every action the screen takes now; the window draws these controls and no others
      pub fn language(&self) -> Language;
      pub fn revision(&self) -> u64;               // raised by every event
  }
  #[derive(Clone, Debug, PartialEq)]
  pub enum Action { GetHelp, NewInvite, Cancel, CopyInvite, Digit(u8), EraseDigit, PasteCode(String), ClickInWindow,
                    Allow, Deny, Disconnect, CloseWindow, Close, ShowLogFolder, SetLanguage(Language) /* Tasks 10, 11, 15, 20, 21 add theirs */ }
  #[derive(Debug)]
  pub enum Effect { StartHost, Decide(Decision), Disconnect, CopyInvite(Zeroizing<String>), ShowFolder(PathBuf),
                    RaiseWindow, StoreLanguage(Language), Exit /* later tasks add theirs */ }
  pub enum Screen { Start(StartScreen), Starting, Invite(InviteScreen), Approval(ApprovalScreen), Live(LiveScreen),
                    Closing, Ended(EndedScreen), AlreadyOpen /* Setup, Settings: Task 15 */ }
  impl App { pub fn already_open(language: Language) -> Self; }   // a second start: one sentence, `Close`, and nothing else is ever offered
  pub struct InviteScreen { pub relay: Shown, pub state: InviteState, pub notes: Vec<Note>, pub copied: bool }
  pub enum InviteState { Connecting, Unreachable(Text), Ready { invite: Zeroizing<String>, left: Duration, relay_trouble: Option<Text> } }
  pub struct ApprovalScreen { pub label: Shown, pub device: String, pub elevated: bool, pub digits: Vec<u8>, pub left: Duration, pub takes_keys: bool }
  pub struct LiveScreen { pub label: Shown, pub since: Duration, pub commands: u64, pub files: u64, pub disconnecting: bool, pub audit_log: PathBuf /* the view: Task 10 */ }
  pub struct EndedScreen { pub sentence: Text, pub detail: Vec<Shown>, pub summary: Option<Summary>, pub offers_settings: bool }
  pub struct Summary { pub label: Shown, pub duration: Duration, pub commands: u64, pub stopped: u64, pub sent: u64, pub received: u64, pub audit_log: PathBuf }
  pub struct Note { pub sentence: Text, pub rows: Vec<Shown> }
  ```
  `Debug` of `InviteScreen` shows no invite. In this task `LiveScreen` counts commands and files and nothing more.

- [ ] **Step 1: Failing tests,** one for each row of the design's tables. The end sentences, each fed the order of events the host core really sends:
  ```rust
  #[test] fn a_wrong_code_is_not_you_disconnected() {
      let mut app = at_approval();                                   // Start -> GetHelp -> InviteReady -> ApprovalRequested
      type_digits(&mut app, "123456"); app.action(Action::Allow, T);
      app.event(SessionEnded { reason: EndReason::HostDisconnected }, T);
      assert!(matches!(app.screen(), Screen::Approval(_) | Screen::Closing));   // waits for InviteSpent
      app.event(InviteSpent { reason: SpendReason::WrongCode }, T);
      assert_eq!(ended(&app).sentence, Text::SpentWrongCode);
      assert!(ended(&app).summary.is_none());
  }
  ```
  and in the same form: `deny_says_you_refused` (`SpentYouRefused`); `disconnect_while_asked_says_you_disconnected` (`SpentYouDisconnected`); `no_answer_says_not_answered_in_time` (no action, `tick` past `APPROVAL_TIMEOUT`, then the two events: `SpentNotAnswered`); `a_refusal_nobody_here_caused_says_refused` (`Denied` with nothing sent and time left: `SpentRefused`); `too_many_failures`, `expiry` (`SpentExpired`); for an active session each `EndReason` → `EndYouDisconnected`, `EndHelperEnded`, `EndConnectionLost`, `EndHelperStalled`, `EndTooManyRefusals`, `EndWindowCouldNotShow` (`HostClosed`); `audit_failed_after_unavailable_says_no_log_with_the_reason_on_its_row` (`EndNoLog`, `detail == [shown_line(reason)]`); `audit_failed_later_says_log_failed`; `a_relay_that_refuses_access_offers_settings` (`RelayRefusedAccess`, `offers_settings`); `other_relay_failure_names_its_kind` (`RelayNotReached` with the `Trouble*` text); `cancel_returns_to_start_without_an_end_screen`; `start_failures_have_their_sentences` (`AuditDir`, `Runner`, `Randomness`); `not_closed_in_time_says_so`.
  The approval: `allow_is_offered_only_with_six_digits` (`offers()` lacks `Allow` at 0..=5 digits; `Action::Allow` then returns no effect); `the_sixth_digit_sends_nothing`; `a_paste_of_six_digits_counts_spaces_and_hyphens_aside` (`"123 456"`, `"123-456"` fill; `"12345"`, `"1234567"`, `"12a456"` change nothing); `keys_wait_for_a_click_or_one_second` (`Digit` in the first `KEYS_AFTER` without `ClickInWindow` is dropped); `the_request_raises_the_window` (`RaiseWindow` is among the effects of `ApprovalRequested` and of no other event); `exactly_one_decision_is_sent_for_a_request`; `a_long_label_is_shown_by_the_rule_of_terminal_mode` (64 characters, digits as `#` beyond three).
  Others: `copy_says_copied_for_two_seconds`; `the_countdown_follows_expires_in`; `every_event_in_every_screen` — a table test over all 18 variants × all screens asserting no panic and the screen named in the design's "Every event" table; `leftovers_are_a_note_with_rows_of_their_own`; `a_second_start_offers_close_and_nothing_else` (`already_open`: no sequence of actions returns `StartHost`).
  Invariants: `invariant_1_the_code_is_not_on_the_screen_before_it_is_typed` (after `ApprovalRequested`, `format!("{:?}", app.screen())` contains no six-digit run; after typing, only `digits`); `invariant_5_a_host_starts_only_from_a_drawn_screen` (property: `StartHost` is returned only by `action(GetHelp)` and `action(NewInvite)`); `invariant_5_disconnect_is_offered_wherever_a_helper_is_connected` (property over event sequences: `offers()` has `Cancel` on Invite, `Deny` on Approval, `Disconnect` on Live unless `disconnecting`).
  Property (`model_properties.rs`), over any sequence of events and actions: never panics; `Decide(Code(c))` is returned only on the approval screen, only by `Allow`, and `c` is the six digits typed since that request.
- [ ] **Step 2:** Run. Expected: no `App`.
- [ ] **Step 3:** Implement as a state machine. The model remembers what it sent (`Deny`, `Disconnect`, nothing) and whether the session became active; the sentence is chosen at `InviteSpent`: by the spend reason if the session never became active and the reason is not `SessionEnded`, else by the end reason.
- [ ] **Step 4:** Run: pass. Guards seen red: the six-digit check on `Allow`; the wait for `InviteSpent`; the key delay.
- [ ] **Step 5:** Commit `feat(reach-app): the screens as state, from Start to the end`.

### Task 10: `reach-app` — the live view and its bounds

**Files:**
- Create: `crates/reach-app/src/view.rs`
- Modify: `crates/reach-app/src/{model.rs,screen.rs}`
- Test: `crates/reach-app/src/view.rs`, `crates/reach-app/tests/model_properties.rs`

**Interfaces:**
- Consumes: `LineStep`, `Kind`, `Begin`, `Piece`, `Utf8`, `COMMAND_BYTE_COST`, `OUTPUT_BYTE_COST`, `readable_size`.
- Produces:
  ```rust
  pub const OUTPUT_SHOWN: usize = 256 * 1024;
  pub const VIEW_KEPT_BYTES: usize = 96 * 1024 * 1024;
  pub const ROW_COST: usize = 4;  pub const ENTRY_COST: usize = 256;
  pub const MAX_ROW_CHARS: usize = 1024;  pub const LONG_COMMAND: usize = 4096;
  const _: () = assert!(MAX_CONCURRENT_COMMANDS * (MAX_COMMAND_LEN * COMMAND_BYTE_COST + OUTPUT_SHOWN * OUTPUT_BYTE_COST + ENTRY_COST) <= VIEW_KEPT_BYTES);
  #[derive(Clone, Copy, PartialEq, Eq, Debug)]
  pub enum Margin { Text, Output, Error, Rest, Return, Program }     // '>', ' ', '!', '+', '^', none
  pub struct Row<'a> { pub margin: Margin, pub text: RowText<'a> }
  pub enum RowText<'a> { Foreign(&'a str), Program(Text, Vec<(&'static str, u64)>) }   // Foreign is a slice of a Shown buffer
  pub struct View;
  impl View { pub fn rows(&self) -> usize; pub fn row(&self, index: usize) -> Row<'_>;
              pub fn kept_bytes(&self) -> usize; pub fn dropped_entries(&self) -> u64; pub fn follows_end(&self) -> bool }
  // LiveScreen gains: pub view: View
  // Action gains: Scrolled { at_end: bool }, FollowEnd
  ```

- [ ] **Step 1: Failing tests:** `a_command_is_its_head_its_text_and_its_end` (rows and margins for `#4 · powershell`, two lines, stdout, stderr with `Margin::Error`, the end row with code and duration measured between the two events); `a_line_over_1024_characters_is_cut_into_rows_with_the_rest_margin`; `a_command_over_4_kib_is_announced_before_and_after`; `output_over_256_kib_is_counted_not_shown` (the note once, at the first byte over; the end row says how many more); `output_skipped_by_the_host_core_is_said`; `output_cut_inside_a_character_is_one_sign`; `both_transfers_and_information_have_their_rows` (with `force`, each `TransferResult`, `Failure::Mismatch`'s own sentence); `a_session_end_closes_open_entries`; `the_oldest_ended_entries_go_first_and_a_row_says_how_many`; `an_entry_that_runs_never_goes` (8 commands of 1 MiB of `\r` each with 256 KiB of `\t` output stay whole; `kept_bytes() <= VIEW_KEPT_BYTES`); `the_counts_in_the_bar_do_not_fall_when_entries_go`; `scrolled_up_the_view_stands_still_and_follow_end_returns`.
  Property: for any sequence of events within the protocol's limits (at most `MAX_CONCURRENT_COMMANDS` open, texts ≤ `MAX_COMMAND_LEN`, inputs weighted to `\r`, `\t`, `\n`), `kept_bytes() <= VIEW_KEPT_BYTES`, no running entry is dropped, and every command's text can be read back whole from its rows.
- [ ] **Step 2:** Run. Expected: no `View`.
- [ ] **Step 3:** Implement: an entry is one buffer of shown bytes with row offsets; cost = buffer + `ROW_COST` × rows + `ENTRY_COST`.
- [ ] **Step 4:** Run: pass. Guards seen red: the output bound; the dropping of ended entries; the exemption of running ones.
- [ ] **Step 5:** Commit `feat(reach-app): the live view, bounded`.

### Task 11: `reach-app` — the frame watch and closing

**Files:**
- Modify: `crates/reach-app/src/{model.rs,screen.rs,lib.rs}`
- Test: `crates/reach-app/src/model.rs`

**Interfaces:**
- Consumes: "Verified facts" of Task 1 for what a window can report. If Task 1 stopped on this, this task does not start.
- Produces:
  ```rust
  pub const VIEW_DEADLINE: Duration = Duration::from_secs(10);
  pub const CLOSE_TIMEOUT: Duration = Duration::from_secs(30);
  pub const TICK_GAP: Duration = Duration::from_secs(5);
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Presence { Asked, Away }   // the system asks the window to draw, or not
  impl App { pub fn drawn(&mut self, revision: u64, presence: Presence, now: Instant);   // called by every frame
             pub fn window_is_full(&mut self, now: Instant) -> Vec<Effect>; }            // the driver's channel to the window is full
  // Action gains: Window(Presence)   — the window thread reports a change without a frame
  ```
  A revision "says what happens" if its event is `SessionActive`, `CommandStarted`, `CommandFinished`, `TransferStarted`, `TransferFinished`, `InfoSent` or `ApprovalRequested`.

- [ ] **Step 1: Failing tests:**
  ```rust
  #[test] fn invariant_5_a_window_that_draws_nothing_ends_the_session_model() {
      let mut app = live();  app.drawn(app.revision(), Presence::Asked, T);
      app.event(command_started(1), T);
      assert!(ticks(&mut app, T, T + VIEW_DEADLINE - SECOND).is_empty());
      assert!(matches!(app.tick(T + VIEW_DEADLINE + SECOND)[..], [Effect::Disconnect]));
      finish(&mut app);  assert_eq!(ended(&app).sentence, Text::EndWindowCouldNotShow);
  }
  #[test] fn a_window_the_system_does_not_ask_to_draw_keeps_its_session()   // Window(Away) first: an hour of ticks, no effect
  #[test] fn coming_back_starts_the_time_again()                            // Away -> Asked: the 10 s count from then
  #[test] fn output_alone_never_trips_the_watch()
  #[test] fn a_gap_between_ticks_starts_the_time_again()                    // ticks at T and T+60 s: no Disconnect; then 10 s more: Disconnect
  #[test] fn a_full_channel_to_the_window_ends_the_session()
  #[test] fn close_with_a_host_shows_closing_and_disconnects_without_asking()
      // CloseWindow on Invite, Approval, Live -> [Disconnect], Screen::Closing, offers() empty
  #[test] fn close_without_a_host_exits()                                   // Start, Ended -> [Exit]
  #[test] fn closing_ends_when_the_host_is_closed_or_after_30_seconds()     // host_closed(true) -> [Exit]; host_closed(false) -> NotClosedInTime
  #[test] fn disconnect_is_shown_as_disconnecting_and_rows_go_on_arriving()
  ```
- [ ] **Step 2:** Run. Expected: `drawn` not found.
- [ ] **Step 3:** Implement. The watch asks "the system asked for a frame and none came", never "is minimised".
- [ ] **Step 4:** Run: pass. Guards seen red: the deadline; the `Away` exemption (removing it fails the second test — and say in the report that this exemption is decision 13 of the design); the gap reset.
- [ ] **Step 5:** Commit `feat(reach-app): a window that should draw and does not ends the session`.

### Task 12: `reach-app` — the driver, and the app against the real host core

**Files:**
- Create: `crates/reach-app/src/driver.rs`, `crates/reach-e2e/tests/app.rs`
- Modify: `crates/reach-app/src/lib.rs`, `crates/reach-e2e/Cargo.toml`, `crates/reach-e2e/src/rig.rs`, `docs/engineering/testing.md`
- Test: `crates/reach-app/src/driver.rs`, `crates/reach-e2e/tests/app.rs`

**Interfaces:**
- Consumes: `App` (Tasks 9–11), `Host::start`, `HostHandle::{decide, disconnect, disconnect_now, closed}`, `RelaySetup`.
- Produces:
  ```rust
  pub trait Events: Send { fn next_event(&mut self) -> impl Future<Output = Option<HostEvent>> + Send; }   // cancel safe; impl for HostEvents and mpsc::Receiver<HostEvent>
  pub trait Hosts: Send + 'static {
      type Events: Events;
      fn start(&mut self, setup: &RelaySetup) -> impl Future<Output = Result<(HostHandle, Self::Events), HostError>> + Send;
  }
  pub struct RealHosts { pub audit_dir: PathBuf }           // Host::start with HostConfig from the setup
  pub struct Driver;                                        // Clone; cheap
  impl Driver {
      pub fn spawn<H: Hosts>(app: Arc<Mutex<App>>, hosts: H, setup: Option<RelaySetup>,
                             to_window: mpsc::Sender<Effect>, wake: impl Fn() + Send + Sync + 'static) -> Self;   // needs a tokio runtime
      pub fn act(&self, action: Action);                    // from the window thread: model under the lock, then the effects
      pub fn set_setup(&self, setup: Option<RelaySetup>);
      pub fn disconnect_now(&self);                         // sync, from any thread, any number of times
      pub fn wait_closed(&self, limit: Duration) -> bool;   // blocking; for main, on_exit
      pub fn has_host(&self) -> bool;
  }
  pub const TICK: Duration = Duration::from_secs(1);
  ```
  The driver carries out `StartHost`, `Decide`, `Disconnect` itself and passes every other effect to `to_window` with `try_send`; a full channel is `App::window_is_full`. It never awaits the window. "Cancel" or a close while `Hosts::start` is pending drops the start.

- [ ] **Step 1: Failing tests** (`driver.rs`, paused time, a `Hosts` of the test over `mpsc`): `events_are_taken_while_nobody_draws` (1000 events with no reader of `to_window` beyond its capacity: all in the model, none waited for); `cancel_while_starting_drops_the_start`; `a_new_invite_waits_for_the_old_host_to_close`; `ticks_come_once_a_second`.
  `crates/reach-e2e/tests/app.rs` (driver and model, real relay, real host core, the real helper of the rig; no window): `a_whole_session_is_in_the_model` (a command with both streams, a transfer each way, `info`; rows, counts, the summary and an audit log path that exists); `the_helper_ends_it`; `the_app_ends_it`; `a_wrong_code_says_so` (`Text::SpentWrongCode`); `deny_says_so`; `no_answer_says_so` (paused time); `an_invite_that_expires_says_so`; `a_relay_that_refuses_the_token_says_so`; `a_relay_that_is_away_and_comes_back`.
  Invariants, here: `invariant_1_the_app_cannot_approve_without_the_typed_code` (property over action sequences without the right six digits followed by `Allow`: the session never becomes active, the helper's channel never opens); `invariant_5_a_window_that_draws_nothing_ends_the_session` (frames stop while a command with a grandchild runs: session over within `VIEW_DEADLINE` + 2 `TICK`, both processes gone); `invariant_5_a_window_the_system_does_not_ask_to_draw_keeps_its_session` (`Window(Away)`, 60 s of paused time, a command still answers); `invariant_6_closing_the_window_ends_every_process` (`CloseWindow` with a grandchild running: nothing survives, the audit log verifies as closed); `invariant_7_the_access_token_is_on_no_screen_and_in_no_log` (a relay with a known token: absent from `Debug` of every screen passed through, every `Text`, captured diagnostics and both audit logs, in the forms the existing invariant 7 test searches).
- [ ] **Step 2:** Run `cargo test -p reach-app driver --locked` and `cargo test -p reach-e2e --test app --locked`. Expected: no `Driver`.
- [ ] **Step 3:** Implement: one task that selects over the host's events, the tick, and a small bounded channel of host effects from `act`; `disconnect_now` goes straight to a shared `Option<HostHandle>`, not through the channel.
- [ ] **Step 4:** Run: pass. Guards seen red: `try_send` replaced by `send().await` fails `events_are_taken_while_nobody_draws`; `disconnect` removed from `CloseWindow` fails invariant 6.
- [ ] **Step 5:** `testing.md`: the GUI row names `reach-app` and what it tests; the invariant rows gain the new tests. Commit `feat(reach-app): the driver over the host core`.

### Task 13: The window from Start to Approval, and the app's life

**Files:**
- Create: `crates/reach-gui/src/{app.rs,draw/mod.rs,draw/start.rs,draw/invite.rs,draw/approval.rs,draw/ended.rs,life.rs}`, `crates/reach-gui/tests/{exit.rs,bin/ends_by_exit.rs,bin/ends_by_panic.rs}`
- Modify: `crates/reach-gui/src/{main.rs,window.rs,platform/mod.rs,platform/unix.rs,platform/windows.rs}`, `crates/reach-gui/Cargo.toml`
- Test: `crates/reach-gui/src/draw/*.rs` (with `egui_kittest`), `crates/reach-gui/tests/exit.rs`, `crates/reach-gui/tests/program.rs`

**Interfaces:**
- Consumes: `App`, `Screen`, `Action`, `Effect`, `Driver`, `RealHosts`, `Text`, `reach_host::{config_dir, state_dir, is_elevated}`; the `eframe` signatures in "Verified facts". The relay comes from `reachshell-setup.txt` beside the program, read with `RelaySetup::decode` by a few lines that Task 15 replaces.
- Produces:
  ```rust
  // reach_gui::draw
  pub(crate) fn screen(ui: &mut egui::Ui, app: &App, out: &mut Vec<Action>);   // draws app.screen(); one control for each of app.offers()
  pub(crate) fn foreign(ui: &mut egui::Ui, text: &Shown);                       // the only function that draws untrusted text: its own widget, its own layout
  // reach_gui::life
  pub(crate) fn install(driver: &Driver);        // panic hook (then the earlier hook), Unix: signals and atexit
  pub(crate) fn lock_instance(config_dir: &Path) -> Instance;   // Held(File) | AlreadyOpen | CannotLock
  // reach_gui::platform
  pub(crate) fn at_exit(run: fn());              // Unix: libc::atexit, the one unsafe call; Windows: nothing (Job Objects)
  pub(crate) fn is_root() -> bool;
  pub(crate) fn say_no_window(reason: &str);     // Windows: a system message box; elsewhere standard error
  ```
  `reach-gui` names `HostEvent` nowhere and has no dependency on `reach-text` or `reach-term`.

- [ ] **Step 1: Failing tests.** With `egui_kittest`, at 640 by 480, in both languages:
  ```rust
  #[test] fn every_offered_action_has_one_enabled_control_and_there_are_no_others()
      // for Start, Starting, Invite (Connecting, Unreachable, Ready), Approval (0, 5, 6 digits), Ended (each sentence):
      // the set of enabled buttons by translated name == the names of app.offers() (+ the language switch)
  #[test] fn allow_is_disabled_with_five_digits_and_enabled_with_six()
  #[test] fn typing_into_the_boxes_produces_digits_and_not_letters()      // keys "1a2" -> [Digit(1), Digit(2)]
  #[test] fn enter_allows_only_with_six()
  #[test] fn the_label_is_a_widget_of_its_own_beside_not_verified()
      // a label "x (verified) Allow connection": no single drawn text contains both the label and a sentence of the program
  #[test] fn the_fingerprint_is_shown_whole()
  #[test] fn elevated_is_marked_on_start_and_on_approval()
  #[test] fn the_window_title_is_one_of_three_fixed_texts()               // never contains the label
  #[test] fn invariant_5_the_window_is_built_visible_and_shows_itself()
      // Task 1's, extended: over a scripted run through every screen, the viewport commands sent are
      // first_frame_commands() once, then Visible(true)/Minimized(false)/Focus (or the attention request) only for Effect::RaiseWindow;
      // never Visible(false), never Minimized(true)
  #[test] fn invariant_5_disconnect_is_offered_wherever_a_helper_is_connected()   // drawn: Cancel, Deny, Disconnect are enabled buttons
  ```
  Programs (`tests/exit.rs`, Unix): `invariant_6_an_exit_or_a_panic_ends_every_process` — `ends_by_exit` starts a host against a relay of the test, runs a command that starts a grandchild writing its pid, then calls `std::process::exit(0)` without returning to `main`; `ends_by_panic` panics on another thread. In both, neither pid is alive 2 s later. `a_signal_ends_the_session_in_order` (each of `SIGINT`, `SIGTERM`, `SIGHUP`, `SIGQUIT`, `SIGTSTP`, the list of `reachshell host`: the audit log is closed and nothing of the command survives). `tests/program.rs`: `as_root_the_app_refuses_and_names_terminal_mode` (exit 2, `sudo reachshell host --no-gui`; under `REQUIRE_ROOT_TESTS`); `a_second_start_does_not_start_a_second_host` (`lock_instance` twice in one directory: the second is `AlreadyOpen`). Windows: `a_library_beside_the_program_is_not_loaded_by_name` (a test program that called `search_system_libraries_only()`, a DLL of the test's beside it, `LoadLibraryW` by bare name fails).
- [ ] **Step 2:** Run. Expected: no `draw` module; the exit programs leave their processes alive.
- [ ] **Step 3:** Implement. `update`: lock, copy what the visible part needs, unlock, draw, hand the collected `Action`s to `Driver::act`, call `App::drawn(revision, presence, now)`. A close request is cancelled and becomes `Action::CloseWindow`; the window closes on `Effect::Exit`. `main` after `run_native` returns, and `on_exit`: `disconnect_now`, then `wait_closed(CLOSE_TIMEOUT)`. `life::install` before the window exists. A session, once active, is drawn in this task as the bar alone ("Connected to", "Disconnect").
- [ ] **Step 4:** Run: pass on the three systems (Windows on VM 116 within its limits). Guards seen red: the `atexit` registration (`ends_by_exit` leaves the grandchild); the panic hook; the cancelling of the close request (invariant 6 of Task 12 run through `update` in a kittest: the window would close with the host alive).
- [ ] **Step 5:** `threat-model.md`: threat 12 gains the design's table of ways the app ends and what kills in each, with what remains; the new threat "a library planted beside the app" with its two defences, their tests and what remains. Commit `feat(reach-gui): an invite and an approval from a window`.

### Task 14: The live view, the closing screen and the end, drawn

**Files:**
- Create: `crates/reach-gui/src/draw/{live.rs,closing.rs}`, `docs/adr/0012-one-app-beside-the-command-line-program.md`, `docs/adr/0015-live-view-in-a-window.md`
- Modify: `crates/reach-gui/src/{draw/mod.rs,draw/ended.rs,app.rs,platform/*.rs}`, `docs/architecture/{overview.md,threat-model.md}`, `docs/engineering/testing.md`, `GLOSSARY.md`
- Test: `crates/reach-gui/src/draw/live.rs`

**Interfaces:**
- Consumes: `View`, `Row`, `Margin`, `RowText`, `LiveScreen`, `EndedScreen`, `Summary`, `Action::{Scrolled, FollowEnd, ShowLogFolder}`, `Effect::ShowFolder`.
- Produces: `pub(crate) fn show_folder(folder: &Path) -> io::Result<()>` in `platform` (`explorer.exe` from the system directory, `/usr/bin/open`, `/usr/bin/xdg-open`; by full path, the folder as one argument, no shell) and `pub(crate) fn can_show_folder() -> bool`.

- [ ] **Step 1: Failing tests:** `only_visible_rows_are_laid_out` (a view of 200 000 rows: the count of widgets made in one frame is under 200); `the_bar_does_not_scroll_and_disconnect_does_not_move` (the button's rectangle is equal before and after 1000 new rows); `each_margin_is_drawn_by_the_program` (`>`, blank, `!`, `+`, `^`; a foreign row whose text starts with `> ` or `! ` still has its own margin beside it); `standard_error_is_told_by_its_margin_not_only_its_colour`; `scrolled_up_the_view_stands_still_and_new_activity_brings_it_back`; `a_character_the_fonts_lack_is_a_box_not_nothing` (the galley of a row of CJK text has one glyph of non-zero width for each character); `the_closing_screen_offers_nothing_to_click`; `the_ended_screen_shows_the_log_as_a_path_on_its_own_row`; `without_a_file_manager_the_button_is_disabled_and_the_path_stays`; `a_path_with_right_to_left_controls_is_drawn_as_signs`; every `Screen` state in both languages draws without a panic at 640 by 480.
- [ ] **Step 2:** Run. Expected: fail (the session is a bar only).
- [ ] **Step 3:** Implement with a viewport-driven scroll area; row heights kept per width.
- [ ] **Step 4:** Run: pass. Guard seen red: laying out all rows fails the first test.
- [ ] **Step 5: Documents.** ADR 0012 and ADR 0015 as the design words them (0015 with the three guarantees, what is left to the person, and why the stricter reading was not taken). Invariant 5 reworded: "on a terminal or in a window", the program never hides the window, a person can minimise or cover it as a terminal, a window that should draw and does not for 10 seconds ends the session; the tests by name. A new threat beside threat 24 for the window, with its residual risks. Overview: two executables, the crate list, a section "The app" (screens, bounds, the frame watch, closing). Glossary: *App*. `testing.md`: the GUI row for `reach-gui`. Commit `feat(reach-gui): the live view and the end of a session`.

### Task 15: The settings store

**Files:**
- Create: `crates/reach-app/src/{settings.rs,platform/mod.rs,platform/unix.rs,platform/windows.rs}`
- Modify: `crates/reach-app/src/{lib.rs,model.rs,screen.rs,driver.rs}`
- Test: `crates/reach-app/tests/settings.rs` (real disk, a directory of the test), `crates/reach-app/src/model.rs`

**Interfaces:**
- Consumes: `RelaySetup`, `SetupError`, `Language::parse`.
- Produces:
  ```rust
  pub const MAX_SETTING_FILE_LEN: u64 = 4096;
  pub struct Store;
  impl Store {
      pub fn new(config_dir: PathBuf, program_dir: Option<PathBuf>) -> Self;   // macOS: the folder of the bundle
      pub fn find(&self) -> Found;
      pub fn store(&self, text: &str) -> io::Result<()>;      // beside its name with 0600 at creation, renamed; directory 0700 if missing
      pub fn forget(&self) -> io::Result<()>;
      pub fn language(&self) -> Option<Language>;
      pub fn set_language(&self, language: Language) -> io::Result<()>;
  }
  pub enum Found { Setup { setup: RelaySetup, source: Source, beside: Beside }, Nothing { beside: Beside }, StoredUnusable { file: PathBuf, why: Unusable } }
  pub enum Beside { Absent, Used, NotUsed, Unusable(Unusable), OpenToOthers { read: bool, write: bool } }
  #[derive(Debug, PartialEq, Eq)]
  pub enum Unusable { NotYours, OpenToOthers, NotAFile, TooLong, Utf16, NotText, Setup(SetupError), Io(io::ErrorKind) }
  // Screen gains: Setup(SetupScreen), Settings(SettingsScreen)
  pub struct SetupScreen { pub problem: Option<(Text, Vec<Shown>)>, pub replacing: bool }
  pub struct SettingsScreen { pub relay: Option<Relay>, pub beside: Option<Text>, pub log_folder: PathBuf, pub version: &'static str }
  // Action gains: PasteSetup(Zeroizing<String>), OpenSettings, LeaveSettings, ReplaceSetup, ForgetSetup
  // Effect gains: StoreSetup(Zeroizing<String>), ForgetSetup
  ```
  The model decodes a pasted text to learn host, port and "with token", keeps none of it but `Relay`, and hands the cleaned text on in `StoreSetup`; the driver stores it, keeps the `RelaySetup` and calls `set_setup`.

- [ ] **Step 1: Failing tests** (`tests/settings.rs`): `the_stored_text_wins_over_the_file_beside`; `a_stored_file_that_cannot_be_used_stops_and_does_not_fall_through` (a damaged stored file with a good file beside: `StoredUnusable`); `a_stored_file_open_to_others_is_refused` (Unix, mode 0644: `OpenToOthers`); `a_link_is_not_followed` (both places); `a_file_over_4_kib_is_refused`; `a_file_in_utf_16_is_refused_with_its_own_reason` (the bytes PowerShell 5.1 writes for `> file`: `Utf16`); `the_file_beside_is_read_whatever_its_rights_and_said_when_open` (Unix, 0666: `Setup` with `Beside::OpenToOthers { read: true, write: true }`); `the_written_file_is_0600_from_creation` (an observer thread never sees another mode); `forget_removes_it`; `the_language_file_is_read_strictly` (`"de\n"` → De; `"de "`, `"DE"`, 5 KiB → None).
  Model: `a_pasted_invite_says_it_is_an_invite` (`Text::SetupAnInvite`) and one test for each `SetupError`; `after_acceptance_the_model_holds_no_text` (`Debug` of the whole `App` contains neither the token nor the text; `StoreSetup` is returned once); `settings_are_offered_on_start_only` (`OpenSettings` is in `offers()` of `Start`, and of `Ended` only with `offers_settings`); `forget_returns_to_setup`; `a_stored_problem_names_file_and_reason_on_rows_of_their_own`.
- [ ] **Step 2:** Run. Expected: no `Store`.
- [ ] **Step 3:** Implement; opening without following a link and the owner and mode checks in `platform` (`rustix`; Windows: a regular file that is no reparse point), no `unsafe`.
- [ ] **Step 4:** Run: pass. Guards seen red: the mode check, the no-follow flag, the size limit, the refusal to fall through.
- [ ] **Step 5:** Threat model: threat 13 gains the two settings files and the language file; threat 25 (no `REACHSHELL_` variable, no secret as an argument, the stored setup text is a secret in a file); the planted-file part of the setup-text threat. Overview "Files". Commit `feat(reach-app): where the app keeps its setup text`.

### Task 16: Setup and Settings in the window

**Files:**
- Create: `crates/reach-gui/src/draw/{setup.rs,settings.rs}`
- Modify: `crates/reach-gui/src/{draw/mod.rs,app.rs,main.rs}`, `crates/reach-gui/Cargo.toml` (`sys-locale`)
- Test: `crates/reach-gui/src/draw/setup.rs`, `crates/reach-gui/src/draw/settings.rs`

**Interfaces:**
- Consumes: Task 15; the way to clear a text field's undo history from "Verified facts".
- Produces: `main` builds `Start` from `Store::find()`, `Store::language()` or `Language::from_tag(sys_locale::get_locale())`, `is_elevated()`; replaces Task 13's stand-in reader.

- [ ] **Step 1: Failing tests:** `after_a_setup_text_is_accepted_undo_leaves_the_field_empty` (type a valid text with a token, Continue, back to "Replace setup text", Ctrl-Z / Cmd-Z: the field is empty and the token is in no drawn text); `the_token_is_never_drawn` (through setup, start, invite, settings: no drawn text contains it or the setup text); `settings_show_host_and_port_and_with_or_without_token`; `paste_from_clipboard_takes_the_clipboard_once`; `each_setup_error_has_its_sentence_in_both_languages`; `the_language_switch_changes_every_sentence_at_once_and_is_stored`; `the_first_language_is_the_systems` .
- [ ] **Step 2:** Run. Expected: fail (no setup screen drawn).
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run: pass. Guard seen red: without clearing the field's state, the undo test shows the text again.
- [ ] **Step 5:** The change description justifies `sys-locale`. Commit `feat(reach-gui): setup by a pasted text, and Settings`.

### Task 17: Packaging, the rest

**Files:**
- Modify: `.github/workflows/prerelease.yml`, `crates/reach-gui/build.rs`, `README.md`
- Create: `packaging/README.txt.in`
- Test: the workflow's own steps

**Interfaces:**
- Produces: archives `reachshell-app-<commit>-<target>` holding the app, `reachshell` (Windows `command-line\reachshell.exe`; macOS inside the bundle beside the executable; Linux in the archive, the static musl build), `LICENSE`, `README.txt`, `SHA256SUMS`.

- [ ] **Step 1: The failing checks,** added to the workflow before what satisfies them: Windows — no import of a Visual C++ runtime; the version resource carries the workspace version. Linux — no library outside glibc at link time (`readelf -d`), a start without a display exits 2 with its line, a start under `xvfb-run` stays up 5 s, ends within 10 s of `SIGTERM` and exits 0. macOS — the bundle has `reachshell` beside its executable, and `codesign --verify --deep` holds after packing and unpacking with `ditto`. All — `SHA256SUMS` verifies; `README.txt` is in the archive.
- [ ] **Step 2:** Push to a branch; expected: the new steps fail.
- [ ] **Step 3:** Implement. `README.txt`: what the program is, that it is unsigned and what each system says about that (macOS: "Open Anyway" under Privacy & Security, or removing the quarantine), how a setup text gets in.
- [ ] **Step 4:** The workflow is green on all four targets.
- [ ] **Step 5:** `README.md`: status, "How it works" (a window for the host person), and that before milestone 4 the helper downloads the workflow's artifact (a GitHub login, kept 30 days) and forwards the archive with the setup text or with `reachshell-setup.txt` in it; no public download of unsigned programs. Commit `build: the app's download, whole`.

### Task 18: Command files are held and read back (Windows, every level)

Design: "Command files of an elevated host", part A. Tasks 18 to 20 are that section; it is new since the user's approval, so **before Task 18 starts, confirm that the user has read it.**

**Files:**
- Modify: `crates/reach-host/src/runner/{mod.rs,platform/mod.rs,platform/unix.rs,platform/windows.rs}`
- Test: `crates/reach-host/src/runner/mod.rs` (unit, Windows)

**Interfaces:**
- Produces:
  ```rust
  // trait OperatingSystem
  /// Opens the written command file so that nobody can change, rename or remove it while the handle lives,
  /// and checks that it holds `content`. Unix: Ok(None).
  fn hold(path: &Path, content: &[u8]) -> io::Result<Option<File>>;
  // struct Script gains: held: Option<File>   — dropped after the shell has exited, before the file is removed
  ```
  A file that cannot be held or reads back otherwise is `RunError::Io`, which the helper sees as exit 125 like every command that could not be started.

- [ ] **Step 0: Verify on VM 116** (the last item of "To verify while planning"), and add to "Verified facts": `powershell`, `pwsh`, `cmd` and a `bash` for Windows each run a script that another handle holds with read access and `FILE_SHARE_READ` only; a held file cannot be written, renamed, replaced or deleted by another process of the same user; its directory cannot be renamed. **Stop** if a shell cannot open a held file: report which, and the options (hold with delete sharing for that shell; refuse that shell).
- [ ] **Step 1: Failing tests** (`#[cfg(windows)]`):
  ```rust
  #[tokio::test] async fn a_command_file_cannot_be_written_renamed_or_removed_while_it_runs()
      // a command that sleeps; meanwhile OpenOptions::write on its file, fs::rename and fs::remove_file each fail
      // with a sharing violation; the command's output is that of the text given
  #[tokio::test] async fn a_command_file_changed_before_it_was_held_is_not_run()
      // the cfg(test) hook BEFORE_HOLD rewrites the file to create a marker file; run() is Err(RunError::Io(_)); the marker does not exist
  #[tokio::test] async fn the_file_is_removed_after_the_run_as_before()
  ```
- [ ] **Step 2:** Run on VM 116 (`cargo test -p reach-host --locked -j 2 runner -- --test-threads=2`). Expected: the first fails at the write (it succeeds today), the second finds the marker.
- [ ] **Step 3:** Implement with `std::os::windows::fs::OpenOptionsExt::share_mode(FILE_SHARE_READ)`: reopen, close the writing handle, read back through the held handle, compare. No `unsafe`. The hook is a `#[cfg(test)]` static, in the manner of `before_every_step_on_the_disk`.
- [ ] **Step 4:** Run: pass; the whole suite of `reach-host` and `reach-e2e` passes on Windows, and on Unix unchanged.
- [ ] **Step 5:** `testing.md`: the new hook in the table of test-only entry points. Commit `fix(reach-host): what a shell runs is what the host wrote`.

### Task 19: An elevated host keeps its command files in a labelled folder

Design: part B.

**Files:**
- Create: `crates/reach-audit/src/platform/label.rs` (Windows only; or inside `platform/windows.rs`)
- Modify: `crates/reach-audit/Cargo.toml` (own `[lints]`: `unsafe_code = "deny"`, documented blocks), `crates/reach-audit/src/platform/{mod.rs,windows.rs}`, `crates/reach-client/src/platform/{mod.rs,windows.rs}`, `crates/reach-host/src/runner/{mod.rs,run_dir.rs,platform/mod.rs,platform/windows.rs}`, `crates/reach-e2e/tests/manifests.rs`, `.github/workflows/ci.yml`, `docs/engineering/testing.md`
- Test: `crates/reach-audit/src/platform/windows.rs`, `crates/reach-host/src/runner/platform/windows.rs`, `crates/reach-host/tests/elevated.rs`

**Interfaces:**
- Consumes: from `reach-client` after `elevated-pipe`: `Label { level, mask }`, `NO_WRITE_UP`, `own_level`, `label_of`, and the test helpers `one_level_down`, `lower_this_thread`.
- Produces:
  ```rust
  // reach_audit::platform (Windows)
  pub const NO_WRITE_UP: u32 = 0x1;  pub const NO_READ_UP: u32 = 0x2;
  #[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct Label { pub level: u32, pub mask: u32 }
  pub fn own_level() -> io::Result<u32>;
  pub fn label_of(object: BorrowedHandle<'_>) -> io::Result<Option<Label>>;
  /// Creates `path` with the label in the same call, handed down to what is made inside. Fails if it exists.
  pub fn create_labelled_dir(path: &Path, label: Label) -> io::Result<()>;
  #[doc(hidden)] pub mod lowered { pub fn one_level_down() -> u32; pub fn on_a_lowered_thread<T>(level: u32, run: impl FnOnce() -> T) -> T; }
  // reach_host::runner::platform::windows
  fn command_files_base(variable: impl Fn(&str) -> Option<OsString>, elevated: bool) -> io::Result<PathBuf>;   // ...\run or ...\run-elevated
  // trait OperatingSystem
  fn prepare_parent(parent: &Path) -> io::Result<()>;   // Windows, elevated: create labelled, or accept only a directory, no reparse point, whose label read back is { own level, NO_WRITE_UP | NO_READ_UP }
  ```
  `RunDir` holds its directory open for its life on Windows. An elevated runner's clean-up looks only at `run-elevated`.

- [ ] **Step 1: Failing tests.** `reach-audit` (moved with the code, plus): `as_elevated_a_labelled_folder_reads_back_its_label`; `as_elevated_what_is_made_inside_has_the_label_too`. `reach-host`: `command_files_of_an_elevated_host_are_in_another_folder` (pure, every system: `command_files_base(.., true)` ends in `reachshell\run-elevated`, `false` in `reachshell\run`); `as_elevated_the_command_files_are_in_a_folder_labelled_with_this_level`; `as_elevated_a_folder_without_the_label_is_refused_and_named` (a plain `run-elevated` made first: `RunError::CommandFiles` whose text names the folder); `as_elevated_a_link_in_its_place_is_refused` (a junction); `as_elevated_a_lowered_token_cannot_create_or_change_a_command_file` (on a lowered thread: create, write, delete, list each fail with access denied); `as_elevated_nothing_is_removed_from_the_folder_of_other_levels` (a junction named like a left-behind run directory in `run`, pointing at a folder with a file: after `Runner::new`, the file is there).
  Tests named `as_elevated_…` print that they skip and pass where `is_elevated()` is false; where `REQUIRE_ELEVATED_TESTS` is set they fail instead of skipping. The Windows job of `ci.yml` sets it for a step that runs them and fails if none ran (as the `as_root_` step does).
- [ ] **Step 2:** Run on VM 116 in an elevated terminal, within the machine's limits. Expected: do not compile (`create_labelled_dir`).
- [ ] **Step 3:** Move the label code to `reach-audit` (bodies unchanged; `reach-client` calls it there, and its `invariant_10_*` tests pass with no assertion changed); write `create_labelled_dir` (a security descriptor from `S:(ML;OICI;NWNR;;;S-1-16-<level>)` passed to `CreateDirectoryW`); branch `default_parent` and `prepare_parent` on `is_elevated()`.
- [ ] **Step 4:** Run: pass elevated and not elevated on Windows; Unix unchanged. Guards seen red: the label check on an existing folder; the reparse-point check; the separate folder (with it removed, the last test loses its file).
- [ ] **Step 5:** `testing.md`: the `as_elevated_…` rule. Commit `fix(reach-host): an elevated host's command files are out of reach of lower levels`.

### Task 20: An elevated host takes its shells from the system

Design: part C; then the documents of the whole section.

**Files:**
- Modify: `crates/reach-host/src/runner/{mod.rs,shell.rs,platform/windows.rs}`, `docs/architecture/{overview.md,threat-model.md}`
- Create: `docs/adr/0016-command-files-of-an-elevated-host.md`, `crates/reach-e2e/tests/elevated.rs`
- Test: `crates/reach-host/src/runner/platform/windows.rs` (pure, compiled on every system under `cfg(any(windows, test))`), `crates/reach-e2e/tests/elevated.rs`

**Interfaces:**
- Produces:
  ```rust
  /// Whether an elevated host may run the shell at `resolved` (links and junctions already resolved):
  /// only under one of `roots` (%ProgramFiles%, %ProgramW6432%, %SystemRoot%, each resolved).
  fn out_of_reach(resolved: &Path, roots: &[PathBuf]) -> bool;
  fn find_shell(shell: Shell, path: Option<&OsStr>, system_root: Option<&Path>, elevated: Option<&[PathBuf]>) -> Option<PathBuf>;
  ```
  For an elevated host `Os::executable`, and with it `default_shell`, `shells()` and `info`, count only such shells.

- [ ] **Step 0: Verify on VM 116:** where `winget` and the Microsoft Store put `pwsh.exe`, and where Git for Windows puts `bash.exe`. Add to "Verified facts", and to ADR 0016 which installations an elevated host no longer uses.
- [ ] **Step 1: Failing tests:** `an_elevated_host_takes_no_shell_from_a_folder_of_the_user` (`PATH` = a temporary folder with `pwsh.exe`, then `C:\Program Files\PowerShell\7` simulated in a second temporary root: with `elevated` the second is found, without it the first); `an_elevated_host_without_such_a_pwsh_defaults_to_powershell`; `a_junction_out_of_program_files_does_not_count` (Windows); `a_host_that_is_not_elevated_finds_what_it_found_before`. `reach-e2e/tests/elevated.rs`: `as_elevated_an_elevated_host_runs_the_text_it_recorded` (a session; a lowered thread tries to write the command file and to plant a `pwsh.exe` first on `PATH`; the command's output is the given text's, and the audit log's hash of the text is the hash of what was given).
- [ ] **Step 2:** Run. Expected: the first test finds the user's `pwsh.exe`.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run: pass. Guard seen red: `out_of_reach` returning `true` always.
- [ ] **Step 5: Documents.** ADR 0016 with the four options not taken (a folder under `%ProgramData%`; an access list instead of a label; the label alone; the text on standard input). Threat 19: the three gaps closed, the tests by name, what remains as the design lists it (the person's `PATH` for programs a command calls; the app, device key, setup text and audit logs writable by lower levels, the audit directory's junction among them; a label is no boundary Microsoft promises; a refusal means no session); the sentence "nothing here hardens either" goes. Overview, "Commands": the folder of an elevated Windows host, held and read back, its shells. Commit `fix(reach-host): an elevated host runs shells lower levels cannot replace`.

### Task 21: Restart as administrator (Windows)

**Files:**
- Modify: `crates/reach-app/src/{model.rs,screen.rs}`, `crates/reach-gui/src/{app.rs,draw/start.rs,life.rs,platform/mod.rs,platform/windows.rs}`, `crates/reach-gui/Cargo.toml` (`windows-sys` feature `Win32_UI_Shell`), `docs/architecture/threat-model.md`
- Test: `crates/reach-app/src/model.rs`, `crates/reach-gui/src/draw/start.rs`

**Interfaces:**
- Consumes: Tasks 18–20 merged (the button is not built before them); `Start::{elevated, can_elevate}`; `life::lock_instance`.
- Produces:
  ```rust
  // Action gains: RestartElevated.   Effect gains: RestartElevated
  // reach_gui::platform
  pub(crate) enum Elevation { Started, Refused, Failed(String) }       // Refused: the person said no at the prompt (ERROR_CANCELLED)
  pub(crate) fn restart_elevated(program: &Path) -> Elevation;         // ShellExecuteExW, verb "runas", no arguments; Unix: Failed
  impl App { pub fn elevation_failed(&mut self, reason: Option<String>, now: Instant); }   // None: refused, nothing shown
  ```

- [ ] **Step 1: Failing tests:** `restart_is_offered_on_start_only_and_only_when_not_elevated` (property: `RestartElevated` is in `offers()` only on `Screen::Start` with `can_elevate && !elevated`; never with a host); `restart_is_not_offered_off_windows` (`can_elevate` false); `a_refused_prompt_leaves_the_app_as_it_was`; `another_failure_is_shown_with_the_systems_words_on_their_own_row`; `nothing_is_handed_to_the_new_instance` (a spy in place of `restart_elevated` records its arguments: the program's path and nothing else; the process environment gained no `REACHSHELL_` variable); `the_lock_is_given_up_before_and_taken_again_after_a_refusal`; drawn: the control exists with its translated name, and "Running with administrator rights" is red when elevated.
- [ ] **Step 2:** Run. Expected: `RestartElevated` not found.
- [ ] **Step 3:** Implement; about thirty lines of `unsafe` in `platform/windows.rs`, each block with `// SAFETY:`.
- [ ] **Step 4:** Run: pass. The prompt itself cannot be automated; it is in the manual sessions.
- [ ] **Step 5:** Threat model: the residual of the setup-text threat (an elevated app reads a setting that programs without elevation can write, which changes the relay and nothing else); threat 16 names the app. Commit `feat(reach-gui): restart as administrator on Windows`.

### Task 22: Set up command line

**Files:**
- Create: `crates/reach-app/src/search_path.rs`, `crates/reach-gui/src/command_line.rs`
- Modify: `crates/reach-app/src/{lib.rs,model.rs,screen.rs}`, `crates/reach-gui/src/{draw/settings.rs,app.rs,platform/mod.rs,platform/unix.rs,platform/windows.rs}`, `crates/reach-gui/Cargo.toml` (`Win32_System_Registry`, `Win32_UI_WindowsAndMessaging`), `docs/architecture/{overview.md,threat-model.md}`
- Test: `crates/reach-app/src/search_path.rs`, `crates/reach-gui/tests/command_line.rs`

**Interfaces:**
- Produces:
  ```rust
  // reach_app::search_path — pure
  pub fn with_entry(path: &str, entry: &str) -> Option<String>;      // appended last; None if it is there already (case and a trailing '\' aside)
  pub fn without_entry(path: &str, entry: &str) -> Option<String>;   // exactly our entry taken out; None if absent
  // reach_gui::command_line
  pub(crate) fn shipped() -> Option<PathBuf>;                        // command-line\reachshell.exe; in the bundle; in the archive's folder
  pub(crate) fn target() -> Option<PathBuf>;                         // %LOCALAPPDATA%\Programs\reachshell\reachshell.exe; ~/.local/bin/reachshell
  pub(crate) fn set_up(shipped: &Path, target: &Path) -> io::Result<()>;        // beside the target, then renamed onto it; Unix mode 0755
  pub(crate) fn remove(shipped: &Path, target: &Path, although_other: bool) -> io::Result<Removed>;   // Removed::{Gone, OtherContent}
  // reach_gui::platform (Windows)
  pub(crate) fn user_path(key: &UserKey) -> io::Result<(String, u32)>;          // value and its registry type
  pub(crate) fn set_user_path(key: &UserKey, value: &str, kind: u32) -> io::Result<()>;   // then WM_SETTINGCHANGE "Environment"
  // Action gains: SetUpCommandLine, ConfirmSetUp, RemoveCommandLine, ConfirmRemove.  Effect gains: SetUpCommandLine, RemoveCommandLine { although_other: bool }
  // SettingsScreen gains: pub command_line: CommandLine   // NotShipped | Offered { target, replaces: bool } | Asking {..} | Done { line_to_add: Option<&'static str> } | Failed(Vec<Shown>) | Elevated
  ```

- [ ] **Step 1: Failing tests.** Pure, unit and property: `adding_twice_adds_once`; `removing_takes_exactly_our_entry`; `other_entries_and_their_order_survive`; `with_and_without_a_trailing_semicolon`; `an_entry_that_only_starts_like_ours_stays`. Component (`tests/command_line.rs`, a directory of the test): `a_link_at_the_target_is_replaced_and_not_followed` (the link's old target is unchanged); `a_failed_copy_leaves_the_old_file`; `remove_leaves_a_file_with_other_content_until_asked_again`; `the_copy_is_0755` (Unix). Windows: `the_path_value_round_trips_and_keeps_its_type` in a registry key of the test's own (`REG_EXPAND_SZ` stays `REG_EXPAND_SZ`). Model: `nothing_happens_before_the_panel_is_confirmed`; `the_panel_names_both_paths_and_says_when_a_file_is_replaced`; `it_is_not_offered_when_elevated`; `without_the_shipped_program_the_button_is_disabled_and_says_why`; `on_unix_the_line_to_add_is_shown_and_no_file_is_edited` (after `set_up` no file under the test's home but the target was created or changed).
- [ ] **Step 2:** Run. Expected: no module.
- [ ] **Step 3:** Implement. Verify first, and add to "Verified facts": whether the quarantine (macOS) and the zone mark (Windows) travel with the copy, and what the system says at the first start from a terminal; the panel's sentence says what was found.
- [ ] **Step 4:** Run: pass. Guards seen red: the rename-onto (writing through the target follows the link); the content check in `remove`.
- [ ] **Step 5:** Threat model: the new threat "the app changes the user's search path and puts a program there". Overview: "The app" gains the button. Commit `feat(reach-gui): set up the command line from Settings`.

---

## After the tasks

- **The manual sessions,** before the milestone is called done, written down with what was seen: a session on a freshly set up machine of each system from the downloaded archive, in German and in English; Windows (VM 116): "Restart as administrator" under the same and under another account, a remote-desktop session, the window minimised, covered and behind a locked screen during a session, the app started from a shortcut set to "run minimised"; macOS: Quit from the menu and from the Dock, and log-out, each with a command running, and a look for what survived. What they turn up becomes tasks with reproducing tests.
- **German** that the mockups did not have (listed in the reports of Tasks 8, 15, 21, 22) is read by the user.
- **A whole-branch review** against the design's decisions 1 to 19, the Review Focus above and the stop list; then the four gates on all three systems.

## Verified facts

(Task 1 writes here; Tasks 18, 20 and 22 add theirs. Each line: the fact, how it was observed, on which system and version.)
