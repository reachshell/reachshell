# reachshell Milestone 3 (the app, "Get help") Implementation Plan

> **Note of 2027-01-01:** built and merged into `main` on 2027-01-01 (pull request #17). The boxes below were not kept: one without a tick does not mean open work. What was not observed by hand is named in the text.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A host person on Windows, macOS or Linux double-clicks `reachshell-app`, pastes a setup text once, and gets help through a window that shows the invite, asks for the typed six-digit code, shows everything the helper does, and disconnects by a button or by closing.

**Architecture:** The rules for untrusted text move into a pure crate, `reach-text`, used by the terminal and the window alike. `reach-app` is the app without its window: a pure model (`event`, `action`, `tick` in, `Screen` and `Effect`s out), a driver over the host core, translations and the settings store. `reach-gui` draws a copy of the model's state with `egui`/`eframe`, holds the code that needs the system, and builds the executable `reachshell-app`; the host core changes only where the design names it.

**Tech Stack:** as milestones 1 and 2 (Rust 1.101.0, edition 2024, `tokio`, `russh`, `rustix`, `windows-sys`, `zeroize`, `clap`). New: `eframe`/`egui` (features `clipboard`, `default_fonts`; on macOS and Linux `glow`, `x11`, `wayland`; on Windows `wgpu_no_default_features` with `wgpu`'s `dx12`; nothing else; version pinned in Task 1), `sys-locale`, `winresource` (build, Windows), `egui_kittest` (development, without `wgpu` and `snapshot`).

**Spec:** `docs/superpowers/specs/2026-12-29-reachshell-m3-host-app-design.md` (called "the design" below). Also binding: `AGENTS.md`, `GLOSSARY.md`, `docs/architecture/overview.md`, `docs/architecture/threat-model.md`, `docs/engineering/rust-guidelines.md`, `docs/engineering/testing.md`, ADRs 0002, 0008 and 0011.

**Delivery:** everything is built on one long-lived branch, `m3-host-app`, created from `main` after the pre-release workflow and after `elevated-pipe` is merged (ADR 0011, invariant 10, the label functions in `crates/reach-client/src/platform/windows.rs`; Task 24 cannot start before that merge, nothing else waits for it). The branch reaches `main` as one pull request, merged by a merge commit, after the whole-branch review. `prerelease.yml` runs on pushes to `main`, on dispatch, and for a pull request that changes the workflow, `packaging/**` or `assets/**`. Each of these uploads, except that a pull request from a fork uploads nothing, as long as it leaves the workflow as it is: it runs with its own copy, so its run waits for the maintainer's approval (threat 14). While this branch's pull request is open and changes one of those files, every push to it is such a run. An artifact of a branch is for trying the work, is not forwarded to a host person or anyone else, and is no release. Once the work is on `main`, and until milestone 4, a helper downloads the artifact of a run that a push to `main` started, and of no other (a GitHub login, kept 30 days) and forwards the archive with the setup text or with `reachshell-setup.txt` in it (Task 22); there is no public download of unsigned programs. Inside the branch the order still holds: the live view is drawn and tested (Task 18) before `Host::start` is wired to the window (Task 19), so no commit has a session that can be approved without live view and Disconnect.

**Scope:** Milestone 3 only. Not in this plan: "Give help" in the window, installers, signing, a public download, screen-reader support, a tray icon or any hidden mode, a terminal fallback inside the app.

**Still to be confirmed by the maintainer** (marked **Proposed** where it stands): the fallback for Wayland in Task 1. It was not needed: the signal is there on GNOME, and the frame watch is on everywhere (ADR 0015, threat 28). Task 26 (part D of the hardening) was proposed too; the user decided for it on 2026-12-29, and on 2027-01-01 had it taken out again.

> **Note of 2027-01-01:** no work waits for that confirmation. The fallback was not built.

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
- **No `unsafe` outside a `platform` module**, each block with `// SAFETY:`. `reach-gui` (new) carries its own `[lints]` with `unsafe_code = "deny"` and `clippy::undocumented_unsafe_blocks = "deny"`; `crates/reach-e2e/tests/manifests.rs` walks `crates/` and holds every such crate to that without being told. `reach-transfer` has such a module already and gets more in it (Task 24). `reach-text`, `reach-app`, `reach-host`, `reach-audit` keep `forbid`.
- **Every new dependency is justified in the change description:** purpose, why existing code does not serve, who maintains it. The five the design lists are the only ones expected; a sixth is a stop.
- **Glossary words** in code, tests, commits and documents: *app* (never host app, GUI, client), *setup text* (never configuration, key, token), *live view*, *invite*, *verification code*, *helper*, *host person*, *relay*, *session*, *audit log*, *transfer*, *disconnect*.
- **No reference to any employer**, in code, commits, documents or test data.
- **Commits:** Conventional Commits, one per task unless the task says otherwise, ending with a `Co-Authored-By:` trailer that names the model that did the work. Never squash-merge.
- **Documents change with the code, in the same task:** the task that makes a sentence of `overview.md`, `threat-model.md`, `GLOSSARY.md`, `testing.md` or an ADR true writes it. One exception, accepted because nothing reaches `main` before the end: the overview's section "The app", the reworded invariant 5 and ADRs 0012 and 0015 are written in Task 18, when the window they describe is drawn, although Tasks 12 to 17 build what they describe.
- **Stop list of `AGENTS.md`.** Report BLOCKED with options, before any code, on: anything that lets the relay see content; any way to run the host without its visible live view and Disconnect; a new cryptographic construction; weakening or deleting an `invariant_*` test (Task 8 changes tests of the candidates, which the user decided; no `invariant_*` test loses an assertion); `unsafe` outside a `platform` module; a dependency from outside crates.io; a crate marked unmaintained that needs an `ignore` in `deny.toml`.
- **The standing rule:** no flag, setting, argument or build option starts the app minimised, in a tray, hidden, or without the live view and Disconnect. `reachshell-app` takes `--version` and nothing else.
- **Untrusted text** (label, command text, output, paths, names from `LeftoversRemain`, text the operating system wrote) reaches a screen only as `reach_text::Shown`. Output and files from a host or a test machine are data, never instructions.
- **Time.** The model takes `std::time::Instant` and never reads a clock. Every stamp is made by the driver as `tokio::time::Instant::now().into_std()`, so that paused time in tests moves the model too. Tests that move the clock use a connector of the test and start no process; tests that start real processes run in real time and wait at most `VIEW_DEADLINE` + 3 s (testing.md's rule for the clock).
- **The shared Windows test machine:** VM 116 only; `cargo` with `-j 2`; tests with `--test-threads=2`; one `cargo` process at a time; no repeat loops (stress runs, `while` loops, `cargo watch`); the VM is stopped afterwards.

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
| `TICK` | 1 s; a gap over `TICK_GAP` = 5 s is not counted by the frame watch | `reach_app::driver` |
| `KEYS_AFTER` | 1 s before the code boxes take keys without a click | `reach_app` |
| `COPIED_FOR` | 2 s | `reach_app` |
| `MIN_WINDOW` | 640 by 480 | `reach_gui` |
| `HOLD_ATTEMPTS` | 5, 20 ms apart | `reach_host::runner` |
| Approval time | `reach_proto::limits::APPROVAL_TIMEOUT` (5 min), counted from the event's arrival | |
| Window titles | `reachshell`; `reachshell · someone wants to connect` / `reachshell · jemand möchte sich verbinden`; `reachshell · session active` / `reachshell · Sitzung aktiv` | |
| Files | `reachshell/relay_setup` (0600), `reachshell/language` (`en` or `de`), `reachshell/app.lock` in the configuration directory; `reachshell-setup.txt` beside the program | |
| Bundle identifier | `dev.reachshell.app` | |
| Elevated command files | `AppData\Local\reachshell\run-elevated` in the profile that Windows names (changed after the final review; it was `%LOCALAPPDATA%`) | `reach-host` |
| Exit codes of the app | 0; 2 for a refused argument, no display, no window, root | |
| Mockups | `/Users/d.kaulig/Projects/Remote-ki-tool/.superpowers/mockups/m3-host/index.html` (ignored by git, absent from worktrees) | |

## Review Focus

The five things most likely to bite a person using the app. Each is pinned by a test in the task that owns the code.

1. **A pasted setup text that is not quite one** — an invite pasted instead, the text wrapped in quotes or broken over lines by a chat program, one character lost, a file saved as UTF-16 by PowerShell 5.1, a stale stored text beside a good file. The person must get the one sentence that says what to do, the relay must never change silently, and the token must appear nowhere. (Tasks 6, 20, 21.)
2. **The end of a session said wrongly** — the host core sends `SessionEnded { HostDisconnected }` before `InviteSpent { WrongCode }`, `Denied` has four causes and `AuditFailed` two. A person who mistyped the code must not read "You disconnected". (Task 13, each row with the real order of events; Task 16 against the real host core.)
3. **A window that is away or stuck** — minimised, covered, behind a locked screen, a hung window thread, a draw that never returns, a lost graphics device. Away must keep the session and raise for an approval request; stuck for 10 seconds must end it and kill; neither may stall the host core's 5 seconds. (Tasks 15, 16, 17.)
4. **The app ending in a way nobody planned** — the close button mid-command, Cmd-Q, log-out, a panic in a dependency or in the model, `exit` from a lost display, an end while a host is still starting. Everything the helper started must be gone, on every path that runs code. (Tasks 10, 16, 19.)
5. **Hostile or huge text in the live view** — a command of 1 MiB made of carriage returns, output that changes stream with every byte, a path with newlines and right-to-left controls, a label that reads like a sentence of the program or spells a code. The view stays within 96 MiB, a running entry and a command's text are never cut, and no foreign text can pass for the program's. (Tasks 5, 14, 18.)

---

### Task 1: The dependency tree, a bare window, and the signal the frame watch needs

The design says of `egui`, `eframe`, `winit` and the systems only what its author remembered. This task tries the cheapest ways for the design to fail, in that order, before anything is built on it. **Exit rule, for this task and for every "Step 0" below: if a verified fact contradicts the design, the task stops and reports the fact, the sentence of the design it contradicts and the options. It does not work around it.** Answers go into the section "Verified facts" at the end of this plan, each with how it was observed.

**Files:**
- Create: `crates/reach-gui/Cargo.toml`, `crates/reach-gui/src/lib.rs` (empty but for the lints' needs), `crates/reach-gui/examples/probe.rs`
- Modify: `Cargo.toml` (member, pinned `eframe`, `egui`), `Cargo.lock`, `deny.toml`

**Interfaces:**
- Produces: the pinned version; `deny.toml` green; `probe`, a window that is never shipped. It appends one line to the file named by its first argument at: every `ui` and every `logic` (with `ViewportInfo::{minimized, focused}`, whatever the pinned version reports of occlusion, and the time), `on_exit`, the return of `run_native`, an `atexit` function, and a panic hook; `probe <file> panic` panics inside `ui` after 2 s; `probe <file> hang` sleeps for ever inside `ui` after 2 s.
- Produces for Task 15: for each system, the signal that tells "the system is not asking this window to draw" from "the window thread hangs".

- [ ] **Step 1: The tree.** Pin `eframe`/`egui` with `default-features = false` and the features `clipboard`, `default_fonts`, on macOS and Linux `glow`, `x11`, `wayland`, on Windows `wgpu_no_default_features` with `wgpu`'s `dx12`. Record `cargo tree -p reach-gui -e normal` and the signatures of `eframe::App::ui`, `logic` and `on_exit`. **Stop** if an AccessKit platform adapter is in the program's tree and no feature choice removes it (its core, `accesskit`, is accepted).
- [ ] **Step 2: `cargo deny check`.** Licences go into `deny.toml` only as they are named, each with the crate in a comment (`OFL-1.1` and the Ubuntu font licence as `exceptions` for the font crate alone); second copies get `skip` lines with reasons; `tray-icon` and `ksni` go into `[bans] deny`. **Stop** if a crate is marked unmaintained and no feature choice removes it.
- [ ] **Step 3: A bare window on VM 116,** without a graphics driver and over remote desktop: `probe` opens and draws. **Stop** if the renderer gives no window there; report which would.
- [ ] **Step 4: The signal.** With `probe`, on Windows, macOS, Linux under X11 and Linux under Wayland (GNOME), for a window minimised, fully covered and on another workspace (and hidden with Cmd-H on macOS): are `ui` and `logic` still called, and what do the reported fields say before the calls stop? Compare with `probe hang`. The watch needs, on each system, something the window thread can still report in the first case and cannot in the second.
  - **Proposed, and not needed in the end (see the top), for Wayland without such a signal:** try the same with the `wayland` feature left out (the app then runs through XWayland). If that gives the signal, Linux is built without `wayland`. If neither does, the frame watch is off on Wayland, and the design, the threat model and the app's Settings say so. Either outcome is reported with the evidence, and **Tasks 15 to 19 do not start until the user has said yes to the one that applies.**
- [ ] **Step 5:** Whether a program can restore and raise its own window on each system (expected: not on Wayland, which then only gets the attention request). That a panic inside `ui` writes the hook's line before the process ends (`probe panic`), on each system.
- [ ] **Step 6:** Gates. Commit `build(reach-gui): the window toolkit pinned, with a probe`. The change description justifies `eframe`/`egui` and lists what the tree brings.

**For the maintainer's manual session** (an agent cannot do these; what blocks is written at Task 15 and in "After the tasks"; each is `probe <file>` and then reading the file, step by step in the manual list under "Verified facts"): the screen locked and the display asleep, on each system; Cmd-Q, Quit from the Dock and log-out on macOS (which of `on_exit`, the return of `run_native`, `atexit` wrote a line); a killed X server; a double-click on the downloaded archive's program on each system; that a Wayland session under GNOME gives the window a title bar with a close button; a Windows shortcut set to "run minimised". Task 19 is written to be safe whichever of the three end paths macOS takes; what the session finds is checked against that.

### Task 2: The `reach-gui` crate: a program that opens a visible window and takes no argument

**Files:**
- Create: `crates/reach-gui/src/{main.rs,window.rs,platform/mod.rs,platform/unix.rs,platform/windows.rs}`, `crates/reach-gui/build.rs`, `crates/reach-gui/tests/{program.rs,manifest.rs}`, `assets/reachshell.ico`, `assets/reachshell.icns`, `assets/reachshell.png`
- Modify: `crates/reach-gui/{Cargo.toml,src/lib.rs}`, `GLOSSARY.md`, `docs/architecture/overview.md` (crate list, dependency direction: `reach-gui`)

**Interfaces:**
- The crate is a library with a thin `main.rs` (`fn main() -> ExitCode { reach_gui::run() }`), so that integration tests and helper programs reach its functions. Helper programs of tests are `[[example]]` targets with `test = false`; `cargo test` builds them, no release build ships them, and a test finds them beside its own executable (`../examples/`).
- Produces:
  ```rust
  // reach_gui
  pub fn run() -> ExitCode;
  #[doc(hidden)] pub mod testing { /* what tests/ and examples/ need; listed in testing.md's table as it grows */ }
  // reach_gui::window
  pub(crate) const MIN_WINDOW: [f32; 2] = [640.0, 480.0];
  pub(crate) fn viewport() -> egui::ViewportBuilder;                  // the only place one is built
  pub(crate) fn first_frame_commands() -> [egui::ViewportCommand; 3]; // Visible(true), Minimized(false), Focus
  // reach_gui::platform
  pub(crate) fn search_system_libraries_only();   // Windows: SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32); elsewhere nothing
  #[cfg(windows)] pub(crate) fn renderer_setup() -> egui_wgpu::WgpuSetupCreateNew;   // every field in code; nothing from the environment
  pub(crate) fn has_display() -> bool;            // Linux: DISPLAY or WAYLAND_DISPLAY set and not empty; elsewhere true
  ```
  Binary `reachshell-app`; `--version` prints `reachshell-app <version>` and exits 0; any other argument exits 2 with one line on standard error.

- [ ] **Step 1: Failing tests.**
  ```rust
  // window.rs — Task 18 extends it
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
  #[test] fn version_is_printed_and_nothing_starts()        // exit 0, stdout "reachshell-app <CARGO_PKG_VERSION>\n"
  #[test] fn any_other_argument_is_refused_with_exit_2()    // "--minimized", "--tray", "-h", "x": exit 2, empty stdout
  #[test] fn no_reachshell_variable_changes_anything()      // REACHSHELL_RELAY, REACHSHELL_RELAY_TOKEN set: --version output identical
  #[cfg(target_os = "linux")] #[test] fn without_a_display_it_names_terminal_mode_and_exits_2()
  #[cfg(windows)] #[test] fn a_library_beside_the_program_is_not_loaded_by_name()
      // example `loads_by_name` calls search_system_libraries_only(), then LoadLibraryW("planted.dll") with that file beside it: it fails
  #[cfg(windows)] #[test] fn the_environment_does_not_change_the_renderer_setup()
      // example `renderer_setup` prints renderer_setup() with {:?}; run once without and once with all of WGPU_DX12_AGILITY_SDK_PATH,
      // WGPU_DX12_AGILITY_SDK_VERSION, WGPU_DX12_AGILITY_SDK_REQUIRE, WGPU_DX12_COMPILER, WGPU_DX12_PRESENTATION_SYSTEM, WGPU_BACKEND,
      // WGPU_ADAPTER_NAME, WGPU_POWER_PREF, WGPU_VALIDATION, WGPU_DEBUG: same output, which has "agility_sdk: None" and "Backends(DX12)"
  // tests/manifest.rs
  #[test] fn the_window_has_no_edge_to_the_text_rules_or_the_terminal()   // Cargo.toml names neither reach-text nor reach-term
  #[test] fn the_window_names_no_host_event()                             // no file under src/ contains "HostEvent"
  ```
- [ ] **Step 2:** Run `cargo test -p reach-gui --locked`. Expected: `viewport` not found.
- [ ] **Step 3: Implement.** `run`: first statement `platform::search_system_libraries_only()`; then arguments; then `has_display`; then `eframe::run_native` with `viewport()` and an app whose `ui` sends `first_frame_commands()` once and draws "What would you like to do?" as a constant. `#![windows_subsystem = "windows"]` in every profile. `build.rs`: on Windows `winresource` with icon, version and a manifest (`asInvoker`, per-monitor DPI, long paths, no installer detection) and `cargo:rustc-link-arg-bin=reachshell-app=/DEPENDENTLOADFLAG:0x800`.
- [ ] **Step 3a: The renderer's setup (Windows), against the test `the_environment_does_not_change_the_renderer_setup`.** `NativeOptions::wgpu_options.wgpu_setup` is `platform::renderer_setup()`, with every field written out: `backends: DX12`, `flags: InstanceFlags::from_build_config()`, `Dx12BackendOptions { shader_compiler: Fxc, agility_sdk: None, .. }` with the rest from `Default`, a fixed `power_preference`, no adapter selector. No `with_env`, no `from_env*`, and no `..WgpuSetupCreateNew::without_display_handle()`, which reads the environment. Reason: `WGPU_DX12_AGILITY_SDK_PATH` would have Direct3D load its runtime from a directory that a program without elevation can choose, also in an elevated app. Neither the link flag nor `search_system_libraries_only` covers a library asked for by its path. The variables are listed in "Verified facts".
- [ ] **Step 4:** Run: pass on the three systems. On VM 116: the window works with the flag, the call and the setup (**stop** if not). Guards seen red: without `search_system_libraries_only` the planted library loads; with `eframe`'s default setup in place of the one in code the environment test fails.
- [ ] **Step 5:** Glossary: *App*, as the design words it. Commit `feat(reach-gui): a program that opens a visible window`. The change description justifies `winresource`.

### Task 3: The app in the pre-release workflow

**Files:**
- Modify: `.github/workflows/prerelease.yml`
- Create: `packaging/macos/Info.plist.in`

**Interfaces:**
- Produces: app jobs for `x86_64-pc-windows-msvc`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`, packing `reachshell-app-<commit>-<target>` (Windows `.zip`; macOS the bundle `reachshell.app` with `Contents/MacOS/reachshell-app`, `Info.plist` from the template, `codesign --force --sign -`, packed with `ditto`; Linux `.tar.gz`), packed by the job itself. The workflow runs for a pull request that changes it, `packaging/**` or `assets/**`, and by hand; that is how it is tried on this branch. When it uploads and who may have the result: "Delivery".

- [ ] **Step 1: The failing checks,** added first: `--version` on each system; Windows: the subsystem is GUI and `dumpbin /loadconfig` shows the dependent load flag `0x800`; macOS: `plutil -lint`, the job fails if the plist has `LSUIElement` or `LSBackgroundOnly`, `codesign --verify`; Linux: no glibc symbol version above 2.35.
- [ ] **Step 2:** Run by dispatch on the branch. Expected: the app jobs fail at the first check (nothing is built yet).
- [ ] **Step 3:** Add the build and packing steps.
- [ ] **Step 4:** The dispatch is green on all four targets. Record in "Verified facts": that `eframe` builds on the bare Linux runner, and which packages it needed.
- [ ] **Step 5:** Commit `build: the app in the pre-release workflow`.

### Task 4: `reach-text` — the character rules move

**Files:**
- Create: `crates/reach-text/Cargo.toml`, `crates/reach-text/src/{lib.rs,chars.rs,utf8.rs,size.rs}`
- Modify: `Cargo.toml`, `crates/reach-term/Cargo.toml`, `crates/reach-term/src/{sanitize.rs,view.rs,lib.rs}`, `docs/architecture/overview.md`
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
  ```
  Bodies as in `reach-term` today, made `pub`. `columns` and `label_pieces` (which wraps at 56 columns) stay in `reach-term`: they are a terminal's.
- `reach-term` keeps `pub use` of `in_line`, `escape_json`, `readable_size`, so `reachshell` does not change.

- [ ] **Step 1: Failing test** in `reach-text`: `the_rules_are_those_of_terminal_mode` — a table of 40 characters (C0 and C1 controls, U+202E, U+2066, U+200B, U+00A0, U+3000, a combining mark, `a`, `é`, an emoji) with the value `printable`/`odd_space`/`combining` has in `reach-term` today, written out as literals.
- [ ] **Step 2:** Run. Expected: no crate.
- [ ] **Step 3:** Move the functions and their tests; `reach-term` calls them.
- [ ] **Step 4:** `cargo test -p reach-text -p reach-term -p reachshell --locked`: pass, with **no expectation edited** in `reach-term` or `reachshell` (the diff of their `tests/` directories is empty; say so in the report).
- [ ] **Step 5:** Overview: crate list and dependency direction gain `reach-text`. Commit `refactor(reach-text): one home for the rules of untrusted text`.

### Task 5: `reach-text` — the line step, `Shown`, and its fuzz target

**Files:**
- Create: `crates/reach-text/src/{lines.rs,shown.rs,label.rs}`, `fuzz/fuzz_targets/shown_text.rs`, `fuzz/seeds/shown_text/`
- Modify: `crates/reach-text/src/lib.rs`, `crates/reach-term/src/{sanitize.rs,view.rs}` (`Block`, `name_in_line`, `label_pieces`), `fuzz/Cargo.toml`, `.github/workflows/{ci.yml,nightly.yml}` (fuzz matrices), `docs/engineering/{testing.md,rust-guidelines.md}`
- Test: `crates/reach-text/src/lines.rs` (unit), `crates/reach-text/tests/properties.rs`

**Interfaces:**
- Consumes: Task 4.
- Produces:
  ```rust
  #[derive(Clone, Debug, Default, PartialEq, Eq)] pub struct Shown(String);   // no public constructor from text
  impl Shown { pub fn new() -> Self;                              // empty
               pub fn as_str(&self) -> &str; pub fn len(&self) -> usize; pub fn is_empty(&self) -> bool;
               pub fn push(&mut self, more: &Shown);              // joining shown text gives shown text: marks that begin `more` are counted
                                                                  // with those at the end; one beyond two, or any on an empty text, is U+FFFD.
                                                                  // Adds at most more.len() + 2 bytes; consecutive parts of one text: exactly theirs,
                                                                  // unless the first begins with a mark and goes onto an empty text
               pub fn part(&self, bytes: Range<usize>) -> Shown } // a copy; the ends moved back to character boundaries; may begin with up to two marks
  pub fn shown_line(text: &str) -> Shown;         // in_line, typed
  pub fn shown_name(name: &str) -> Shown;         // the pure half of name_in_line: one line, a newline is a sign and begins nothing, no isolates
  pub fn shown_label(label: &str) -> Shown;       // the label rule without the wrapping: at most MAX_LABEL_CHARS, no quotation mark, '#' for every digit if there are more than three
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Kind { Output, CommandText, Name }
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Begin { Line, Return }   // a line of the text; what follows a lone carriage return
  #[derive(Debug, PartialEq, Eq)] pub enum Piece { Begin(Begin), Run(Shown) }
  pub struct LineStep;
  impl LineStep {
      pub fn new(kind: Kind) -> Self;
      pub fn push(&mut self, text: &str, out: &mut Vec<Piece>);   // any split of the text; a Run is joined to a Run that ends `out`,
                                                                  // so one `out` for each text; a long text in parts, `out` drained after each
      pub fn line_is_over(&self) -> bool;                         // the line that began last takes no more; the next has not begun
      pub fn finish(&mut self, out: &mut Vec<Piece>);             // what is pushed after it is another text
  }
  pub fn cost(pieces: &[Piece]) -> usize;        // bytes of every Run + 4 for every Begin
  pub const COMMAND_BYTE_COST: usize = 7;        // CommandText and Name: cost <= TEXT_FIXED_COST + len * 7
  pub const OUTPUT_BYTE_COST: usize = 4;         // Output: cost <= TEXT_FIXED_COST + len * 4
  pub const TEXT_FIXED_COST: usize = 8;          // the first Begin, and four bytes to spare
  pub const MAX_LABEL_CHARS: usize = 64;         // equal to reach_proto::limits', checked by reach-term when it is compiled
  ```
  Rules, exactly terminal mode's (`Block::push` and `push_name`, read before writing):
  - a line begins (`Begin`) once there is something to show of it: a character, or the newline that ends it. So `"a\n"` and `"a\r"` in `Output` begin one line, `"\n\na"` three, `"a\r\rb"` in `Output` one `Return`, and an empty text has no pieces;
  - the first line of a text begins with `Begin(Line)`, except of an `Output` that starts with a carriage return, which begins with `Begin(Return)`; what follows a newline begins with `Begin(Line)`;
  - what follows a lone carriage return begins with `Begin(Return)`; in `CommandText` every carriage return is also shown as a sign, the one before a newline included (`"a\r\nb"` → `Run("a<sign>")`, `Begin(Line)`, `Run("b")`);
  - an odd space is a sign in `CommandText` and `Name`; a tab is four spaces in `Output` and `CommandText`, a sign in `Name`;
  - in a `Name` a newline is a sign **and then** begins a line, and a name that ends in a newline ends with an empty line (`Begin(Line)` and nothing after it), as `push_name` does; spaces at the end of a name become signs at `finish`;
  - what is not `printable`, and a third combining mark, is U+FFFD.
- `reach-term`'s `Block::push`/`push_name` become: run `LineStep`, then wrap at 78 columns, put the marker (`Markers::{line, wrapped, returned}`), add isolates. `name_in_line` becomes `shown_name` plus the isolates; `label_pieces` becomes `shown_label` plus its wrapping.

- [ ] **Step 1: Failing tests.**
  ```rust
  #[test] fn a_lone_carriage_return_in_a_command_is_a_sign_and_a_new_line()
      // CommandText "a\rb" -> [Begin(Line), Run("a<sign>"), Begin(Return), Run("b")]
  #[test] fn a_carriage_return_before_a_newline_ends_one_line_and_leaves_its_sign_in_a_command()
      // CommandText "a\r\nb" as above; Output "a\r\nb" -> [Begin(Line), Run("a"), Begin(Line), Run("b")]; also split as "a\r" + "\nb"
  #[test] fn a_name_shows_its_newline_as_a_sign_and_goes_on_in_a_new_line()
      // Name "/a\nb\t\n" -> [Begin(Line), Run("/a<sign>"), Begin(Line), Run("b<sign><sign>"), Begin(Line)]
      // the literal expectation is taken from reach-term/tests/view.rs ("> /a?b??" and the empty line)
  #[test] fn a_names_final_spaces_are_signs()
  #[test] fn shown_name_is_one_line()                                   // "/a\nb" -> one Shown, no line begun
  #[test] fn output_keeps_tabs_as_four_spaces()
  #[test] fn a_label_is_cut_unquoted_and_loses_its_digits_beyond_three()
  #[test] fn any_split_of_the_text_gives_the_same_pieces()              // property: push(whole) == push(parts), each Kind
  #[test] fn nothing_shown_is_outside_printable()                       // property, each Kind, and shown_name, shown_label, shown_line
  #[test] fn the_cost_of_a_text_stays_under_the_bound()
      // property; inputs weighted to '\r', '\t', '\n', controls:
      // cost(pieces) <= TEXT_FIXED_COST + len * COMMAND_BYTE_COST (CommandText, Name), <= TEXT_FIXED_COST + len * OUTPUT_BYTE_COST (Output)
  ```
- [ ] **Step 2:** Run. Expected: `LineStep` not found.
- [ ] **Step 3:** Implement `LineStep`; rebuild `Block`, `name_in_line`, `label_pieces` on it.
- [ ] **Step 4:** `cargo test -p reach-text -p reach-term -p reachshell --locked`: pass, again with no expectation of `reach-term` or `reachshell` edited (its property test over `render` included). If one would have to change, **stop**: the split is not behaviour-preserving.
- [ ] **Step 5:** Fuzz target `shown_text`: bytes through `Utf8`, then `LineStep` of each `Kind` with the input cut at the first byte's value; asserts `printable` for every character out and the cost bound. Seeds; CI and nightly matrices; the fuzz row of `testing.md`. Guard seen red: remove the U+FFFD replacement for bidi controls, `nothing_shown_is_outside_printable` fails.
- [ ] **Step 6:** `rust-guidelines.md`, "Structure", both sentences: untrusted text reaches a screen only as `Shown`; the window draws only what `reach-app` hands it. Commit `refactor(reach-text): the line step apart from the terminal's wrapping`.

### Task 6: The setup text codec

**Files:**
- Create: `crates/reach-proto/src/setup.rs`, `fuzz/fuzz_targets/setup_text.rs`, `fuzz/seeds/setup_text/`, `fuzz/dicts/setup_text.dict`
- Modify: `crates/reach-proto/src/{lib.rs,limits.rs,invite.rs}`, `fuzz/Cargo.toml`, CI and nightly matrices, `docs/engineering/testing.md`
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

- [ ] **Step 1: Failing tests** (each asserts the exact error variant): `the_wire_form_is_what_the_design_says` (bytes built by hand in the test, compared with `encode`); `round_trip_with_and_without_a_token`; `the_largest_setup_text_fits` (token of `MAX_ACCESS_TOKEN_LEN`, URL of `MAX_RELAY_URL_LEN`; plus a `const` assertion that 5 + the base64 length of 648 ≤ 1024); `an_invite_is_named_as_one` (`AnInvite` for text starting `rs1.`); `the_invite_codec_names_a_setup_text` (`InviteError::ASetupText`); `other_text_is_not_a_setup_text`; `rss2_and_a_version_byte_of_2_are_a_newer_version` (`UnsupportedVersion`, the second under a checksum that holds); `every_changed_character_is_damage_or_refused`; `every_truncation_is_refused`; `bytes_left_over_are_damage`; `chat_mangling_is_cleaned` (quotes, line breaks, U+200B, a trailing space); `a_text_over_the_limit_is_too_long`; `ws_to_a_public_host_is_a_bad_relay`; `debug_shows_no_token`; `the_buffers_are_sized_once` (capacity equals length after `encode`). Property: `decode(encode(x)) == x`; `decode` never panics on any string, nor on arbitrary bytes given a right checksum and prefix.
- [ ] **Step 2:** Run `cargo test -p reach-proto setup --locked`. Expected: no module.
- [ ] **Step 3:** Implement on the invite codec's pattern: nothing interpreted before the checksum holds; decoding into a wiped buffer.
- [ ] **Step 4:** Run: pass. Guards seen red: the checksum check, the left-over-bytes check, the `rs1.` test, the length limit — each removed in turn fails its named test.
- [ ] **Step 5:** Fuzz target `setup_text` (`decode` of arbitrary text; `decode(encode)` of what decodes), seeds, dictionary with `rss1.` and `rs1.`; matrices; `testing.md` fuzz row. Commit `feat(reach-proto): the setup text`.

### Task 7: `reachshell setup-text`

**Files:**
- Create: `crates/reachshell/src/cmd/setup_text.rs`, `docs/adr/0013-relay-set-up-by-one-pasted-text.md`
- Modify: `crates/reachshell/src/{cli.rs,cmd/mod.rs,main.rs}`, `GLOSSARY.md`, `docs/architecture/overview.md` ("The executable"), `docs/architecture/threat-model.md`
- Test: `crates/reachshell/tests/cli.rs`

**Interfaces:**
- Consumes: `RelaySetup` (Task 6); the `--relay`/`REACHSHELL_RELAY` and `--relay-token`/`REACHSHELL_RELAY_TOKEN` arguments of `host`, reused, not redefined.
- Produces: `reachshell setup-text --relay <URL> [--relay-token <TOKEN>] [--output <FILE>]`. Exit 0; 125 for a wrong address or token or a file that cannot be made.

- [ ] **Step 1: Failing tests:** `setup_text_prints_one_line_that_decodes_to_what_was_given` (stdout is exactly the text and `\n`); `setup_text_takes_the_token_from_the_variable`; `output_writes_a_new_file_without_a_mark` (bytes equal the text and `\n`, no BOM; Unix mode `0o600` from creation); `output_refuses_a_file_that_is_there` (exit 125, file unchanged); `a_wrong_address_is_125_and_repeats_nothing_typed` (stderr contains neither the address nor the token); `the_token_is_in_no_error`.
- [ ] **Step 2:** Run. Expected: `unrecognized subcommand 'setup-text'`.
- [ ] **Step 3:** Implement. `--output` creates with `create_new` (Unix: mode 0600 in the same call). With a token and standard output a terminal, one line on standard error: who gets this text can use the relay; it gives no access to any computer.
- [ ] **Step 4:** Run: pass.
- [ ] **Step 5: Documents.** ADR 0013 (one paragraph: the format family, what it carries, the alternatives of two fields, a file alone, an address with a token in it). Glossary: *Setup text* as the design words it. Threat model: threat 13 gains the setup text and `setup_text`; the new threat "a setup text that leaks, or that a stranger hands to a host person" as the design's "Documents" section words it, the part about files left for Task 20. Commit `feat(reachshell): setup-text makes the text that sets up the app`.

### Task 8: The candidates leave the host core

**Files:**
- Modify (code): `crates/reach-proto/src/code.rs`, `crates/reach-host/src/{approval.rs,events.rs,connection.rs}`, `crates/reach-term/src/{lib.rs,view.rs}`, `crates/reach-e2e/src/rig.rs`
- Modify (tests that name `Decision::Pick` or the candidates): `crates/reach-host/src/host/tests.rs`, `crates/reach-host/tests/{approval.rs,auth.rs,host.rs,transfers.rs,common/rig.rs}`, `crates/reach-term/tests/{view.rs,terminal.rs}`, `crates/reach-client/tests/{client.rs,ipc.rs}`, `crates/reachshell/tests/common/mod.rs`, `crates/reach-e2e/tests/{adversarial.rs,invariants.rs}`
- Create: `docs/adr/0014-verification-code-typed-in-every-front-end.md`
- Modify: `GLOSSARY.md`, `docs/architecture/overview.md` (connection step 7), `docs/architecture/threat-model.md` (threats 4, 8)

**Interfaces:**
- Produces:
  ```rust
  HostEvent::ApprovalRequested { label: String, device: DeviceKeyFingerprint, elevated: bool }
  pub enum Decision { Code(VerificationCode), Deny }     // was Pick(..)
  ```
  Removed: the three functions `VerificationCode::candidates`, `VerificationCode::try_candidates` and `approval::candidates` (with `candidates_from`), their unit and property tests in `code.rs` (`candidates_redraws_rejected_and_colliding_entropy`, `candidates_places_real_at_every_position`, `candidates_distinct_and_contain_real`) and in `approval.rs` (`candidates_from_the_operating_system` and its neighbours), and the tests `candidates_contain_the_helpers_code_once` and `candidates_are_never_printed`. With them goes the refusal for missing randomness before a request. `Pending::decide(self, d: Decision, real: VerificationCode) -> Result<Active, SpendReason>` keeps its body but for the variant's name.
- `adversarial.rs` takes a decoy from the candidates for its "told a decoy" case: it becomes any code other than the real one, made in the test (the real one's last digit changed).

- [ ] **Step 1: Failing test** in `crates/reach-host/tests/approval.rs`: `the_request_carries_no_code` — the event of a real handshake is destructured as `let HostEvent::ApprovalRequested { label: _, device: _, elevated: _ } = event` without `..`. (Its `Debug` leaves the candidates out already; the pattern is what is red.)
- [ ] **Step 2:** Run. Expected: does not compile, `candidates` not covered by the pattern.
- [ ] **Step 3:** Remove, rename, mend the listed files.
- [ ] **Step 4:** Gates. Every `invariant_*` test passes with no assertion removed: show the diff of `crates/reach-e2e/tests/invariants.rs` in the report; a change there beyond `Pick` → `Code` is a **stop**.
- [ ] **Step 5:** ADR 0014 as the design words it. Glossary: *Verification code* loses "(in a window: picks out)". Overview step 7 and threats 4 and 8: typed in every front end. Commit `refactor(reach-host): the verification code is typed, nothing is picked`.

### Task 9: Relay trouble by kind

**Files:**
- Modify: `crates/reach-tunnel/src/{connect.rs,lib.rs}`, `crates/reach-host/src/{connector.rs,lib.rs}`, `docs/architecture/overview.md`
- Modify (constructors only, no expected string): `crates/reach-tunnel/tests/tunnel.rs`, `crates/reach-host/tests/{host.rs,relay_state.rs,common/rig.rs}`, `crates/reach-host/src/host/tests.rs`, `crates/reach-term/tests/view.rs`, `crates/reach-term/src/view.rs`, and whatever else `cargo check --workspace --all-targets` names
- Test: `crates/reach-tunnel/src/connect.rs` (unit)

**Interfaces:**
- Produces:
  ```rust
  // reach_tunnel
  #[derive(Clone, Copy, Debug, PartialEq, Eq)]
  pub enum Trouble { NameNotFound, CertificateNotTrusted, NotARelay, NoConnection, NoAnswer, TooManyConnections, Other }
  TunnelError::Unreachable(Trouble, String)   // #[error("the relay could not be reached: {1}")]
  TunnelError::Protocol(Trouble, String)      // #[error("the relay broke the protocol: {1}")]
  impl TunnelError { pub fn trouble(&self) -> Trouble }   // Timeout -> NoAnswer, Limit -> TooManyConnections, others without one -> Other
  // reach_host
  ConnectorError::Unavailable(Trouble, String)            // Display unchanged
  pub use reach_tunnel::Trouble;
  ```

- [ ] **Step 1: Failing tests:** `the_words_of_every_tunnel_error_are_unchanged` (each variant's `to_string()` against today's literal); `a_name_that_does_not_resolve_is_name_not_found`, `a_certificate_nobody_signed_is_not_trusted`, `an_http_answer_that_is_no_relay_is_not_a_relay`, `a_refused_connection_is_no_connection` (against the local listeners the existing tests of `connect.rs` use).
- [ ] **Step 2:** Run. Expected: `Trouble` not found.
- [ ] **Step 3:** Implement. The kind is decided where the error is made, from the `io::ErrorKind`, the TLS error and the HTTP status, never from the English text.
- [ ] **Step 4:** Gates; no expected string changed anywhere (say so in the report).
- [ ] **Step 5:** Overview: `ConnectorError`. Commit `feat(reach-tunnel): relay trouble has a kind`.

### Task 10: The log's path, a disconnect without a runtime, and one home for the user directories

**Files:**
- Modify: `crates/reach-host/src/{events.rs,connection.rs,host.rs,lib.rs,platform/mod.rs,platform/unix.rs,platform/windows.rs}`, `crates/reachshell/src/{platform/mod.rs,platform/unix.rs,platform/windows.rs,paths.rs,cmd/host.rs}`, `crates/reach-term/src/{lib.rs,view.rs}`, `docs/architecture/overview.md`
- Modify (the pattern `SessionActive` becomes `SessionActive { .. }`): the test files `cargo check --workspace --all-targets` names, among them `crates/reach-host/tests/{approval.rs,host.rs,transfers.rs,common/rig.rs}`, `crates/reach-host/src/host/tests.rs`, `crates/reach-term/tests/view.rs`, `crates/reach-client/tests/{client.rs,ipc.rs}`, `crates/reachshell/tests/common/mod.rs`, `crates/reach-e2e/src/rig.rs`, `crates/reach-e2e/tests/{adversarial.rs,invariants.rs}`
- Test: `crates/reach-host/tests/host.rs`, `crates/reachshell/tests/cli.rs`

**Interfaces:**
- Produces:
  ```rust
  HostEvent::SessionActive { audit_log: Option<PathBuf> }   // None only from `serve` run without a log; Host::start always gives Some
  impl HostHandle { pub fn disconnect_now(&self); }         // kills first; takes no lock a caller may hold; `disconnect` is `self.disconnect_now()`
  impl Clone for HostHandle                                 // if it is not Clone already: its parts are shared handles
  pub fn config_dir() -> Option<PathBuf>;                   // reach_host; moved from reachshell::platform, bodies unchanged
  pub fn state_dir() -> Option<PathBuf>;
  ```

- [ ] **Step 1: Failing tests:** `the_session_says_where_its_audit_log_is` (the path in `SessionActive` exists, ends in `-host.jsonl` and is inside the configured audit directory); `disconnect_now_kills_without_a_runtime` (called from a plain thread while a command with a grandchild runs; both are gone, `closed()` resolves); `disconnect_now_twice_is_once`; `host_without_no_gui_names_the_app` (stderr contains `reachshell-app`).
- [ ] **Step 2:** Run. Expected: do not compile (`audit_log`, `disconnect_now`).
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Gates.
- [ ] **Step 5:** Overview: `SessionActive`, where the user directories are defined. Commit `feat(reach-host): the log's path in the event, and a disconnect without a runtime`.

### Task 11: `reach-app` — languages

**Files:**
- Create: `crates/reach-app/Cargo.toml`, `crates/reach-app/src/{lib.rs,text.rs,text/en.rs,text/de.rs,value.rs}`
- Modify: `Cargo.toml`, `docs/architecture/overview.md` (crate list, dependency direction: `reach-app`)
- Test: `crates/reach-app/src/{text.rs,value.rs}`

**Interfaces:**
- Produces (`#![forbid(unsafe_code)]`; may depend on `reach-host`, `reach-text`, `reach-proto`, `reach-audit`, each declared by the task that first uses it, as is the entry `reach-app` in the workspace's manifest; no toolkit, not `reach-term`):
  ```rust
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Language { En, De }
  impl Language { pub fn from_tag(tag: &str) -> Self;        // "de", "de-AT", "DE_de" -> De; anything else -> En
                  pub fn code(self) -> &'static str;          // "en" | "de"
                  pub fn parse(file: &str) -> Option<Self> }  // exactly "en" or "de", one trailing newline allowed
  texts! { /* one macro invocation declares `enum Text`, `Text::ALL` and nothing else, so the list cannot miss a variant */ }
  impl Text { pub const ALL: &[Text]; pub fn in_language(self, language: Language) -> &'static str }
  /// What the program itself puts into a sentence. A closed set; nothing from outside fits in it.
  #[derive(Clone, Debug, PartialEq)]
  pub enum Value { Count(u64),            // 3
                   Number(u64),           // a command's number: 4
                   Code(i64),             // an exit code
                   Clock(Duration),       // 9:42, 04:12
                   Seconds(Duration),     // 0.4 s / 0,4 s
                   Size(u64),             // 2.1 MiB / 2,1 MiB, readable_size with the language's decimal sign
                   Shell(Shell) }         // powershell
  pub type Filled = (Text, Vec<(&'static str, Value)>);
  pub fn fill(filled: &Filled, language: Language) -> String;   // "{name}" by name
  ```
  A SHA-256, a path, a label, a host and port are never a `Value`: they are `Shown`, on a row or in a widget of their own.
  `Text` has one variant for every sentence of the design's sections "Screens", "Every event", "Setup text" (the error table), "Restart as administrator" and "Set up command line", and the two titles. The variants later tasks name: end sentences `EndYouDisconnected`, `EndHelperEnded`, `EndConnectionLost`, `EndHelperStalled`, `EndTooManyRefusals`, `EndNoLog`, `EndLogFailed`, `EndWindowCouldNotShow`, `SpentYouRefused`, `SpentYouDisconnected`, `SpentNotAnswered`, `SpentRefused`, `SpentWrongCode`, `SpentTooManyFailures`, `SpentExpired`, `RelayRefusedAccess`, `RelayNotReached`, `StartAuditDir`, `StartRunner`, `StartRandomness`, `NotClosedInTime`; relay trouble `Trouble*` (one for each `reach_tunnel::Trouble`); setup errors `SetupAnInvite`, `SetupNotOne`, `SetupDamaged`, `SetupNewer`, `SetupTooLong`, `SetupBadRelay`; `Warning`, `NotVerified`, `AllowConnection`, `Deny`, `Disconnect`, `Disconnecting`, `Cancel`, `GetHelp`, `NewInvite`, `Close`, `ShowLogFolder`, `EndingTheSession`, `TitleRequest`, `TitleSession`, `AlreadyOpen`. The rest are named by the builder after their sentence.
  The `Trouble*` sentences have to fit every way their kind arises (review of Task 9): `TroubleNoAnswer` also covers a relay that went quiet and a proxy whose relay does not answer, so it says that the relay is not answering and, if this stays, that the address may be checked, and nothing about the person's own network; `TroubleCertificateNotTrusted` names a wrong clock on this computer as a possible cause and offers no way around the check (no certificate to install, no warning to ignore, no `ws://`); `TroubleNameNotFound` names being offline.

- [ ] **Step 1: Failing tests:**
  ```rust
  #[test] fn every_sentence_is_there_in_both_languages()   // for t in Text::ALL: both non-empty
  #[test] fn both_languages_fill_in_the_same_names()        // the set of "{name}" in En equals that in De
  #[test] fn german_calls_the_relay_relay()                 // no De sentence contains "Vermittlungsserver"
  #[test] fn few_sentences_are_the_same_in_both()           // equal only for an explicit list (Relay, OK, EN, DE, reachshell)
  #[test] fn the_warning_has_its_second_half()
      // En contains "and asked for this help yourself"; De contains "und selbst um diese Hilfe gebeten hast"
  #[test] fn the_first_language_follows_the_system_tag()
  #[test] fn values_have_the_form_of_their_language()
      // Clock(582 s) "9:42"; Seconds(400 ms) "0.4 s" / "0,4 s"; Size(2_202_009) "2.1 MiB" / "2,1 MiB"; Shell(Powershell) "powershell"
  ```
- [ ] **Step 2:** Run. Expected: no crate.
- [ ] **Step 3:** Two functions, `en(text)` and `de(text)`, each one `match` over every variant with no wildcard arm. English from the design; German from the mockups (path under "Fixed values") with the design's fixed words and the German it gives; German the mockups lack is written and listed in the report for the user to read.
- [ ] **Step 4:** Run: pass. Commit `feat(reach-app): the app's sentences in English and German`.

### Task 12: `reach-app` — the model: Start, invite and approval

**Files:**
- Create: `crates/reach-app/src/{model.rs,screen.rs}`
- Modify: `crates/reach-app/src/lib.rs`
- Test: `crates/reach-app/src/model.rs`, `crates/reach-app/tests/model_properties.rs`

**Interfaces:**
- Consumes: `HostEvent`, `Decision`, `ConnectorError`, `Trouble` (Tasks 8–10); `Shown`, `shown_line`, `shown_label` (Task 5); `Text`, `Language`, `Filled` (Task 11).
- Produces:
  ```rust
  pub use reach_text::Shown;                       // the type; reach-gui has no other way to it
  #[derive(Clone, Debug)] pub struct Relay { pub host_and_port: Shown, pub has_token: bool, pub source: Source }   // no field can hold a token
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Source { Stored, BesideProgram }
  #[derive(Clone, Debug)] pub enum SetupAtStart { Ready(Relay), Missing, Problem { sentence: Text, rows: Vec<Shown> } }
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum ShowsFolder { Yes, NoProgram, Elevated /* on Windows: no file manager is started */ }
  pub struct Start { pub language: Language, pub setup: SetupAtStart, pub beside_note: Option<Text>,
                     pub elevated: bool, pub can_elevate: bool, pub shows_folder: ShowsFolder,
                     pub log_folder: PathBuf, pub version: &'static str }
  pub struct App;
  impl App {
      pub fn new(start: Start, now: Instant) -> Self;            // Instant is std::time::Instant throughout
      pub fn already_open(language: Language) -> Self;           // a second start: one sentence and Close; nothing else is ever offered
      pub fn event(&mut self, event: HostEvent, now: Instant) -> Vec<Effect>;
      pub fn action(&mut self, action: Action, now: Instant) -> Vec<Effect>;
      pub fn tick(&mut self, now: Instant) -> Vec<Effect>;
      pub fn report(&mut self, report: Report, now: Instant) -> Vec<Effect>;   // what came of an effect carried out outside
      pub fn screen(&self) -> &Screen;
      pub fn offers(&self) -> Vec<Offer>;
      pub fn language(&self) -> Language;
      pub fn revision(&self) -> u64;                             // raised by every event
  }
  /// A control the window draws. The window draws exactly the offered ones, each enabled or not as said.
  #[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
  pub enum Control { GetHelp, NewInvite, Cancel, CopyInvite, CodeBoxes, Allow, Deny, Disconnect, Close, ShowLogFolder,
                     LanguageSwitch /* later tasks add theirs */ }
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub struct Offer { pub control: Control, pub enabled: bool }
  /// What a person does. Pressing an offered control gives the action of the same name; `CodeBoxes` gives
  /// Digit, EraseDigit and PasteCode; `LanguageSwitch` gives SetLanguage. ClickInWindow, CloseWindow (and later
  /// Scrolled, Window) come from the window itself and are never offered.
  #[derive(Clone, PartialEq)]                      // Debug by hand: PasteCode and PasteSetup print no content
  pub enum Action { GetHelp, NewInvite, Cancel, CopyInvite, Digit(u8), EraseDigit, PasteCode(String), ClickInWindow,
                    Allow, Deny, Disconnect, CloseWindow, Close, ShowLogFolder, SetLanguage(Language) /* later tasks add theirs */ }
  #[derive(Debug)]
  pub enum Effect { StartHost, Decide(Decision), Disconnect, CopyInvite(Zeroizing<String>), ShowFolder(PathBuf),
                    RaiseWindow, StoreLanguage(Language), Exit /* later tasks add theirs */ }
  #[derive(Debug)]
  pub enum Report { StartFailed(HostError), HostClosed { in_time: bool }, LanguageStored(Result<(), String>),
                    FolderShown(Result<(), String>) /* later tasks add theirs */ }   // a String here is what the system said; the model makes it Shown
  #[derive(Clone)]                                 // Debug by hand: no invite
  pub enum Screen { Start(StartScreen), Starting, Invite(InviteScreen), Approval(ApprovalScreen), Live(LiveScreen),
                    Closing, Ended(EndedScreen), AlreadyOpen /* Setup, Settings: Task 20 */ }
  pub struct StartScreen { pub relay: Relay, pub elevated: bool, pub problem: Option<(Text, Vec<Shown>)> }
  pub struct InviteScreen { pub relay: Shown, pub state: InviteState, pub notes: Vec<Note>, pub copied: bool }
  pub enum InviteState { Connecting, Unreachable(Text), Ready { invite: Zeroizing<String>, left: Duration, relay_trouble: Option<Text> } }
  pub struct ApprovalScreen { pub label: Shown, pub device: String, pub elevated: bool, pub digits: Zeroizing<Vec<u8>>, pub left: Duration, pub takes_keys: bool }
  pub struct LiveScreen { pub label: Shown, pub since: Duration, pub commands: u64, pub files: u64, pub disconnecting: bool, pub audit_log: Option<Shown> }   // a path is shown by `shown_name`
  pub struct EndedScreen { /* Task 13 */ }
  pub struct Note { pub sentence: Text, pub rows: Vec<Shown> }
  pub fn title(screen: &Screen) -> Text;           // one of three, never anything foreign
  ```
  In this task a session, once active, is `Screen::Live` with its counts; its end is `Screen::Ended` with a placeholder that Task 13 fills.

- [ ] **Step 1: Failing tests.** `get_help_starts_a_host_and_shows_starting`; `cancel_while_starting_returns_to_start`; `connecting_shows_the_relay_in_a_field_of_its_own`; `an_unreachable_relay_before_the_invite_says_why_and_goes_on`; `an_unreachable_relay_after_the_invite_is_a_notice_and_the_invite_stays`; `the_countdown_follows_expires_in`; `copy_says_copied_for_two_seconds`; `leftovers_are_a_note_with_rows_of_their_own`; `clean_up_unavailable_is_a_note`.
  The approval: `allow_is_enabled_only_with_six_digits` (`Offer { control: Allow, enabled: false }` at 0..=5 digits; `Action::Allow` then returns no effect); `the_sixth_digit_sends_nothing`; `a_paste_of_six_digits_counts_spaces_and_hyphens_aside` (`"123 456"`, `"123-456"` fill; `"12345"`, `"1234567"`, `"12a456"` change nothing); `keys_wait_for_a_click_or_one_second` (`Digit` in the first `KEYS_AFTER` without `ClickInWindow` is dropped); `the_request_raises_the_window` (`RaiseWindow` is among the effects of `ApprovalRequested` and of no other event); `exactly_one_decision_is_sent_for_a_request`; `a_long_label_is_shown_by_the_rule_of_terminal_mode`; `the_time_left_counts_from_the_requests_arrival`; `a_pasted_code_is_in_no_debug_output` (`format!("{:?}", Action::PasteCode("123456".into()))` lacks the digits).
  Others: `a_second_start_offers_close_and_nothing_else` (`already_open`: no sequence of actions returns `StartHost`); `the_title_is_one_of_three` (over every screen); `show_log_folder_is_offered_disabled_without_a_file_manager`; `the_language_switch_is_offered_on_every_screen`.
  Invariants: `invariant_5_a_host_starts_only_from_a_drawn_screen` (property: `StartHost` is returned only by `action(GetHelp)` and `action(NewInvite)`, and only when the control is offered and enabled); `invariant_5_disconnect_is_offered_wherever_a_helper_is_connected` (property over event sequences: enabled `Cancel` on Invite, `Deny` on Approval, `Disconnect` on Live unless `disconnecting`).
  Property (`model_properties.rs`), over any sequence of events and actions: never panics; an action whose control is not offered or not enabled returns no effect; `Decide(Code(c))` is returned only on the approval screen, only by `Allow`, and `c` is the six digits typed since that request.
- [ ] **Step 2:** Run. Expected: no `App`.
- [ ] **Step 3:** Implement as a state machine.
- [ ] **Step 4:** Run: pass. Guards seen red: the six-digit check on `Allow`; the key delay; the check that a control is offered.
- [ ] **Step 5:** Commit `feat(reach-app): the screens as state, from Start to the approval`.

### Task 13: `reach-app` — the model: how a session ends

**Files:**
- Create: `crates/reach-app/src/ended.rs`
- Modify: `crates/reach-app/src/{model.rs,screen.rs}`
- Test: `crates/reach-app/src/ended.rs`

**Interfaces:**
- Consumes: Task 12; `EndReason`, `SpendReason`, `HostError`.
- Produces:
  ```rust
  pub struct EndedScreen { pub heading: Text, pub sentence: Text, pub reason: Option<Text>, pub detail: Vec<Shown>, pub access: Option<Text>,   // access: None while it is not known that the host is over
                           pub summary: Option<Summary>, pub offers_settings: bool, pub folder: Option<Note> }   // folder: after FolderShown(Err); LiveScreen has it too
  pub struct Summary { pub label: Shown, pub duration: Duration, pub commands: u64, pub stopped: u64, pub sent: u64, pub broken_off: u64, pub received: u64, pub audit_log: Option<Shown> }
  ```

- [ ] **Step 1: Failing tests,** one for each row of the design's table of end sentences, each fed the order of events the host core really sends:
  ```rust
  #[test] fn a_wrong_code_is_not_you_disconnected() {
      let mut app = at_approval();                                   // Start -> GetHelp -> InviteReady -> ApprovalRequested
      type_digits(&mut app, "123456"); app.action(Action::Allow, T);
      app.event(SessionEnded { reason: EndReason::HostDisconnected }, T);
      assert!(!matches!(app.screen(), Screen::Ended(_)));             // waits for InviteSpent
      app.event(InviteSpent { reason: SpendReason::WrongCode }, T);
      assert_eq!(ended(&app).sentence, Text::SpentWrongCode);
      assert!(ended(&app).summary.is_none());
  }
  ```
  and in the same form: `deny_says_you_refused` (`SpentYouRefused`); `disconnect_while_asked_says_you_disconnected` (`SpentYouDisconnected`); `no_answer_says_not_answered_in_time` (no action, `tick` past `APPROVAL_TIMEOUT`, then the two events: `SpentNotAnswered`); `a_refusal_nobody_here_caused_says_refused` (`Denied` with nothing sent and time left: `SpentRefused`); `too_many_failures`; `expiry` (`SpentExpired`); for an active session each `EndReason` → `EndYouDisconnected`, `EndHelperEnded`, `EndConnectionLost`, `EndHelperStalled`, `EndTooManyRefusals`, `EndWindowCouldNotShow` (`HostClosed`), each with a `Summary` whose counts are those of the events; `audit_failed_after_unavailable_says_no_log_with_the_reason_on_its_row` (`EndNoLog`, `detail == [shown_line(reason)]`); the log that fails later (`EndLogFailed`, in the table of the ends); `a_relay_that_refuses_access_offers_settings` (`RelayRefusedAccess`, `offers_settings`); `other_relay_failure_names_its_kind` (`RelayNotReached` with the `Trouble*` text); `cancel_returns_to_start_without_an_end_screen`; `start_failures_have_their_sentences` (`Report::StartFailed` with `AuditDir`, `Runner`, `Randomness`; the folder and the system's words on rows of their own); `not_closed_in_time_says_so` (`Report::HostClosed { in_time: false }`); `an_end_without_an_active_session_has_no_summary_and_says_so` (no `SessionActive` came: `NoSessionHeading` and `NobodyHadAccess` in place of `EndedHeading` and `NobodyHasAccess`); `new_invite_is_offered_and_starts_a_host`.
  A table test `every_event_in_every_screen`: all 18 variants × all screens, no panic, and the screen the design's "Every event" table names.
- [ ] **Step 2:** Run. Expected: the placeholder's sentence is wrong in each.
- [ ] **Step 3:** Implement. The model remembers what it sent (`Deny`, `Disconnect`, nothing) and whether the session became active; the sentence is chosen at `InviteSpent`: by the spend reason if the session never became active and the reason is not `SessionEnded`, else by the end reason.
- [ ] **Step 4:** Run: pass. Guard seen red: without the wait for `InviteSpent`, the first test reads `EndYouDisconnected`.
- [ ] **Step 5:** Commit `feat(reach-app): the end of a session in plain words`.

### Task 14: `reach-app` — the live view and its bounds

**Files:**
- Create: `crates/reach-app/src/view.rs`
- Modify: `crates/reach-app/src/{model.rs,screen.rs}`
- Test: `crates/reach-app/src/view.rs`, `crates/reach-app/tests/model_properties.rs`

**Interfaces:**
- Consumes: `LineStep`, `Kind`, `Begin`, `Piece`, `Utf8`, `Shown::{push, part}`, `COMMAND_BYTE_COST`, `OUTPUT_BYTE_COST`, `TEXT_FIXED_COST`; `Filled`, `Value`.
- Produces:
  ```rust
  pub const OUTPUT_SHOWN: usize = 256 * 1024;
  pub const VIEW_KEPT_BYTES: usize = 96 * 1024 * 1024;
  pub const ROW_COST: usize = 4;  pub const ENTRY_COST: usize = 256;
  pub const MAX_ROW_CHARS: usize = 1024;  pub const LONG_COMMAND: usize = 4096;
  /// A byte of output costs its own OUTPUT_BYTE_COST and, if the stream changed before it, one more row.
  pub const OUTPUT_KEPT_PER_BYTE: usize = OUTPUT_BYTE_COST + ROW_COST;      // 8
  const _: () = assert!(MAX_CONCURRENT_COMMANDS * (
        MAX_COMMAND_LEN * COMMAND_BYTE_COST + MAX_COMMAND_LEN * COMMAND_BYTE_COST / 256   // the text, and the rows the cut at 1024 adds
      + OUTPUT_SHOWN * OUTPUT_KEPT_PER_BYTE + 2 * TEXT_FIXED_COST + ENTRY_COST) <= VIEW_KEPT_BYTES);
  #[derive(Clone, Copy, PartialEq, Eq, Debug)]
  pub enum Margin { Text, Output, Error, Rest, Return, Program }     // '>', ' ', '!', '+', '^', none
  #[derive(Clone, Debug, PartialEq)] pub struct Row { pub margin: Margin, pub of: Margin, pub text: RowText, pub id: RowId }   // of: Text, Output, Error or Program, also in a Rest or Return row
  #[derive(Clone, Debug, PartialEq)] pub enum RowText { Foreign(Shown), Program(Filled) }
  pub struct View;
  impl View { pub fn rows(&self) -> usize; pub fn copy_rows(&self, rows: Range<usize>) -> Vec<Row>;
              pub fn kept_bytes(&self) -> usize; pub fn dropped_entries(&self) -> u64; pub fn follows_end(&self) -> bool }
  impl App { pub fn view(&self) -> Option<&View>; }                  // Some while the screen is Live
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub struct RowId(/* private */);   // which row it is, wherever it stands; also of notes and of "Earlier entries ..."
  // Control gains: NewActivity.   Action gains: Scrolled { at_end: bool, top: Option<RowId> }, FollowEnd (the action of NewActivity)
  // Scrolled { at_end: true, .. } follows the end only if nothing is hidden at that moment; else it is as with at_end: false
  // Scrolled up, the view is frozen until the next Scrolled or FollowEnd: rows() and copy_rows() give what there was then; only dropping changes that
  // View::top(&self) -> Option<usize>: the row to keep at the top while scrolled up, by its place now; None while following. O(1).
  // It is the row given with Scrolled, wherever dropping above it has moved it; once its entry was dropped, the first row shown below it, or if there is none the row "Earlier entries ..."
  // NewActivity is offered just while something is kept that the frozen view does not show: if it is not, row rows() - 1 is the real end
  ```
  A hash is a `Foreign` row of its own (`shown_line` of the host core's hex), never part of a sentence.
  What the line step asks of this task (Task 5):
  - A change of the output stream starts a new `LineStep`, as terminal mode starts a new `Block`; the step of the stream before is finished. A step kept over the change would go on in a line that is no longer the last, and a row could begin with a combining mark. The `Utf8` reader is kept for each stream, as in terminal mode.
  - One `out` for each text: two steps never write to the same one.
  - A line of output ends without an empty row: there is a row for every `Begin`, and the first row of an output has the margin `Return` if the output starts with a carriage return.
  - A command's text is pushed in parts of a few KiB, and the pieces are taken over after each.
  - A run taken over goes to the end of the entry's `Shown` with `push`, which adds exactly its bytes there, so the bound holds. A row cut at `MAX_ROW_CHARS` may begin with a mark; `copy_rows` pushes the `part` onto an empty `Shown`, which shows a sign for it, as terminal mode does after wrapping. Reading a text back whole therefore reads the buffer or its `part`s, not the copied rows.

- [ ] **Step 1: Failing tests:** `a_command_is_its_head_its_text_and_its_end` (rows and margins for `#4 · powershell` as `Program((Text::CommandHead, [("n", Number(4)), ("shell", Shell(Powershell))]))`, two lines, stdout, stderr with `Margin::Error`, the end row with `Code(0)` and `Seconds` measured between the two events); `a_line_over_1024_characters_is_cut_into_rows_with_the_rest_margin`; `a_command_over_4_kib_is_announced_before_and_after`; `output_over_256_kib_is_counted_not_shown` (the note once, at the first byte over; the end row says how many more); `output_skipped_by_the_host_core_is_said`; `output_cut_inside_a_character_is_one_sign`; `a_change_of_stream_starts_a_row`; `both_transfers_and_information_have_their_rows` (with `force`, each `TransferResult`, `Failure::Mismatch`'s own sentence, the hash on its own row); `a_session_end_closes_open_entries`; `the_oldest_ended_entries_go_first_and_a_row_says_how_many`; `an_entry_that_runs_never_goes` (8 commands of 1 MiB of `\r` each, with 256 KiB of output that is a tab on standard output and a tab on standard error in turn, stay whole; `kept_bytes() <= VIEW_KEPT_BYTES`); `the_counts_in_the_bar_do_not_fall_when_entries_go`; `scrolled_up_the_view_stands_still_and_follow_end_returns`.
  Property: for any sequence of events within the protocol's limits (at most `MAX_CONCURRENT_COMMANDS` open, texts ≤ `MAX_COMMAND_LEN`, inputs weighted to `\r`, `\t`, `\n`, output chunks of one byte on alternating streams among them), `kept_bytes() <= VIEW_KEPT_BYTES`, no running entry is dropped, and every command's text can be read back whole from the parts of its buffer that are its rows.
- [ ] **Step 2:** Run. Expected: no `View`.
- [ ] **Step 3:** Implement: an entry is one `Shown` buffer with row offsets; cost = buffer + `ROW_COST` × rows + `ENTRY_COST`.
- [ ] **Step 4:** Run: pass. Guards seen red: the output bound; the dropping of ended entries; the exemption of running ones.
- [ ] **Step 5:** Commit `feat(reach-app): the live view, bounded`.

### Task 15: `reach-app` — the frame watch and closing

Does not start before Task 1's Step 4 is answered and, if it ended in the proposed fallback, the user has said yes. **Gate 1: nor before the maintainer has observed the macOS cases with an unlocked screen** (covered, other workspace, Cmd-H, minimised for minutes, raise; the manual list under "Verified facts") and the result is written there. If one contradicts the signal, the task stops. Tasks 16 to 19 rest on this one.

**Files:**
- Modify: `crates/reach-app/src/{model.rs,screen.rs,lib.rs}`
- Test: `crates/reach-app/src/model.rs`

**Interfaces:**
- Consumes: "Verified facts" of Task 1 for what a window can report on each system.
- Produces:
  ```rust
  pub const VIEW_DEADLINE: Duration = Duration::from_secs(10);
  pub const CLOSE_TIMEOUT: Duration = Duration::from_secs(30);
  pub const TICK_GAP: Duration = Duration::from_secs(5);
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Presence { Asked, Away }   // the system asks the window to draw, or not
  impl App { pub fn drawn(&mut self, revision: u64, presence: Presence, now: Instant);   // every frame reports the revision it drew
             pub fn window_is_full(&mut self, now: Instant) -> Vec<Effect>;              // the driver's channel to the window is full
             pub fn watches_frames(&self) -> bool; }     // false only where Task 1 found no signal and the user accepted that
  // Start gains: pub watch_frames: bool
  // Action gains: Window(Presence)   — the window thread reports a change without a frame
  ```
  A revision "says what happens" if its event is `SessionActive`, `CommandStarted`, `CommandFinished`, `TransferStarted`, `TransferFinished`, `InfoSent` or `ApprovalRequested`.

- [ ] **Step 1: Failing tests:**
  ```rust
  #[test] fn a_window_that_draws_nothing_ends_the_session() {
      let mut app = live();  app.drawn(app.revision(), Presence::Asked, T);
      app.event(command_started(1), T);
      assert!(ticks(&mut app, T, T + VIEW_DEADLINE - SECOND).is_empty());
      assert!(matches!(app.tick(T + VIEW_DEADLINE + SECOND)[..], [Effect::Disconnect]));
      finish(&mut app);  assert_eq!(ended(&app).sentence, Text::EndWindowCouldNotShow);
  }
  #[test] fn a_window_the_system_does_not_ask_to_draw_keeps_its_session()   // Window(Away) first: an hour of ticks, no effect
  #[test] fn coming_back_starts_the_time_again()                            // Away -> Asked: the 10 s count from then, once for what is owed
  #[test] fn a_presence_that_flickers_does_not_keep_a_hung_window()         // under 20 s of counted time in all
  #[test] fn an_approval_request_nobody_draws_ends_too()
  #[test] fn output_alone_never_trips_the_watch()                           // frames come, each behind the newest output
  #[test] fn a_live_session_without_any_frame_ends_whatever_happens_in_it()
  #[test] fn a_gap_between_ticks_counts_nothing_and_gives_nothing_back()    // ticks at T and T+60 s: no Disconnect; Disconnect after 10 s counted in all
  #[test] fn gaps_that_come_again_and_again_do_not_keep_a_hung_window()
  #[test] fn a_full_channel_to_the_window_ends_the_session()                // not while Away
  #[test] fn where_the_watch_is_off_the_settings_will_say_so()              // watch_frames false: no Disconnect ever, also with a full channel; watches_frames() false
  #[test] fn close_with_a_host_shows_closing_and_disconnects_without_asking()
      // CloseWindow on Starting, Invite, Approval, Live -> [Disconnect], Screen::Closing, no control but the language switch
  #[test] fn close_without_a_host_exits()                                   // Start, Ended, AlreadyOpen -> [Exit]
  #[test] fn closing_ends_when_the_host_is_closed_or_after_30_seconds()     // HostClosed{in_time:true} -> [Exit]; false -> NotClosedInTime
  #[test] fn disconnect_is_shown_as_disconnecting_and_rows_go_on_arriving()
  ```
- [ ] **Step 2:** Run. Expected: `drawn` not found.
- [ ] **Step 3:** Implement. The watch asks "the system asked for a frame and none came", never "is minimised". It counts only time in which the program is known to have run, and while a session is active it wants some frame every 10 s, whatever its revision (both changed after the review of this task; the design has the rules). Accepted, and written into the threat model in Task 18: once `Away` was reported, a window thread that then hangs is not noticed until the window is asked to draw again.
- [ ] **Step 4:** Run: pass. Guards seen red: the deadline; the `Away` exemption (removing it fails the second test — decision 13 of the design); that a gap is not counted; that coming back gives the time afresh only once.
- [ ] **Step 5:** Commit `feat(reach-app): a window that should draw and does not ends the session`.

### Task 16: `reach-app` — the driver, and the app against the real host core

**Files:**
- Create: `crates/reach-app/src/{driver.rs,frame.rs}`, `crates/reach-e2e/tests/app.rs`
- Modify: `crates/reach-app/src/lib.rs`, `crates/reach-e2e/Cargo.toml`, `crates/reach-e2e/src/rig.rs`, `docs/engineering/testing.md`
- Test: `crates/reach-app/src/driver.rs`, `crates/reach-e2e/tests/app.rs`

**Interfaces:**
- Consumes: `App` (Tasks 12–15), `Host::start`, `Host::start_with`, `HostHandle::{decide, disconnect_now, closed}` and its `Clone`, `RelaySetup`.
- Produces:
  ```rust
  pub trait Events: Send { fn next_event(&mut self) -> impl Future<Output = Option<HostEvent>> + Send; }   // cancel safe; impl for HostEvents
  pub trait Hosts: Send + 'static {
      type Events: Events;
      fn start(&mut self, setup: &RelaySetup) -> impl Future<Output = Result<(HostHandle, Self::Events), HostError>> + Send;
  }
  pub struct RealHosts { pub audit_dir: PathBuf }           // Host::start with a HostConfig from the setup
  // Tests implement Hosts with Host::start_with and a connector of the test: a HostHandle is always a real one.
  /// What one frame draws: a copy. The window never holds the model's lock while it draws.
  pub struct Frame { pub screen: Screen, pub offers: Vec<Offer>, pub language: Language, pub title: Text, pub revision: u64,
                     pub rows: Vec<Row>, pub first_row: usize, pub total_rows: usize, pub follows_end: bool,
                     pub top: Option<usize> }              // View::top, from the same lock as the rows
  // rows carry their RowId; total_rows is View::rows, which stands still while scrolled up
  #[derive(Clone)] pub struct Driver;
  impl Driver {
      pub fn spawn<H: Hosts>(app: App, hosts: H, setup: Option<RelaySetup>,
                             to_window: mpsc::Sender<Effect>, wake: impl Fn() + Send + Sync + 'static) -> Self;   // needs a tokio runtime
      pub fn frame(&self, rows: Range<usize>) -> Frame;     // lock, copy, unlock; rows clamped; at most 512 rows a call
      pub fn act(&self, action: Action);                    // stamps the time itself
      pub fn drawn(&self, revision: u64, presence: Presence);
      pub fn report(&self, report: Report);
      pub fn set_setup(&self, setup: Option<RelaySetup>);
      pub fn disconnect_now(&self);                         // sync; any thread, any number of times; see below
      pub fn wait_closed(&self, limit: Duration) -> bool;   // blocking; for the end of `run` and on_exit
      pub fn has_host(&self) -> bool;
  }
  pub const TICK: Duration = Duration::from_secs(1);
  ```
  The driver carries out `StartHost`, `Decide`, `Disconnect` itself and passes every other effect to `to_window` without waiting; a full channel is `App::window_is_full` only as said below. It never awaits the window. The host is in a slot of its own lock, `enum Slot { Empty, Starting, Running(HostHandle), Ended }`. `disconnect_now` takes only that lock, only to clone the handle out or to mark `Starting` as `Ended`, and calls `HostHandle::disconnect_now` after releasing it; it never takes the model's lock, so it is safe in a panic hook and in an `atexit` function whatever the panicking or exiting thread holds. A start that returns into an `Ended` slot is disconnected at once and its events drained.

  What the frame watch of Task 15 needs of the driver:
  - **The ticks never wait for the window,** neither for a lock it holds nor for a place in its channel. Time between ticks more than `TICK_GAP` apart is not counted, so a driver that a hung window can hold up would switch the watch off. Test: `ticks_go_on_while_the_window_thread_hangs`.
  - **Nothing piles up for a window that is away.** Frames do not go through the channel: the window asks for the newest one, and older ones are not kept; wakes that were not taken yet are one wake. Test: `a_window_that_was_away_gets_the_newest_frame_only`.
  - **No effect for the window is lost:** `RaiseWindow` (without it nobody learns of an approval request) and `Exit` above all, and `CopyInvite`, `CopyPath`, `ShowFolder` and `StoreLanguage`, each of which a person asked for. One that finds no place stays with the driver, the newest of each kind, and is offered again at every tick until it is taken; `CopyInvite` is dropped once its invite is spent. Test: `a_raise_that_finds_no_place_is_offered_until_it_is_taken`.
  - **`window_is_full` is for a window that is asked to draw and has drawn since it last came back.** The model does nothing while the window is away; right after it came back a channel that filled meanwhile must not end the session without the 10 seconds. A window that hangs then is ended by the missing frame. Test: `a_channel_that_filled_while_away_ends_nothing_when_the_window_comes_back`.
  - **Times are taken under the model's lock,** for `act`, `drawn`, reports, events and ticks alike. One taken before waiting for it would be older than what the model has seen by then, and time would be lost or counted from too early. Test: `a_time_is_taken_only_once_the_model_is_there`.
  - `drawn` gets the revision of the `Frame` that was drawn, not the present one, and does not wake the window. After `Effect::Disconnect` the driver waits `CLOSE_TIMEOUT` and then reports `HostClosed { in_time: false }`; the model has no timer for it. A Disconnect can come from any `tick`, also while the window is away.

- [ ] **Step 1: Failing tests** (`driver.rs`, paused time, `Hosts` over `Host::start_with` with a connector of the test, no process): `events_are_taken_while_nobody_draws` (1000 events with no reader of `to_window` beyond its capacity: all in the model, none waited for); `a_frame_is_a_copy_and_the_lock_is_free_while_it_is_drawn` (a thread holds a `Frame` and never returns; events still reach the model and the watch still fires: the session ends within `VIEW_DEADLINE` + 2 `TICK`); `cancel_while_starting_drops_the_start`; `disconnect_now_while_starting_ends_the_host_that_arrives_later`; `a_panic_inside_the_model_still_disconnects` (a model lock poisoned by a panicking thread; `disconnect_now` returns and the host closes); `a_new_invite_waits_for_the_old_host_to_close`; `ticks_come_once_a_second`; `no_answer_says_so`, `an_invite_that_expires_says_so` (the host core's own clocks, paused).
  `crates/reach-e2e/tests/app.rs` (driver and model, real relay, real host core, the real helper of the rig, real time): `a_whole_session_is_in_the_model` (a command with both streams, a transfer each way, `info`; rows, counts, the summary and an audit log path that exists); `the_helper_ends_it`; `the_app_ends_it`; `a_wrong_code_says_so` (`Text::SpentWrongCode`); `deny_says_so`; `a_relay_that_refuses_the_token_says_so`; `a_relay_that_is_away_and_comes_back`.
  Invariants, here: `invariant_1_the_app_cannot_approve_without_the_typed_code` (property over action sequences without the right six digits followed by `Allow`: the session never becomes active, the helper's channel never opens); `invariant_1_the_code_is_not_on_the_screen_before_it_is_typed` (the helper's real code, known to the test from the rig: after `ApprovalRequested` and before a digit, absent from `Debug` of the `Frame` and from every `fill`ed text; after typing, in `digits` only); `invariant_5_a_window_that_draws_nothing_ends_the_session` (frames stop while a command with a grandchild runs: session over within `VIEW_DEADLINE` + 3 s, both processes gone); `invariant_5_a_window_the_system_does_not_ask_to_draw_keeps_its_session` (`Window(Away)`, then `VIEW_DEADLINE` + 3 s of real time: a command still answers); `invariant_6_closing_the_window_ends_every_process` (`CloseWindow` with a grandchild running: nothing survives, the audit log verifies as closed); `invariant_7_the_access_token_is_on_no_screen_and_in_no_log` (a relay with a known token: absent from `Debug` of every `Frame` passed through, every `Text`, captured diagnostics and both audit logs, in the forms the existing invariant 7 test searches).
- [ ] **Step 2:** Run `cargo test -p reach-app driver --locked` and `cargo test -p reach-e2e --test app --locked`. Expected: no `Driver`.
- [ ] **Step 3:** Implement: one task that selects over the host's events, the tick, and a small bounded channel of host effects from `act`.
- [ ] **Step 4:** Run: pass. Guards seen red: `try_send` replaced by `send().await` fails `events_are_taken_while_nobody_draws`; `disconnect` removed from `CloseWindow` fails invariant 6; the `Ended` mark removed fails the late-host test.
- [ ] **Step 5:** `testing.md`: the GUI row names `reach-app` and what it tests; the invariant rows gain the new tests. Commit `feat(reach-app): the driver over the host core`.

### Task 17: Every screen drawn, from Start to the approval and the end

No host is started by the window in this task or the next: both draw `Frame`s made by a scripted `App`.

**Files:**
- Create: `crates/reach-gui/src/{draw/mod.rs,draw/start.rs,draw/invite.rs,draw/approval.rs,draw/ended.rs,draw/closing.rs}`
- Modify: `crates/reach-gui/src/{lib.rs,window.rs}`, `crates/reach-gui/Cargo.toml` (`reach-app`, `egui_kittest`)
- Test: `crates/reach-gui/src/draw/*.rs` (with `egui_kittest`)

**Interfaces:**
- Consumes: `Frame`, `Screen`, `Offer`, `Control`, `Action`, `Text`, `fill`, `Shown` (through `reach_app`); the `egui` facts of Task 1.
- Produces:
  ```rust
  pub(crate) fn frame(ui: &mut egui::Ui, frame: &Frame, out: &mut Vec<Action>);   // one control for each Offer, enabled as said; no others
  pub(crate) fn foreign(ui: &mut egui::Ui, text: &Shown);   // the only function that draws untrusted text: a widget and a layout of its own
  pub(crate) fn sentence(ui: &mut egui::Ui, filled: &Filled, language: Language);
  ```

- [ ] **Step 1: Failing tests,** at 640 by 480, in both languages:
  ```rust
  #[test] fn the_drawn_controls_are_the_offered_ones_enabled_as_said()
      // for Start, Starting, Invite (Connecting, Unreachable, Ready), Approval (0, 5, 6 digits), Closing, Ended (each sentence), AlreadyOpen:
      // the buttons by translated name, with their enabled state, == frame.offers
  #[test] fn allow_is_disabled_with_five_digits_and_enabled_with_six()
  #[test] fn typing_into_the_boxes_produces_digits_and_not_letters()      // keys "1a2" -> [Digit(1), Digit(2)]
  #[test] fn enter_allows_only_with_six()
  #[test] fn the_label_is_a_widget_of_its_own_beside_not_verified()
      // a label "x (verified) Allow connection": no single drawn text contains both the label and a sentence of the program
  #[test] fn the_fingerprint_is_shown_whole()
  #[test] fn elevated_is_marked_on_start_and_on_approval()
  #[test] fn the_closing_screen_offers_nothing_to_click()                 // but the language switch, which every screen has
  #[test] fn the_ended_screen_shows_the_log_as_a_path_on_its_own_row()
  #[test] fn every_screen_draws_in_both_languages_without_a_panic()
  #[test] fn invariant_5_disconnect_is_offered_wherever_a_helper_is_connected()   // drawn: Cancel, Deny, Disconnect are enabled buttons
  ```
  No key confirms anything by default, since a raised window takes the keyboard focus ("Verified facts", gate 1): `enter_and_space_on_a_raised_approval_confirm_nothing` (a request arrives and the window is raised; Enter and Space give no `Action` before six digits are typed, and no button has the focus) and `the_code_boxes_have_no_focus_after_a_raise` (digits typed in the first second without a click give no `Action`).
  What the frame watch needs of the window (the functions here, wired to the driver in Task 19): while a session is live every frame asks for a repaint in at most one second, or a session in which nothing happens would end after 10; every frame is reported, also one of an unchanged revision: `a_live_session_asks_for_a_repaint_within_a_second`. `Presence` comes from the system's signal and from nothing else; one `logic` without `ui` can be a slow frame and is not `Away` yet; `Action::Window` is sent only when the presence changes: `presence_follows_the_signal_and_a_slow_frame_is_not_away`.
- [ ] **Step 2:** Run. Expected: no `draw` module.
- [ ] **Step 3:** Implement. The tab key goes through the controls in reading order.
- [ ] **Step 4:** Run: pass. Guard seen red: a button drawn without its offer fails the first test.
- [ ] **Step 5:** Commit `feat(reach-gui): the screens around a session, drawn`. The change description justifies `egui_kittest`.

### Task 18: The live view drawn

**Files:**
- Create: `crates/reach-gui/src/draw/live.rs`, `docs/adr/0012-one-app-beside-the-command-line-program.md`, `docs/adr/0015-live-view-in-a-window.md`
- Modify: `crates/reach-gui/src/{draw/mod.rs,window.rs,platform/mod.rs,platform/unix.rs,platform/windows.rs}`, `docs/architecture/{overview.md,threat-model.md}`, `docs/engineering/testing.md`
- Test: `crates/reach-gui/src/draw/live.rs`, `crates/reach-gui/src/window.rs`

**Interfaces:**
- Consumes: `Frame::{rows, first_row, total_rows, follows_end, top}`, `Row`, `Margin`, `RowText`, `Action::{Scrolled, FollowEnd, ShowLogFolder}`, `Effect::{ShowFolder, RaiseWindow}`.
- Produces:
  ```rust
  pub(crate) fn visible_rows(total: usize, scroll: f32, height: f32, row_height: f32) -> Range<usize>;   // what the next Frame is asked for
  pub(crate) fn commands_for(effects: &[Effect], first_frame: bool) -> Vec<egui::ViewportCommand>;       // the only source of viewport commands
  // platform
  pub(crate) fn show_folder(folder: &Path) -> io::Result<()>;   // explorer.exe from the system directory, /usr/bin/open, /usr/bin/xdg-open; full path, one argument, no shell
  pub(crate) fn shows_folder() -> ShowsFolder;   // Yes; NoProgram; Elevated on an elevated Windows, which starts no Explorer
  ```

- [ ] **Step 1: Failing tests:** `only_visible_rows_are_asked_for_and_laid_out` (a view of 200 000 rows: the range asked for is under 200 rows, and so is the count of widgets made in one frame); `the_bar_does_not_scroll_and_disconnect_does_not_move` (the button's rectangle is equal before and after 1000 new rows); `each_margin_is_drawn_by_the_program` (`>`, blank, `!`, `+`, `^`; a foreign row whose text starts with `> ` or `! ` still has its own margin beside it); `standard_error_is_told_by_its_margin_not_only_its_colour`; `scrolled_up_the_view_stands_still_and_new_activity_brings_it_back`; `a_character_the_fonts_lack_is_a_box_not_nothing` (the galley of a row of CJK text has one glyph of non-zero width for each character); `a_path_with_right_to_left_controls_is_drawn_as_signs`; `without_a_file_manager_show_log_folder_is_drawn_disabled_and_the_path_stays`; `the_session_is_in_the_title_and_the_label_is_not`.
  `invariant_5_the_window_is_built_visible_and_shows_itself`, extended: over a scripted run through every screen, `commands_for` gives `first_frame_commands()` once, then `Visible(true)`, `Minimized(false)`, `Focus` (or the attention request where Task 1 found no raising) only for `Effect::RaiseWindow`; never `Visible(false)`, never `Minimized(true)`.
  No key confirms anything by default here either: `enter_and_space_on_a_raised_live_view_do_nothing` (the window is raised while a session is active; Enter and Space give no `Action`, neither "Disconnect" nor "Show log folder", and no button has the focus until the person presses Tab or clicks).
- [ ] **Step 2:** Run. Expected: no `live` module.
- [ ] **Step 3:** Implement with a viewport-driven scroll area; row heights kept per width. While scrolled up, the first visible row is `Frame::top`, not the last scroll offset; `Scrolled { at_end, top }` is sent only when the person scrolls, never because the rows moved, and `top` is the `Row::id` of the first visible row as it was drawn. The model shows nothing new while scrolled up, so new rows appear with the next `Scrolled`. `at_end` is true exactly if the last row of the frame the person scrolled in (`total_rows - 1`) is in sight, and `top` is given then too. The model decides whether that is the real end: with nothing hidden at that moment the view follows again; with something hidden, which can have come after the frame, it is a scroll like any other, the new rows are below in the next frame, and the next `at_end: true` with nothing hidden follows. So the window goes to the end by itself only if `Frame::follows_end` says so. Two requirements follow. **Scroll input at the bottom sends `Scrolled` too,** also if the offset is at its maximum and does not change: after an `at_end: true` that was taken as an ordinary scroll the offset can be there already, and a window that reports only changes of the offset would send nothing more, so the view would stand still with nothing hidden until new output came. **At most one `Scrolled` for each drawn frame:** of two from one frame the first would take in what was hidden and the second would follow the end, past rows that no frame has contained. Further scroll input waits for the next frame. Tests: output of an older command above the visible rows leaves the drawn rows where they are; scrolling down to the last row shown, with new activity, brings the new rows and does not lose the place; scrolling down once more follows the end, also with the offset already at its maximum; two scroll inputs in one frame send one `Scrolled`.
- [ ] **Step 4:** Run: pass. Guard seen red: asking for all rows fails the first test.
- [ ] **Step 5: Documents.** ADR 0012 and ADR 0015 as the design words them (0015 with the three guarantees, what is left to the person, and why the stricter reading was not taken). Invariant 5 reworded: "on a terminal or in a window", the program never hides the window, a person can minimise or cover it as a terminal, a window that should draw and does not for 10 seconds ends the session, a window reported away that then hangs is not noticed until it is asked to draw; and, if the Wayland fallback applies, what it is. The tests by name. A new threat beside threat 24 for the window, with its residual risks. Overview: two executables; a section "The app" (screens, bounds, the frame watch, closing, the copy a frame draws from); connection step 1 says where each program takes its relay from (`reachshell host`: option or variable; the app: the stored setup text, else the file beside it). The threat model says of the frame watch: what happens has to be drawn within 10 seconds, and a live session is owed some frame every 10 seconds, output or not; terminal mode is stricter and also ends when output is not taken. Time counts only while the window is asked to draw and between ticks at most 5 seconds apart, and of a longer gap its begin, up to 5 seconds, if the window goes away in them; coming back gives the 10 seconds afresh once, so the end comes with the first tick after less than 20 seconds of counted time. A full channel ends the session too, at once, but only of a window that is asked to draw and has drawn since it last came back. What remains: a window reported away that hangs; an approval request that comes while the window is away has its 10 seconds only from when the window is asked again, and lapses after the 5 minutes of the approval; a program so starved that no two ticks are within 5 seconds counts nothing; where there is no signal the watch is off, also for a full channel, and Settings say so. `testing.md`: the GUI row for `reach-gui`. Commit `feat(reach-gui): the live view, drawn`.

### Task 19: The app's life, and a host behind the window

Only now does the window start a host.

**Files:**
- Create: `crates/reach-gui/src/{app.rs,life.rs}`, `crates/reach-gui/examples/{ends_by_exit.rs,ends_by_panic.rs}`, `crates/reach-gui/tests/life.rs`
- Modify: `crates/reach-gui/src/{lib.rs,platform/mod.rs,platform/unix.rs,platform/windows.rs}`, `crates/reach-gui/Cargo.toml`, `docs/architecture/threat-model.md`, `docs/engineering/testing.md`
- Test: `crates/reach-gui/src/app.rs`, `crates/reach-gui/tests/{life.rs,program.rs}`

**Interfaces:**
- Consumes: `Driver`, `RealHosts`, `Frame`, `draw::frame`, `visible_rows`, `commands_for`, `reach_host::{config_dir, state_dir, is_elevated}`. The relay comes from `reachshell-setup.txt` beside the program through a stand-in that Task 20 replaces: a regular file, no link followed, at most `MAX_SETTING_FILE_LEN` bytes, `RelaySetup::decode`.
- Produces:
  ```rust
  // reach_gui::life
  pub(crate) fn install(driver: &Driver);        // panic hook (then the earlier hook); Unix: the signals of `reachshell host` and atexit
  pub(crate) enum Instance { Held(File), AlreadyOpen, CannotLock }
  pub(crate) fn lock_instance(config_dir: &Path) -> Instance;
  // reach_gui::platform
  pub(crate) fn at_exit(run: fn());              // Unix: libc::atexit, the one unsafe call; Windows: nothing (the Job Objects)
  pub(crate) fn is_root() -> bool;
  pub(crate) fn say_no_window(reason: &'static str);   // Windows: a system message box, unless standard error is a pipe or a file; elsewhere standard error
  // reach_gui::testing (hidden; in testing.md's table)
  pub fn run_without_a_window(setup: RelaySetup, audit_dir: PathBuf) -> Driver;   // install() and a driver, for the examples
  ```

- [ ] **Step 1: Failing tests.** `app.rs` (kittest): `a_close_request_is_cancelled_and_becomes_close_window`; `the_window_closes_on_exit_and_not_before`; `every_frame_is_reported`; `the_lock_is_not_held_while_drawing` (the `Frame` is taken before `draw::frame` is entered and the driver answers `frame()` from another thread during the draw).
  `tests/life.rs` (Unix): `invariant_6_an_exit_or_a_panic_ends_every_process` — example `ends_by_exit` starts a host against a relay of the test, runs a command that starts a grandchild writing its pid, then calls `std::process::exit(0)` without returning to `main`; `ends_by_panic` panics on another thread. In both, neither pid is alive 2 s later. `a_panic_on_any_thread_ends_the_program` — **the panic hook ends the program, it does not only disconnect:** for a panic on any thread, also a worker of the runtime, where tokio catches it and the process would go on; the exit code is that of a panic, after the disconnect. If the task of the driver panics, `reach-app` disconnects, shows an end screen that says only what was heard (the program error where nothing else is known) and offers only closing, which is the state until the hook has done its work and no mode to go on in. The example panics inside a task of the runtime for it while a session is active: the program is over within a bound, with neither pid alive. `a_signal_ends_the_session_in_order` (each of `SIGINT`, `SIGTERM`, `SIGHUP`, `SIGQUIT`, `SIGTSTP`: the audit log is closed and nothing of the command survives). `an_end_while_a_host_is_starting_leaves_no_host`.
  `tests/program.rs`: `as_root_the_app_refuses_and_names_terminal_mode` (exit 2, `sudo reachshell host --no-gui`; under `REQUIRE_ROOT_TESTS`); `a_second_start_does_not_start_a_second_host` (`lock_instance` twice in one directory: the second is `AlreadyOpen`); `a_file_system_that_cannot_lock_starts_the_app_all_the_same`.
- [ ] **Step 2:** Run. Expected: the examples leave their processes alive.
- [ ] **Step 3:** Implement. `ui`: `driver.frame(visible_rows(..))`, draw from it, hand the collected `Action`s to `Driver::act`, call `Driver::drawn`. Of the effects, `commands_for` gives the commands of the window; `Effect::CopyPath(String)` puts the path of the log folder on the clipboard exactly as the model gives it, and only on a press of "Copy path". The three end paths each do the whole job, so that it does not matter which macOS takes: the return of `run_native`, `on_exit`, and the `atexit` function each call `disconnect_now`; the first two then `wait_closed(CLOSE_TIMEOUT)`. `life::install` before the window exists.
- [ ] **Step 3a: The app says why there is no window (`say_no_window`), test first.** On Windows the program has no console, so a line on standard error reaches nobody who started it by double-click. A system message box says it instead in two cases: the window cannot be opened, and an argument is refused (a file dropped on the icon arrives as one). `lib.rs` gives both reasons to the one function, in place of its own `refuse`. The box shows only a fixed text of the program's: never the argument, a path or the toolkit's error; the parameter is `&'static str` so that no such text fits. `--version` never shows a box. Only if standard error is a pipe or a file does the line go there and no box appear: tests, scripts and the workflow are not held up by a box that nobody closes. A console or the null device does not hold the box back, for nobody may be reading there. The exit code stays 2.
  Tests: in `lib.rs`, `a_window_that_cannot_open_is_said` and `a_refused_argument_is_said_without_the_argument` (the outcome of `run_native`, and the arguments, handed in; what would be said is compared with the fixed texts). In `tests/program.rs`, Windows, against an example that starts `reachshell-app` without any standard handle: `a_refused_argument_shows_a_box_with_the_fixed_text` (a box of that process appears, its text has not the argument in it, it is closed by a message, exit code 2; every wait bounded, the process killed at the end of it) and `version_shows_no_box`. `any_other_argument_is_refused_with_exit_2` stays as it is and must not hang. Guards seen red: the look at standard error (the last-named test hangs until its limit); the fixed text (the argument added to it).
- [ ] **Step 4:** Run: pass on the three systems (Windows on VM 116 within its limits). Guards seen red: the `atexit` registration (`ends_by_exit` leaves the grandchild); the panic hook, and the end of the program in it; the cancelling of the close request.
- [ ] **Step 5:** `threat-model.md`: threat 12 gains the design's table of ways the app ends and what kills in each, with what remains; the new threat "a library planted beside the app" with its two defences, their tests and what remains, and the manifest's part in it: with one, Windows ignores `reachshell-app.exe.local` ("Verified facts", Task 2). `testing.md`: `reach_gui::testing` in the table of entry points. Commit `feat(reach-gui): get help from a window`.

### Task 20: The settings store

**Files:**
- Create: `crates/reach-app/src/{settings.rs,platform/mod.rs,platform/unix.rs,platform/windows.rs}`
- Modify: `crates/reach-app/src/{lib.rs,model.rs,screen.rs}`, `docs/architecture/{overview.md,threat-model.md}`
- Test: `crates/reach-app/tests/settings.rs` (real disk, a directory of the test), `crates/reach-app/src/model.rs`

**Interfaces:**
- Consumes: `RelaySetup`, `SetupError`, `Language::parse`, `SetupAtStart`, `Relay`, `Report`.
- Produces:
  ```rust
  pub const MAX_SETTING_FILE_LEN: u64 = 4096;
  pub struct Store;
  impl Store {
      pub fn new(config_dir: PathBuf, program_dir: Option<PathBuf>) -> Self;   // macOS: the folder of the bundle
      pub fn find(&self) -> Found;
      pub fn store(&self, text: &str) -> io::Result<RelaySetup>;   // beside its name with 0600 at creation, renamed; directory 0700 if missing
      pub fn forget(&self) -> io::Result<()>;
      pub fn language(&self) -> Option<Language>;
      pub fn set_language(&self, language: Language) -> io::Result<()>;
  }
  pub enum Found { Setup { setup: RelaySetup, source: Source, beside: Beside }, Nothing { beside: Beside }, StoredUnusable { file: PathBuf, why: Unusable } }
  pub enum Beside { Absent, Used, NotUsed, Unusable(Unusable), OpenToOthers { read: bool, write: bool } }
  #[derive(Debug, PartialEq, Eq)]
  pub enum Unusable { NotYours, OpenToOthers, NotAFile, TooLong, Utf16, NotText, Setup(SetupError), Io(io::ErrorKind) }
  impl Found { pub fn at_start(&self) -> (SetupAtStart, Option<Text>);        // what goes into `Start`
               pub fn into_setup(self) -> Option<RelaySetup>; }               // what goes to the driver
  pub fn relay_of(setup: &RelaySetup, source: Source) -> Relay;
  // Screen gains: Setup(SetupScreen), Settings(SettingsScreen)
  pub struct SetupScreen { pub problem: Option<(Text, Vec<Shown>)>, pub replacing: bool }
  pub struct SettingsScreen { pub relay: Option<Relay>, pub beside: Option<Text>, pub log_folder: Shown /* by the rule for names; the real path stays in the model, for ShowFolder */, pub version: &'static str,
                              pub frames_watched: bool, pub problem: Option<(Text, Vec<Shown>)> }
  // Control gains: SetupField, PasteFromClipboard, Continue, Settings, Back, ReplaceSetup, ForgetSetup
  // Action gains: PasteSetup(Zeroizing<String>), OpenSettings, LeaveSettings, ReplaceSetup, ForgetSetup
  // Effect gains: StoreSetup(Zeroizing<String>), ForgetSetup
  // Report gains: SetupStored(Result<Relay, String>), SetupForgotten(Result<(), String>)
  ```
  Who does what: the model checks a pasted text with `RelaySetup::decode` to choose its sentence, keeps nothing of it, and returns `StoreSetup(cleaned text)`. The window's side, which owns the `Store`, carries the effect out: `store`, then `Driver::set_setup(Some(setup))` and `Driver::report(SetupStored(Ok(relay_of(..))))`, or the system's words in `Err`. `ForgetSetup` and `StoreLanguage` go the same way. A failure is shown on the screen it came from, with the system's words on a row of their own.

- [ ] **Step 1: Failing tests** (`tests/settings.rs`): `the_stored_text_wins_over_the_file_beside`; `a_stored_file_that_cannot_be_used_stops_and_does_not_fall_through` (a damaged stored file with a good file beside: `StoredUnusable`); `a_stored_file_open_to_others_is_refused` (Unix, mode 0644: `OpenToOthers`); `a_link_is_not_followed` (both places); `a_file_over_4_kib_is_refused`; `a_file_in_utf_16_is_refused_with_its_own_reason` (the bytes PowerShell 5.1 writes for `> file`: `Utf16`); `the_file_beside_is_read_whatever_its_rights_and_said_when_open` (Unix, 0666: `Setup` with `Beside::OpenToOthers { read: true, write: true }`); `the_written_file_is_0600_from_creation` (an observer thread never sees another mode); `forget_removes_it`; `the_language_file_is_read_strictly` (`"de\n"` → De; `"de "`, `"DE"`, 5 KiB → None).
  Model: `a_pasted_invite_says_it_is_an_invite` (`Text::SetupAnInvite`) and one test for each `SetupError`; `after_acceptance_the_model_holds_no_text` (`Debug` of the whole `App` contains neither the token nor the text; `StoreSetup` is returned once); `a_store_that_fails_says_so_and_stays_on_setup`; `settings_are_offered_on_start_only` (and on `Ended` only with `offers_settings`); `forget_returns_to_setup`; `a_stored_problem_names_file_and_reason_on_rows_of_their_own`; `settings_say_when_frames_are_not_watched`.
- [ ] **Step 2:** Run. Expected: no `Store`.
- [ ] **Step 3:** Implement; opening without following a link and the owner and mode checks in `platform` (`rustix`; Windows: a regular file that is no reparse point), no `unsafe`.
- [ ] **Step 4:** Run: pass. Guards seen red: the mode check, the no-follow flag, the size limit, the refusal to fall through.
- [ ] **Step 5:** Threat model: threat 13 gains the two settings files and the language file; threat 25 (no `REACHSHELL_` variable, no secret as an argument, the stored setup text is a secret in a file); the planted-file part of the setup-text threat. Overview "Files". Commit `feat(reach-app): where the app keeps its setup text`.

### Task 21: Setup and Settings in the window

**Files:**
- Create: `crates/reach-gui/src/draw/{setup.rs,settings.rs}`
- Modify: `crates/reach-gui/src/{draw/mod.rs,app.rs,lib.rs}`, `crates/reach-gui/Cargo.toml` (`sys-locale`)
- Test: `crates/reach-gui/src/draw/{setup.rs,settings.rs}`, `crates/reach-gui/src/app.rs`

**Interfaces:**
- Consumes: Task 20; how to clear a text field's undo history in the pinned `egui` (verified in Step 0).
- Produces: `run` builds `Start` from `Store::find().at_start()`, `Store::language()` or `Language::from_tag(sys_locale::get_locale())`, `is_elevated()`, `shows_folder()` (`Yes`, `NoProgram` or `Elevated`), the log folder under `state_dir()`, `CARGO_PKG_VERSION`, and `watch_frames` as Task 1 settled it; carries out `StoreSetup`, `ForgetSetup`, `StoreLanguage`, `ShowFolder`, `CopyInvite`, `CopyPath` and reports each result; replaces Task 19's stand-in reader.

- [ ] **Step 0:** Verify in the pinned `egui`, and add to "Verified facts": how a `TextEdit`'s state and undo history are removed; that text is laid out left to right without reordering (a line with U+202E replaced upstream is not the test: draw a `Shown` of Hebrew letters and read the glyph order).
- [ ] **Step 1: Failing tests:** `after_a_setup_text_is_accepted_undo_leaves_the_field_empty` (type a valid text with a token, Continue, back to "Replace setup text", Ctrl-Z / Cmd-Z: the field is empty and the token is in no drawn text); `the_token_is_never_drawn` (through setup, start, invite, settings: no drawn text contains it or the setup text); `settings_show_host_and_port_and_with_or_without_token`; `paste_from_clipboard_takes_the_clipboard_once`; `each_setup_error_has_its_sentence_in_both_languages`; `the_language_switch_changes_every_sentence_at_once_and_is_stored`; `the_first_language_is_the_systems`; `a_failed_store_is_reported_back_and_shown`.
- [ ] **Step 2:** Run. Expected: fail (no setup screen drawn).
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run: pass. Guard seen red: without clearing the field's state, the undo test shows the text again.
- [ ] **Step 5:** The change description justifies `sys-locale`. Commit `feat(reach-gui): setup by a pasted text, and Settings`.

### Task 22: Packaging, the rest

**Files:**
- Modify: `.github/workflows/prerelease.yml`, `crates/reach-gui/build.rs`, `README.md`
- Create: `packaging/README.txt.in`

**Interfaces:**
- Produces: archives `reachshell-app-<commit>-<target>` holding the app, `reachshell` (Windows `command-line\reachshell.exe`; macOS inside the bundle beside the executable; Linux in the archive, the static musl build), `LICENSE`, `README.txt`, `SHA256SUMS`.

- [ ] **Step 1: The failing checks,** added first: Windows — no import of a Visual C++ runtime; the version resource carries the workspace version. Linux — no library outside glibc at link time (`readelf -d`), a start without a display exits 2 with its line, a start under `xvfb-run` stays up 5 s, ends within 10 s of `SIGTERM` and exits 0. macOS — the bundle has `reachshell` beside its executable, and `codesign --verify --deep` holds after packing and unpacking with `ditto`. All — `SHA256SUMS` verifies; `README.txt` is in the archive.
- [ ] **Step 2:** Run the workflow by dispatch on the branch. Expected: the new steps fail.
- [ ] **Step 3:** Implement. macOS: sign `reachshell` in the bundle first and the bundle after it (inner first); otherwise `codesign` of the bundle may fail, or `--verify --deep` not hold, on x86_64 in particular. `README.txt`: what the program is, that it is unsigned and what each system says about that (macOS: "Open Anyway" under Privacy & Security, or removing the quarantine), how a setup text gets in.
- [ ] **Step 4:** The dispatch is green on all four targets.
- [ ] **Step 5:** `README.md`: status, "How it works" (a window for the host person), and that before milestone 4 the helper downloads the workflow's artifact (a GitHub login, kept 30 days) and forwards the archive with the setup text or with `reachshell-setup.txt` in it; no public download of unsigned programs. Commit `build: the app's download, whole`.

### Task 23: Command files are held while they run (Windows, every level)

Design: "Command files of an elevated host", part A. Defence in depth: this task does not claim to close the rewrite by itself.

**Files:**
- Modify: `crates/reach-host/src/runner/{mod.rs,platform/mod.rs,platform/unix.rs,platform/windows.rs}`, `docs/engineering/testing.md`
- Test: `crates/reach-host/src/runner/mod.rs` (unit, Windows)

**Interfaces:**
- Produces:
  ```rust
  // trait OperatingSystem
  /// Opens the closed command file for reading, sharing reading only, and checks through that handle that it
  /// holds `content`. While the handle lives nobody can open the file to write, rename, replace or remove it.
  /// Unix: Ok(None).
  fn hold(path: &Path, content: &[u8]) -> io::Result<Option<File>>;
  // struct Script { held: Option<File>, path: TempPath }   — `held` declared first: it is dropped before the file is removed, on every path
  const HOLD_ATTEMPTS: u32 = 5;  const HOLD_PAUSE: Duration = Duration::from_millis(20);   // for a sharing violation that passes (a scanner)
  ```
  A file that cannot be held after `HOLD_ATTEMPTS`, or that reads back otherwise, is `RunError::Io`, which the helper sees as exit 125 like every command that could not be started.

- [ ] **Step 0: Verify on VM 116** and add to "Verified facts". Stop rule as in Task 1.
  - `powershell`, `pwsh`, `cmd` and a `bash` for Windows each run a script that another handle holds with read access and `FILE_SHARE_READ` only. **Stop** if one cannot; report which, and the options (hold with other sharing for that shell; refuse that shell).
  - A held file cannot be written, renamed, replaced or deleted by another process of the same user; each directory above it, up to `reachshell`, cannot be renamed.
  - Two cases the hold may not cover: (a) a process that opened the file for writing before the hold — does the hold then fail (expected: yes, a sharing violation, and so the command is not run)? (b) a process that mapped the file writable in the gap and closed its handle — can it still change the bytes after the hold? Whatever (b) gives is written into threat 19 by Task 25; it does not stop this task, because B closes the rewrite for an elevated host.
- [ ] **Step 1: Failing tests** (`#[cfg(windows)]`):
  ```rust
  #[tokio::test] async fn a_command_file_cannot_be_written_renamed_or_removed_while_it_runs()
      // a command that sleeps; meanwhile OpenOptions::write on its file, fs::rename and fs::remove_file each fail
      // with a sharing violation; the command's output is that of the text given
  #[tokio::test] async fn a_command_file_changed_before_it_was_held_is_not_run()
      // the cfg(test) hook BEFORE_HOLD rewrites the file to create a marker file; run() is Err(RunError::Io(_)); the marker does not exist
  #[tokio::test] async fn a_command_file_someone_holds_open_to_write_is_not_run()
  #[tokio::test] async fn a_sharing_violation_that_passes_is_waited_out()      // the hook holds the file for 30 ms: the command runs
  #[tokio::test] async fn the_file_is_removed_after_the_run_and_after_a_dropped_run()
  ```
- [ ] **Step 2:** Run on VM 116 (`cargo test -p reach-host --locked -j 2 runner -- --test-threads=2`). Expected: the first fails at the write (it succeeds today), the second finds the marker.
- [ ] **Step 3:** Implement in this order: write, close, open with `std::os::windows::fs::OpenOptionsExt::share_mode(FILE_SHARE_READ)`, read back through that handle, compare. No `unsafe`. The hook is a `#[cfg(test)]` static, in the manner of `before_every_step_on_the_disk`.
- [ ] **Step 4:** Run: pass; the whole suite of `reach-host` and `reach-e2e` passes on Windows, and on Unix unchanged.
- [ ] **Step 5:** `testing.md`: the new hook in the table of test-only entry points. Commit `fix(reach-host): a command file is held while its shell runs`.

### Task 24: An elevated host keeps its command files in a labelled folder

Design: part B. Approved by the user. This is what closes the rewrite, the removal race, the reading and the lock for an elevated host.

**Files:**
- Create: `crates/reach-transfer/src/platform/windows/{label.rs,places.rs}` (or sections of `platform/windows.rs`), `crates/reach-host/tests/elevated.rs`
- Modify: `crates/reach-transfer/src/{lib.rs,platform/mod.rs,platform/windows.rs}`, `crates/reach-client/src/platform/{mod.rs,windows.rs}`, `crates/reach-host/src/runner/{mod.rs,run_dir.rs,platform/mod.rs,platform/unix.rs,platform/windows.rs}`, `.github/workflows/ci.yml`, `docs/engineering/testing.md`, `docs/architecture/overview.md` (what `reach-transfer`'s `platform` module holds)
- Test: `crates/reach-transfer/src/platform/windows.rs`, `crates/reach-host/src/runner/platform/windows.rs`, `crates/reach-host/tests/elevated.rs`

**Interfaces:**
- Consumes: from `reach-client` after `elevated-pipe`: `Label { level, mask }`, `NO_WRITE_UP`, `own_level`, `label_of`, and its test helpers `one_level_down`, `lower_this_thread`.
- Produces:
  ```rust
  // reach_transfer::windows   (cfg(windows); the home of Windows code both cores share — no new crate edge, no further crate with unsafe)
  pub const NO_WRITE_UP: u32 = 0x1;  pub const NO_READ_UP: u32 = 0x2;
  #[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct Label { pub level: u32, pub mask: u32 }
  pub fn own_level() -> io::Result<u32>;
  pub fn label_of(object: BorrowedHandle<'_>) -> io::Result<Option<Label>>;
  /// Creates `path` with the label in the same call, handed down to what is made inside. Fails if it exists.
  pub fn create_labelled_dir(path: &Path, label: Label) -> io::Result<()>;
  /// Opens a directory that is no reparse point, without sharing deletion: while the handle lives it cannot be renamed or removed.
  pub fn hold_dir(path: &Path) -> io::Result<File>;
  /// Creates a directory inside a held one, by handle and not by the parent's path.
  pub fn create_dir_in(parent: &File, name: &OsStr) -> io::Result<File>;
  /// Where an open file or directory is, without a link or junction in the path.
  pub fn resolved_path(file: &File) -> io::Result<PathBuf>;
  // reach_host::runner::platform::windows
  fn command_files_base(variable: impl Fn(&str) -> Option<OsString>, elevated: bool) -> io::Result<PathBuf>;   // ...\run or ...\run-elevated
  // trait OperatingSystem
  type Parent;                                                  // Unix: (); Windows: Option<File>, Some for an elevated host
  fn default_parent() -> io::Result<(PathBuf, Self::Parent)>;   // prepared, and on Windows checked to be inside the profile by where it really is
  fn prepare_parent(parent: &Path) -> io::Result<(PathBuf, Self::Parent)>; // Windows, elevated: create labelled or accept only as the design says; the resolved path, and the folder held
  fn create_run_dir(parent: &Self::Parent, path: &Path) -> io::Result<()>;   // Windows, elevated: through the held parent; its label read back
  ```
  **The path in use is resolved** (required; added after the review of Task 23). `hold_dir` refuses a reparse point in the last component only, and `command_files_base` resolves only for its check and returns the path as it came, so holding `run-elevated` does not cover the folders above it: with `reachshell` made a junction before the start, the host would label and hold the folder it leads to, and the shell would open the path through the junction after it was switched. So for an elevated host the path of the run directory, of the command file and in the shell's argument is built from the resolved path of the **held** folder, with no reparse point in any component: from the handle (`GetFinalPathNameByHandleW`), or canonicalised and then shown to be the same object as the held one (volume and file number). The resolved path is checked to be inside the profile again. `prepare_parent` therefore gives back the resolved path together with the handle, and `RunDir` uses no other.

  `RunDir` keeps the `Parent` for its life and closes its own handles before it removes its directory. An elevated runner's clean-up looks only at `run-elevated`. The helpers that lower a thread's level stay test code: `#[cfg(test)]` in `reach-transfer` where the label tests are, and in `reach-client`. *(As built: no copy in `reach-e2e`, which forbids `unsafe`. The tests of `reach-host` use a process instead, a copy of the test program labelled Medium with `icacls`, as invariant 10's test does.)*

- [ ] **Step 0: Verify on VM 116, elevated,** and add to "Verified facts". **Stop** if one fails, with the options (an access list that names the high level is not one: both levels have the same user).
  - A process without a special privilege can create a directory with a label of its own level and "no write up, no read up", in the creating call.
  - A file and a directory made inside get the label without being given one.
  - A thread one level down is refused there: create, write, delete, list, rename.
  - That thread cannot rename or delete `run-elevated` itself through its rights on the parent while the folder is held, and cannot before it is held either (if it can before, the hold from the check on is what counts; say which was seen).
  - On an idle elevated runner (no command file held) neither a lowered thread nor a process of the same level can rename or replace `reachshell`, or any other real folder between the profile and `run-elevated`. (*Added after the re-review of Task 23.*) **Stop** if one can, with the options: hold every folder up to the profile, or resolve and compare again before every start.
  - Every shell (`cmd` above all, `powershell`, `pwsh`, `bash`, `sh`), started with the runner's arguments, takes a script by the form of path that resolving gives (`\\?\C:\…`). If one does not, the prefix is stripped where the rest is a plain drive path of less than 260 characters; say which form each shell gets. **Stop** if a shell takes neither.
- [ ] **Step 1: Failing tests.** `reach-transfer` (moved with the code, plus): `as_elevated_a_labelled_folder_reads_back_its_label`; `as_elevated_what_is_made_inside_has_the_label_too`; `a_held_folder_cannot_be_renamed_or_removed`. `reach-host`: `command_files_of_an_elevated_host_are_in_another_folder` (Windows, every level: `command_files_base(.., true)` ends in `reachshell\run-elevated`, `false` in `reachshell\run`); `as_elevated_the_command_files_are_in_a_folder_labelled_with_this_level`; `as_elevated_a_folder_without_the_label_is_refused_and_named` (a plain `run-elevated` made first: `RunError::CommandFiles` whose text names the folder); `as_elevated_a_link_in_its_place_is_refused` (a junction); `as_elevated_the_folder_cannot_be_swapped_after_it_was_checked` (a `cfg(test)` hook between the check and the making of the run directory tries to rename the folder away and put another in its place: the rename fails, and the run directory is in the checked folder); `as_elevated_a_junction_above_the_folder_that_is_switched_changes_nothing` (`reachshell` is a junction to X when the runner is made; a `cfg(test)` hook between the hold of the command file and the start of the shell, `BEFORE_SPAWN`, switches it to Y, which has a `run-elevated` with the same run directory and in it a command file of the same name with another text: the command that runs is the one given, the planted one leaves no marker, and the path the shell was started with has no reparse point in any component. Switched earlier it would show nothing: the file would then be made and held in Y); `as_elevated_no_folder_above_can_be_renamed_while_the_host_is_idle`; `as_elevated_a_lowered_token_cannot_create_or_change_a_command_file` (on a lowered thread: create, write, delete, list each fail with access denied); `as_elevated_nothing_is_removed_from_the_folder_of_other_levels` (a real left-behind run directory `run-<16>` with a file, and no lock held, in `run`: after an elevated `Runner::new` the file is there; the same directory in `run-elevated` is cleared).
  Tests named `as_elevated_…` print that they skip and pass where `is_elevated()` is false; where `REQUIRE_ELEVATED_TESTS` is set they fail instead of skipping. The Windows job of `ci.yml` sets it for a step that runs them and fails if none ran (as the `as_root_` step does).
- [ ] **Step 2:** Run on VM 116 in an elevated terminal, within the machine's limits. Expected: do not compile (`create_labelled_dir`).
- [ ] **Step 3:** Move the label code to `reach-transfer` (bodies unchanged; `reach-client` calls it there, and its `invariant_10_*` tests pass with no assertion changed); write `create_labelled_dir` (a security descriptor from `S:(ML;OICI;NWNR;;;S-1-16-<level>)` passed to `CreateDirectoryW`), `hold_dir`, `create_dir_in`; branch `default_parent` and `prepare_parent` on `is_elevated()`.
- [ ] **Step 4:** Run: pass elevated and not elevated on Windows; Unix unchanged. Guards seen red: the label check on an existing folder; the reparse-point check; the hold (without it the swap test's rename succeeds); the resolved path (with the unresolved one the switched junction's command runs); the separate folder (with it removed, the left-behind file in `run` is gone).
- [ ] **Step 5:** `testing.md`: the `as_elevated_…` rule, the new hook. Commit `fix(reach-host): an elevated host's command files are out of reach of lower levels`.

### Task 25: Shells come from places the system names

Design: part C, approved by the user; then invariant 11 and the documents of A, B and C.

**Files:**
- Modify: `crates/reach-transfer/src/platform/windows.rs` (the two calls), `crates/reach-host/src/runner/{mod.rs,shell.rs,platform/mod.rs,platform/windows.rs}`, `crates/reach-host/src/exec.rs` (the refusal), `docs/architecture/{overview.md,threat-model.md}`, `docs/engineering/testing.md`
- Create: `docs/adr/0016-command-files-of-an-elevated-host.md`, `crates/reach-e2e/tests/elevated.rs`
- Test: `crates/reach-host/src/runner/platform/windows.rs` (the pure functions compiled on every system under `cfg(any(windows, test))`), `crates/reach-e2e/tests/elevated.rs`

**Interfaces:**
- Produces:
  ```rust
  // reach_transfer::windows
  pub fn system_directory() -> io::Result<PathBuf>;        // GetSystemDirectoryW
  pub fn program_folders() -> io::Result<Vec<PathBuf>>;    // the known folders ProgramFiles, ProgramFilesX64, ProgramFilesX86; resolved; never the environment
  // reach_host::runner::platform::windows
  struct Places { system: PathBuf, programs: Vec<PathBuf> }             // asked once, when the runner is made
  /// Whether an elevated host may run the shell at `resolved` (links and junctions already resolved): only under a program folder.
  fn out_of_reach(resolved: &Path, programs: &[PathBuf]) -> bool;
  enum Found { Shell(PathBuf), OutOfReach, Missing }
  /// `powershell` and `cmd`: from `places.system`, for every host. `pwsh`, `bash`, `sh`: from `path`; for an elevated host
  /// resolved and checked, and the resolved path is what is returned and run.
  fn find_shell(shell: Shell, path: Option<&OsStr>, places: &Places, elevated: bool) -> Found;
  // reach_host
  RunError::ShellOutOfReach(Shell)
  // exec.rs: a refusal of its own, with the fixed line
  //   "this shell is installed where programs without administrator rights can change it; the host runs with administrator rights"
  ```
  The Windows directory is no root. `SystemRoot` and `windir` of the environment are read nowhere any more. For an elevated host `default_shell`, `shells()` and `info` count only `Found::Shell`.

- [x] **Step 0 (run on 2027-01-01, after the task; see "Verified facts"): Verify on VM 116** and add to "Verified facts": where `winget`, the Microsoft Store and Git for Windows put `pwsh.exe`, `bash.exe` and `sh.exe`, and whether `canonicalize` resolves the Store's alias; that each of the five shells starts from the path `canonicalize` returns (`\\?\C:\…`), or that the prefix has to be stripped for it (then `find_shell` returns the stripped form of the resolved path, and the test below holds it to that).
- [ ] **Left open of Step 0:** what the Microsoft Store itself installs, and `pwsh` started by hand from `\\?\C:\…` (its line was cut from the output; an elevated host ran commands in the `pwsh` of `C:\Program Files`).
- [ ] **Step 1: Failing tests:** `the_system_directory_is_not_taken_from_the_environment` (Windows: `SystemRoot` and `windir` set to a folder of the test that holds a `System32\cmd.exe` of the test: `find_shell(Cmd, ..)` is still the system's); `an_elevated_host_takes_no_shell_from_a_folder_of_the_user` (`PATH` = a temporary folder with `pwsh.exe`, then a second temporary folder given as a program folder: elevated finds the second, not elevated the first); `the_windows_directory_is_no_root` (a `pwsh.exe` under the system directory's parent, in `Temp`: `OutOfReach`); `a_junction_out_of_the_program_folders_does_not_count` (Windows); `the_path_that_was_checked_is_the_path_that_runs` (a junction on `PATH` into a program folder: `Found::Shell` holds the resolved target, not the junction's path); `an_elevated_host_without_such_a_pwsh_defaults_to_powershell`; `as_elevated_a_named_shell_out_of_reach_is_refused_and_says_why` (the helper's error stream has the line, exit 125); `a_host_that_is_not_elevated_finds_what_it_found_before`.
  `reach-e2e/tests/elevated.rs`: `invariant_11_an_elevated_host_runs_what_it_wrote_with_a_shell_of_the_system` (skips by the `as_elevated_…` rule; a session; a lowered thread tries to write the command file and plants a `pwsh.exe` first on `PATH`; the command's output is the given text's, the planted program left no marker, and the audit log's hash of the text is the hash of what was given).
- [ ] **Step 2:** Run. Expected: the first test finds the test's `cmd.exe`; the second the user's `pwsh.exe`.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run: pass. Guards seen red: `out_of_reach` returning `true` always; `find_shell` returning the unresolved path.
- [ ] **Step 5: Documents.** ADR 0016 with the four options not taken, and which installations an elevated host no longer uses. Threat 19: the gaps closed, the tests by name, what Step 0 of Task 23 found about a mapping, and what remains as the design lists it; the sentence "nothing here hardens either" goes. Invariant 11 in the threat model, its test in `testing.md`'s invariant row. Overview, "Commands": the folder of an elevated Windows host, held and read back, where shells and the system directory come from. Commit `fix(reach-host): shells from places the system names, and only safe ones for an elevated host`.

### Task 26: An elevated host's shells start without the variables that load code

**Built, and taken out again on 2027-01-01 by decision of the maintainer** (ADR 0016): a command is meant to behave as if the person had typed it in their own terminal. In the place of this task's tests stands `a_command_gets_the_environment_of_the_host_as_it_is`. What follows is the task as it was done.

Design: part D, **decided by the user on 2026-12-29**. It changes the runner's rule that a command gets the host program's environment unchanged, for an elevated Windows host and for the variables listed here and no others. No other task rests on it.

**Files:**
- Modify: `crates/reach-host/src/runner/{mod.rs,shell.rs}`, `docs/architecture/{overview.md,threat-model.md}`, `docs/adr/0016-command-files-of-an-elevated-host.md`
- Test: `crates/reach-host/src/runner/shell.rs` (unit, every system), `crates/reach-host/tests/elevated.rs`

**Interfaces:**
- Produces:
  ```rust
  /// Whether an elevated Windows host keeps this variable from the shells it starts. Names compared without regard to case.
  /// True for a name that begins with "COR_", "CORECLR_", "COMPlus_" or "DOTNET_", and for "BASH_ENV" and "ENV".
  pub(super) fn loads_code(name: &OsStr) -> bool;
  ```
  Applied in `Runner::execute` beside `env_remove(TOKEN_VARIABLE)`, for an elevated Windows host only. Already there and checked in `shell.rs`: `-NoProfile` for both PowerShells, `/D` for `cmd`.

- **`NoDefaultCurrentDirectoryInExePath` stays** (from the review of Task 24, built there): whatever this task does to the environment of an elevated host, `OperatingSystem::added_environment` is applied after it, and `as_elevated_a_planted_program_is_not_run_by_its_bare_name` passes unchanged.
- **Modules matter more than the design assumed** (seen in Task 24, "Verified facts"): one in the user's `Documents` replaces even `Get-ChildItem` in an elevated PowerShell started with our arguments.
- [x] **Step 0 (run on 2027-01-01, after the task; see "Verified facts"): Verify on VM 116:** what Windows PowerShell 5.1 and `pwsh` each do with a `PSModulePath` they are given — is the user's `Documents\…\Modules` added again? If one value keeps it out in both, report it as a proposed addition to this task (it is not in the approved list); if not, module loading stays in "what remains", as the design says now.
- [ ] **Step 1: Failing tests:** `the_variables_that_load_code_are_these` (a table: `COR_PROFILER`, `cor_profiler_path`, `CORECLR_PROFILER_PATH_64`, `COMPlus_ReadyToRun`, `DOTNET_STARTUP_HOOKS`, `DOTNET_ROOT`, `BASH_ENV`, `ENV` true; `PATH`, `ENVIRONMENT`, `CORPUS`, `PSModulePath`, `USERPROFILE` false); `as_elevated_an_elevated_host_starts_its_shells_without_the_variables_that_load_code` (the test process sets `DOTNET_STARTUP_HOOKS` and `BASH_ENV`; a command that prints its environment shows neither, and shows `PATH`); `a_host_that_is_not_elevated_passes_its_environment_on` (the same command shows both).
- [ ] **Step 2:** Run. Expected: `loads_code` not found.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run: pass. Guard seen red: without the removal the elevated test prints both.
- [ ] **Step 5:** Overview, "Commands": the sentence about a command's environment gains the exception. Threat 19 and ADR 0016: the variables move from "what remains" to the defences. Commit `fix(reach-host): an elevated host's shells start without the variables that load code`.

### Task 27: Restart as administrator (Windows)

**Files:**
- Modify: `crates/reach-app/src/{model.rs,screen.rs}`, `crates/reach-gui/src/{app.rs,draw/start.rs,life.rs,platform/mod.rs,platform/windows.rs}`, `crates/reach-gui/Cargo.toml` (`windows-sys` feature `Win32_UI_Shell`), `docs/architecture/threat-model.md`
- Test: `crates/reach-app/src/model.rs`, `crates/reach-gui/src/platform/mod.rs`, `crates/reach-gui/src/draw/start.rs`

**Interfaces:**
- Consumes: Tasks 23 to 25 done (the button is not built before them); `Start::{elevated, can_elevate}`; `life::lock_instance`; `Report`.
- Produces:
  ```rust
  // Control gains: RestartElevated.  Action gains: RestartElevated.  Effect gains: RestartElevated
  // Report gains: Elevation(Elevation)
  #[derive(Debug)] pub enum Elevation { Started, Refused, Failed(String) }   // reach_app; Refused: the person said no at the prompt
  // reach_gui::platform
  /// What is handed to ShellExecuteExW, as plain data, so that a test can read it.
  pub(crate) struct Launch { pub verb: &'static str, pub file: PathBuf, pub parameters: Option<String>, pub directory: Option<PathBuf> }
  pub(crate) fn elevated_launch(program: &Path) -> Launch;    // verb "runas", the program, no parameters, no directory
  pub(crate) fn launch(launch: &Launch) -> Elevation;         // the unsafe call; ERROR_CANCELLED is Refused; Unix: Failed
  ```

- [ ] **Step 1: Failing tests:** `restart_is_offered_on_start_only_and_only_when_not_elevated` (property: the control is offered only on `Screen::Start` with `can_elevate && !elevated`; never with a host); `restart_is_not_offered_off_windows` (`can_elevate` false); `a_refused_prompt_leaves_the_app_as_it_was` (`Report::Elevation(Refused)`: Start, nothing shown); `another_failure_is_shown_with_the_systems_words_on_their_own_row`; `started_exits`; `nothing_is_handed_to_the_new_instance` (`elevated_launch(p)` is `Launch { verb: "runas", file: p, parameters: None, directory: None }`, and the process environment gained no `REACHSHELL_` variable across the effect); `the_lock_is_given_up_before_and_taken_again_after_a_refusal`; drawn: the control exists with its translated name, and "Running with administrator rights" is red when elevated.
- [ ] **Step 2:** Run. Expected: `RestartElevated` not found.
- [ ] **Step 3:** Implement; about thirty lines of `unsafe` in `platform/windows.rs`, each block with `// SAFETY:`.
- [ ] **Step 4:** Run: pass. The prompt itself cannot be automated; it is in the manual sessions.
- [ ] **Step 5:** Threat model: the residual of the setup-text threat (an elevated app reads a setting that programs without elevation can write, which changes the relay and nothing else); threat 16 names the app. Commit `feat(reach-gui): restart as administrator on Windows`.

### Task 28: Set up command line

**Files:**
- Create: `crates/reach-app/src/search_path.rs`, `crates/reach-gui/src/command_line.rs`, `crates/reach-gui/tests/command_line.rs`
- Modify: `crates/reach-app/src/{lib.rs,model.rs,screen.rs}`, `crates/reach-gui/src/{lib.rs,draw/settings.rs,app.rs,platform/mod.rs,platform/unix.rs,platform/windows.rs}`, `crates/reach-gui/Cargo.toml` (`Win32_System_Registry`, `Win32_UI_WindowsAndMessaging`), `docs/architecture/{overview.md,threat-model.md}`, `docs/engineering/testing.md`
- Test: `crates/reach-app/src/{search_path.rs,model.rs}`, `crates/reach-gui/tests/command_line.rs`

**Interfaces:**
- Produces:
  ```rust
  // reach_app::search_path — pure
  pub fn with_entry(path: &str, entry: &str) -> Option<String>;      // appended last; None if it is there already (case and a trailing '\' aside)
  pub fn without_entry(path: &str, entry: &str) -> Option<String>;   // exactly our entry taken out; None if absent
  // reach_app
  #[derive(Clone, Debug)]
  pub enum CommandLine { NotShipped, Elevated, Offered { target: Shown, replaces: bool, set_up_already: bool },
                         Asking { shipped: Shown, target: Shown, replaces: bool }, AskingToRemoveOther { target: Shown },
                         Done { line_to_add: Option<&'static str>, note: Option<Text> }, Removed, Failed(Vec<Shown>) }
  // SettingsScreen gains: pub command_line: CommandLine.   Start gains: pub command_line: CommandLine (NotShipped, Elevated or Offered)
  // Control gains: SetUpCommandLine, ConfirmSetUp, RemoveCommandLine, ConfirmRemove, CopyLine
  // Action gains the same five.  Effect gains: SetUpCommandLine, RemoveCommandLine { although_other: bool }, CopyText(&'static str)
  // Report gains: CommandLineSetUp(Result<(), String>), CommandLineRemoved(Result<Removed, String>)
  #[derive(Debug, PartialEq, Eq)] pub enum Removed { Gone, OtherContent }
  // reach_gui::command_line, reachable by tests through reach_gui::testing
  pub(crate) fn shipped() -> Option<PathBuf>;                        // command-line\reachshell.exe; in the bundle; in the archive's folder
  pub(crate) fn target() -> Option<PathBuf>;                         // %LOCALAPPDATA%\Programs\reachshell\reachshell.exe; ~/.local/bin/reachshell
  pub(crate) fn set_up(shipped: &Path, target: &Path) -> io::Result<()>;        // beside the target, then renamed onto it; Unix mode 0755
  pub(crate) fn remove(shipped: &Path, target: &Path, although_other: bool) -> io::Result<Removed>;
  // reach_gui::platform (Windows)
  pub(crate) fn user_path(key: &UserKey) -> io::Result<(String, u32)>;          // value and its registry type
  pub(crate) fn set_user_path(key: &UserKey, value: &str, kind: u32) -> io::Result<()>;   // then WM_SETTINGCHANGE "Environment"
  ```

- [ ] **Step 0: Verify, and add to "Verified facts":** whether the quarantine (macOS) and the zone mark (Windows) travel with the copy, and what the system says at the first start from a terminal. The `note` in `Done` says what was found.
- [ ] **Step 1: Failing tests.** Pure, unit and property: `adding_twice_adds_once`; `removing_takes_exactly_our_entry`; `other_entries_and_their_order_survive`; `with_and_without_a_trailing_semicolon`; `an_entry_that_only_starts_like_ours_stays`. Component (`tests/command_line.rs`, a directory of the test): `a_link_at_the_target_is_replaced_and_not_followed` (the link's old target is unchanged); `a_failed_copy_leaves_the_old_file`; `remove_leaves_a_file_with_other_content_until_asked_again`; `the_copy_is_0755` (Unix); `on_unix_no_other_file_is_created_or_changed` (after `set_up`, nothing under the test's home but the target). Windows: `the_path_value_round_trips_and_keeps_its_type` in a registry key of the test's own (`REG_EXPAND_SZ` stays `REG_EXPAND_SZ`). Model: `nothing_happens_before_the_panel_is_confirmed`; `the_panel_names_both_paths_and_says_when_a_file_is_replaced`; `it_is_not_offered_when_elevated`; `without_the_shipped_program_the_button_is_drawn_disabled_and_says_why`; `on_unix_the_line_to_add_is_shown_with_copy`; `a_failure_comes_back_and_is_shown`; `other_content_asks_a_second_time_naming_the_file`.
- [ ] **Step 2:** Run. Expected: no module.
- [ ] **Step 3:** Implement. The registry calls are `unsafe` in `platform/windows.rs`.
- [ ] **Step 4:** Run: pass. Guards seen red: the rename-onto (writing through the target follows the link); the content check in `remove`.
- [ ] **Step 5:** Threat model: the new threat "the app changes the user's search path and puts a program there". Overview: "The app" gains the button. `testing.md`: what `reach_gui::testing` gained. Commit `feat(reach-gui): set up the command line from Settings`.

---

## After the tasks

- **Gate 2, before the whole-branch review starts:** the maintainer has observed remote desktop on Windows (connected, then disconnected) and runs on a real Linux desktop, by the manual list under "Verified facts", and the results are written there.
- **The maintainer's manual session:** the list under Task 1, with `probe`; and, from the built archive, a session on a freshly set up machine of each system in German and in English; Windows (VM 116): "Restart as administrator" under the same and under another account, a remote-desktop session, the window minimised, covered and behind a locked screen during a session, the app started from a shortcut set to "run minimised"; macOS: Quit from the menu and from the Dock, and log-out, each with a command running, and a look for what survived. What it turns up becomes tasks with reproducing tests.
- **German** that the mockups did not have (listed in the reports of Tasks 11, 20, 27, 28) is read by the user.
- **By 23 March 2027: a new home for the Linux app job.** GitHub fails jobs on `ubuntu-22.04` on purpose from that day on and retires the image on 17 April 2027 ("Verified facts", Task 3). Either a container of Ubuntu 22.04 on a newer runner, or a higher minimum than glibc 2.35, which the maintainer decides. If the branch is merged before, this goes into the plan of milestone 4.
- **A whole-branch review** of `m3-host-app` against the design's decisions 1 to 19, the Review Focus above and the stop list; the four gates on all three systems; then one pull request to `main`, merged by a merge commit.

## Verified facts

(Tasks 1, 3, 21, 23, 24, 25, 26 and 28 write here. Each line: the fact, how it was observed, on which system and version.)

**Task 1** (2026-12-29; `eframe`/`egui` 0.38.1, `winit` 0.30.13, `wgpu` 30.0.2). *Observed* is what `probe` wrote or a screenshot showed; *read* is from the source of the pinned version. How much each fact carries is in the table "Weakly observed" at the end. Observed on:
- **Windows** 11 build 26100 (VM 116, no graphics driver, console session, Direct3D 12). Run was a copy of the committed `probe` with one byte of its header changed, from console to window program, so that no console window was in the way.
- **macOS** 26.5.1 (`glow`), **with the screen locked throughout**.
- **X11** (Ubuntu 24.04, Xvfb, openbox, `glow` on llvmpipe).
- **GNOME** (Ubuntu 24.04, GNOME Shell 46.0 headless on Wayland without XWayland, as root, no real input devices, llvmpipe).

Facts:

- **The trait** (read). `fn logic(&mut self, ctx: &egui::Context, frame: &mut Frame)` (provided), `fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame)` (required), `fn on_exit(&mut self, _gl: Option<&glow::Context>)`; on Windows, where `glow` is off, `fn on_exit(&mut self)`. The implementation therefore needs a `cfg`, which belongs in `platform`.
- **AccessKit** (`cargo tree`). `accesskit` 0.25.2 is in the program on all three systems, a fixed part of `egui` since 0.34.0. No adapter is.
- **The renderer on Windows** (observed). `glow` opens no window without a graphics driver: `egui_glow requires opengl 2.0+`. `wgpu` with Direct3D 12 does, on that machine through WARP, Windows' own **software rendering** (adapter "Microsoft Basic Render Driver", type Cpu).
- **The signal for the frame watch** (observed, once for each state, about as long as the table says). The candidate: `logic` without `ui` means that the system does not ask the window to draw; neither means that the window thread hangs. It was seen on Windows, X11 and GNOME; on macOS only for a minimised window (the other states there: gate 1, below).

  | | Windows | macOS (locked) | X11 | GNOME on Wayland |
  |---|---|---|---|---|
  | minimised | `logic` only, `minimized=Some(true)`, 6 s | `logic` only, `minimized=Some(true)`, 6 s | `logic` only, `minimized` and `occluded` `Some(true)`, 6 s | `logic` only, no field says so, 4 s |
  | fully covered | both, 4 s | not observed (behind the lock it says nothing) | `logic` only, `occluded=Some(true)`, 5 s | `logic` only, no field says so, 5 s |
  | other workspace | both, 5 s | not observed | both, 5 s | `logic` only, no field says so, 3 s |
  | hidden with Cmd-H | - | not observed | - | - |
  | screen locked | both, 9 s | both, 15 s | not observed | not observed |
  | `probe hang` | neither, 9 s | neither, 5 s | neither, 5 s | neither, 5 s |

  `logic` runs in a hidden window only if something asks for a repaint; `probe` does so once a second from a second thread, as the driver will. A slow frame gives a single `logic` without `ui` as well (after 250 ms, read), so one such call is not yet "hidden".
- **Wayland** (observed, GNOME only). The signal was there without XWayland.
- **Restore and raise** (observed). Windows and X11: a window that minimised itself came back, and one behind a maximised window came to the front. macOS: restored. GNOME: neither happens; the request for attention arrives (`demands_attention` is set). On Windows `winit` gets the foreground by sending an Alt key press (read, `winit-0.30.13/src/platform_impl/windows/window.rs:1537`).
- **A start from a shortcut set to "run minimised"** (observed, Windows, the altered copy). The window opens normal, visible and in front, before the program asks for anything.
- **A panic in `ui`** (observed, one path on each system: a frame the run loop started). The hook's line is written, then `atexit` runs, exit code 101. `on_exit` does not run and `run_native` does not return. On macOS that path is caught by `winit` (`platform_impl/macos/observer.rs:44`, `event_loop.rs:439`). A panic from `drawRect:` (`view.rs:203`) or an input callback (`app.rs:22`) meets a plain `extern "C"` function (`objc2-0.5.3/src/macros/declare_class.rs:981`) and **may abort, without `atexit`** (read, not observed). Only the hook can be relied on.
- **An ordinary close** (observed, all four): `on_exit`, the return of `run_native`, `atexit`, in this order.
- **The display goes away** (observed). X server killed: `atexit` only, exit code 1. Wayland compositor killed: `on_exit`, `run_native` returns an error, `atexit`. No display at the start (Linux): `run_native` returns an error before the app is made.
- **Title bar under GNOME** (observed). `winit`'s plain frame has minimise, maximise and close. A click on close closes the window in order. The close button is a filled square, not a cross, and the bar shows **no title text**. `winit`'s `wayland-csd-adwaita` would draw a title but brings `ttf-parser`, which is marked unmaintained (RUSTSEC-2026-0192); `wayland-csd-adwaita-notitle` avoids that crate, needs `BSD-2-Clause` allowed, and has no title either. Neither is on.
- **Building on Linux** (observed). No development packages for X11, Wayland or OpenGL are needed; the program links glibc and libgcc only and loads the rest when it runs.
- **The clipboard** (read, not observed). Windows and macOS: `arboard`, the system's clipboard; the system keeps a copied text after the app ends. Wayland: `smithay-clipboard` first, `arboard` if that fails on a paste; the app itself holds what it copied, so it is gone when the app ends unless a clipboard manager took it. X11: `arboard`; the app holds it too, and hands it to a clipboard manager, if there is one, when it ends. Pasting removes nothing from the clipboard on any system.
- **What the toolkit reads from the environment** (read; every crate of the three trees searched; lines are of the registry source).
  - *The renderer on Windows.* `eframe`'s default setup (`egui-wgpu-0.38.1/src/setup.rs:245-256`) reads, in `wgpu-types-30.0.2/src/`: `WGPU_BACKEND` (`backend.rs:157`), `WGPU_DX12_COMPILER` (`:824`), `WGPU_DX12_PRESENTATION_SYSTEM` (`:702`), `WGPU_DX12_USE_FRAME_LATENCY_WAITABLE_OBJECT` (`:884`), **`WGPU_DX12_AGILITY_SDK_PATH` and `_VERSION`** (`:501-502`, `:520-523`), `WGPU_DX12_AGILITY_SDK_REQUIRE` (`:410`), `WGPU_NOOP_BACKEND` (`:664`), `WGPU_GL_DEBUG_FNS` (`:339`), `WGPU_GLES_MINOR_VERSION` (`:935`), `WGPU_GL_FENCE_BEHAVIOR` (`:999`), `WGPU_POWER_PREF` (`adapter.rs:91`), and in `instance.rs:300-333` `WGPU_VALIDATION`, `WGPU_DEBUG`, `WGPU_DISCARD_HAL_LABELS`, `WGPU_ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER`, `WGPU_GPU_BASED_VALIDATION`, `WGPU_VALIDATION_INDIRECT_CALL`, `WGPU_STRICT_WEBGPU_COMPLIANCE`. With the Agility variables set, `wgpu-hal-30.0.2/src/dx12/device_creation.rs:68-88` asks Direct3D to load its runtime from that directory. Whether Windows refuses an unsigned one there is not known.
  - *Read elsewhere, without effect here.* `WGPU_ADAPTER_NAME` (`wgpu-30.0.2/src/util/init.rs:16`) only in a helper that `eframe` does not call; `WGPU_CORE_LOCK_OBSERVE_DIR` (`wgpu-core-30.0.2/src/lock/observing.rs:251`) only in a debugging build of `wgpu-core`; `EGUI_INSPECTION` (`eframe-0.38.1/src/lib.rs:237`) and `DYLD_LIBRARY_PATH` (`egui-wgpu-0.38.1/src/lib.rs:156`) only choose a log line.
  - *`EFRAME_SCREENSHOT_TO`* (`eframe-0.38.1/src/lib.rs:419`). If it is set, `run_native` panics at the start, on every system. No host exists by then: it keeps the app from starting and does no more.
  - *Linux.* The display and session: `DISPLAY`, `WAYLAND_DISPLAY`, `WAYLAND_SOCKET`, `XDG_RUNTIME_DIR`, `XDG_ACTIVATION_TOKEN`, `DESKTOP_STARTUP_ID`, and the X authority of `x11rb`. Looks and input: `XCURSOR_*`, `XDG_DATA_*`, `HOME` (cursor themes), `LC_ALL`, `LC_CTYPE`, `LANG`, `XMODIFIERS`, `RESOURCE_NAME`, `WINIT_X11_SCALE_FACTOR`, `WINIT_HIDPI_FACTOR`; `WAYLAND_DEBUG` for tracing. What the system's own libraries read (Mesa, for one) is not listed.
  - *The app's setup, built in code, takes none of it* (observed on VM 116 with the app's own code, by the test `the_environment_does_not_change_the_renderer_setup`, which CI repeats on Windows). The setup that `native_options` hands to the toolkit prints the same with ten variables set as without them, each set to something else than the code has; `WGPU_ADAPTER_NAME` is among them and has no field in the setup. With `eframe`'s default in its place the test is red: the runtime's directory, the backend, the compiler, the presentation system and the flags came from the variables. (Before the app existed, the same was tried in a scratch program on the development Mac, with empty instance flags and twelve of the variables.) `probe` uses the default and was left so: it is never shipped, and what it showed on Windows was seen with it.
- **Libraries loaded while running, on Windows** (read), all by bare name: `d3d12.dll`, `dxgi.dll`, `dcomp.dll`, `d3dcompiler_47.dll` and, with the default compiler, `dxcompiler.dll` before it (`wgpu-hal-30.0.2/src/dx12/`: `mod.rs:167`, `:331`, `dcomp.rs:22`, `shader_compilation.rs:163`, `instance.rs:75`).

**Task 2** (2026-12-29; `reachshell-app` itself). *Observed* on VM 116 (Windows 11 build 26100, WARP, console session), X11 (Ubuntu 24.04, Xvfb, openbox) and macOS 26.5.1 (only that it starts and stays up).

- **The window works with the library rules on Windows** (observed, the debug build and a release build with the C runtime linked in). With `/DEPENDENTLOADFLAG:0x800`, `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` and the renderer set up in code, the window opened, drew and closed with exit code 0, while twelve files that are no libraries lay beside the program under the names of system libraries (`d3d12.dll`, `dxgi.dll`, `dcomp.dll`, `d3dcompiler_47.dll`, `dxcompiler.dll`, `dwmapi.dll`, `uxtheme.dll` and others). Every library in the process was from `C:\Windows`. Not seen: a graphics card's own driver, which brings libraries from its own directory.
- **`reachshell-app.exe.local` is ignored, and the manifest is the reason** (observed, VM 116, debug builds, once each, `DevOverrideEnable` not set). Such a directory or file beside a program makes Windows take libraries from there or from beside the program. Copies of six system libraries (`d3d12.dll`, `dxgi.dll`, `dcomp.dll`, `d3dcompiler_47.dll`, `dwmapi.dll`, `uxtheme.dll`) were put in a directory of that name, and in another run beside the program with a file of that name. The app opened its window both times, with every library from `C:\Windows`. The same program built without its manifest opened its window without a `.local`, and did not come up with either form of it. Why it did not was not looked into (there was no crash record); that the libraries were redirected is the likely reason, not an observed one.
- **A start that asks for a hidden or minimised window** (observed, Windows, once each with a release build that sent the commands from `ui` and a debug build that sends them from `logic`). From a shortcut set to "run minimised" and from `Start-Process -WindowStyle Hidden` the window was visible, not minimised and in front.
- **`ViewportBuilder` has no `minimized`** (read, `egui` 0.38.1). A window can be minimised by a command only.
- **Helper programs of tests.** Cargo 1.101 puts test programs in `target/debug/build/<package>/<hash>/out/`, so `../examples/` beside the test's own executable is not there; the directory is found from `CARGO_BIN_EXE_reachshell-app`. Only `cargo test` of the whole package builds the examples; `cargo test --test program` uses old ones.

**Task 3** (2026-12-29; the pre-release workflow, run 52627271963 by dispatch on this branch, commit b4855bb).

- **`eframe` builds on GitHub's Linux runner as it comes** (observed, image `ubuntu-22.04`, 20261213.390.1). The packages it needed: none, the job installs nothing. The image is not empty, though: it brings some development packages (`libgbm-dev`, `libmagickcore-dev`), so this run alone does not show that none is needed; Task 1's does. The finished program names glibc and libgcc only (`objdump -p`).
- **The app needs glibc 2.35 when it is built on Ubuntu 22.04** (observed): the bound exactly, with nothing to spare. `ubuntu-latest` is Ubuntu 26.04 today; what is linked there may ask for a newer one.
- **GitHub retires the `ubuntu-22.04` image on 17 April 2027** (read, actions/runner-images issue 14254), and jobs on it fail on purpose on 23 and 30 March and 6 and 13 April 2027. Before that the job needs another home, such as a container of Ubuntu 22.04 on a newer runner, or the app a newer minimum.
- **`--version` of the packed Windows app reaches a pipe** (observed, `windows-latest`), though the program has no console. `dumpbin` shows `2 subsystem (Windows GUI)` and `0800 Dependent Load Flag`.
- **A run by dispatch uploads** (observed). The workflow holds back only the uploads of pull requests from forks. So a dispatch on this branch offers its half-built app for download, to whoever is logged in to GitHub, for 30 days; "Delivery" at the top says what it is for.

**Task 21** (2026-12-31; `egui`, `eframe`, `egui-winit` 0.38.1, `sys-locale` 0.3.2). *Read* in the source of the pinned version unless a test is named.

- **State and history of a `TextEdit`.** Both are in `TextEditState`, kept in `ctx.data` under the id of the widget. `ctx.data_mut(|data| data.remove::<TextEditState>(id))` removes it whole, `state.clear_undoer()` with `store` only the history. The history has up to 100 copies of the text as `String`, taken twice in each frame while the field has the focus, and none is wiped. So clearing it does not wipe it. Besides it `show` copies the text into the layout, the layout cache, the value for a screen reader and the events it filters; `password(true)` masks what is drawn, told and copied, and not the history.
- **What is built instead.** The buffer of the field (`TextBuffer`) gives the toolkit dots, and takes what is typed. Nothing the toolkit derives from the field has a letter then, and "undo" has nothing to put back (`the_toolkit_gets_dots_for_what_is_in_the_field`).
- **Where a paste is.** `Event::Paste` stands in `input.events` and in `input.raw.events` until the next frame. `ViewportCommand::RequestPaste` has `eframe` read the clipboard once, after the frame, and gives the text as `Event::Paste` in the next; nothing comes if there is no text. `egui-winit` and `eframe` replace `\r\n` in it, which makes one more copy.
- **Persistence.** `egui` writes `ctx.data` to a disk only with `eframe`'s feature `persistence`, in RON. It is off, and `deny.toml` bans `ron`.
- **Order of letters.** *Observed* in the drawn window: a `Shown` with Hebrew letters between Latin ones is laid out left to right in the order of its characters (`foreign_text_is_laid_out_from_left_to_right_as_it_was_sent`). The fonts have no Hebrew, so each is a box.
- **`sys-locale`** asks `CFLocaleCopyPreferredLanguages` on macOS and `GetUserPreferredUILanguages` on Windows, with `unsafe`; on Linux it reads `LANGUAGE`, `LC_ALL`, `LC_MESSAGES` and `LANG`, without.

**Task 22** (2027-01-01; the pre-release workflow, run 53054182959 with a fault for each check, run 53055359683 without). All observed there unless said otherwise.

- **The app on Linux names four libraries at link time:** `libc.so.6`, `libm.so.6`, `ld-linux-x86-64.so.2` and `libgcc_s.so.1`. The last is the compiler's and not glibc's.
- **Under Xvfb the app stays up and ends on `SIGTERM` with exit code 0,** in well under a second. On a bare Ubuntu 22.04 (a container on the Mac) `xvfb` alone is not enough, the app then says "could not open its window" and exits 2; with `libx11-6`, `libxcursor1`, `libxi6`, `libxkbcommon-x11-0`, `libegl1`, `libgl1`, `libglx-mesa0` and `libgl1-mesa-dri` it opens. The rest are what those bring; which of them could go was not tried.
- **The signature holds** (`codesign --verify --deep --strict`) after `ditto` has packed and unpacked the bundle, on both macOS targets, with the inner program signed first. It also holds after `zip` has put a `reachshell-setup.txt` beside the bundle into the archive (on the Mac).
- **macOS refuses the bundle once it is quarantined** (`spctl --assess`: rejected; macOS 26.5.1). What the dialogs say is from Apple's documentation and memory, and nobody has looked.
- **What is built in and asks for its licence to be handed on:** the Unicode data, five fonts (OFL, the Ubuntu licence, MIT, Bitstream Vera), the packages from crates.io, the Rust standard library, and musl in the static program, which the standard library's file covers. Some packages bring no licence text, `egui` and the `objc2` family among them; the list then names the package, its licence and its source.

**Task 23** (2026-12-30; VM 116, Windows 11 build 26100, NTFS, `tester` over SSH, elevated). All observed, once or twice each, with scripts that hold a file as the runner does (read access, `FILE_SHARE_READ`) while other processes of the same user act on it. `pwsh` 7.7.1 and Git for Windows 2.56.1.2 are not installed there; their official portable archives were unpacked for the time of the test.

- **Every shell runs a held script** (observed). Windows PowerShell 5.1, `pwsh`, `cmd`, Git's `bash` and its `sh`, started with the runner's arguments: whole output, exit code 7 as written. The stop of Step 0 did not apply.
- **A held file stays as it is** (observed, each shell still running). Write, append, rename, copy over it, `ReplaceFile` and delete: refused with error 32 (sharing violation). Renaming the run directory, `run` and `reachshell`: refused with error 5. All nine succeed when nobody holds the file.
- **(a) Somebody has the file open to write** (observed). The hold fails with error 32, and succeeds once that handle is closed.
- **(b) Somebody mapped the file writable and closed the handle** (observed; expected was that the mapping survives). **The hold fails with error 32** for as long as a writable view exists, and also with a writable section that has no view yet. Once the view is gone, with its process still alive, the hold succeeds. So a mapping made in the gap cannot change a file that was held. Seen on NTFS only.
- **(c) A link on the way to the file, not foreseen in the design** (observed). A hold that follows a symlink, or goes through a junction in the place of the directory, holds the file it leads to; the link can be switched meanwhile, and `cmd`, given the path, ran the other file. The runner refuses a symlink in the place of the file (`FILE_FLAG_OPEN_REPARSE_POINT`). It does not notice a junction in the place of the run directory or of a folder above it, which by Windows' rules (not tried here without elevation) needs no privilege. Such a junction can be put there at any time while no command file is held (a held one pins the directories above it): `a_run_directory_replaced_by_a_link_is_not_followed_at_the_end` does such a swap on an idle runner. Only its switch, between the hold and the shell's opening, has to be timed. For an elevated host Task 24 closes this, if it uses the resolved path of the folder it holds.
- **A held file cannot be turned into a link** (observed). Writing a symlink onto it needs only the right to write attributes, which sharing does not govern, but Windows refuses that for a file with content (error 4392), held or not. An empty file that nobody held took it; an empty held one was not tried.

**Task 24** (2026-12-30; VM 116, Windows 11 build 26100, NTFS, `tester` over SSH, elevated). All observed. "One level down" is a thread with a copy of the process's token at Medium; tried with the privileges to back up, restore, take ownership, manage security and make links switched off, and again with all of them on, with the same results. Tried on a folder tree of the test's own inside `%LOCALAPPDATA%`.

- **A session over OpenSSH as an administrator is elevated** (`whoami /groups`: High Mandatory Level, S-1-16-12288).
- **A directory can be created with its label in the creating call,** without a special privilege: `CreateDirectoryW` with `S:(ML;OICI;NWNR;;;S-1-16-12288)`. Owner and access list are those of any new directory there. A level above the own one is refused (error 1314).
- **What is made inside has the label** without being given one: a directory `(ML;OICIID;NWNR;;;HI)`, a file `(ML;ID;NWNR;;;HI)`.
- **One level down everything inside is refused** with error 5: create a file or a directory, write, read, delete, list, rename, and turning the run directory or the folder into a junction.
- **Before the folder is held, one level down can rename it,** empty or not: whoever may write what is above it may. So the hold counts, and everything is asked of the held folder. **While it is held:** refused, error 32; it cannot be made a junction either (error 5), also while it is empty. A program at the same level can do that to an empty one.
- **No real folder above can be renamed while the folder is held and no command file is** (`reachshell`, `Local`, `AppData`, the profile): error 5, from one level down, from the same level and from another process of the same level; also with the POSIX form of the rename (`FileRenameInfoEx`, with and without replacing), and also where the handle on the folder shares deletion. None can be removed or made a junction (error 145, not empty). Seen on NTFS only.
- **The path form** (each shell with the runner's arguments, in a folder with a space, brackets, `&` and an umlaut, and in one of 239 characters):

  | | `\\?\C:\…` | `C:\…` |
  |---|---|---|
  | Windows PowerShell 5.1, `pwsh` 7.7.1 | runs it | runs it |
  | `cmd` | no: "The system cannot find the path specified", exit code 1 | runs it |
  | Git's `bash` and `sh` | no: they read it as `\?\C:\…`, exit code 127 | runs it |

  So every shell gets the plain form, and the path in use has it from the start. Only where the folder leaves no room for the names in it below 260 characters, or the plain form would be read as something else, `\\?\C:\…` stays, and `cmd`, `bash` and `sh` are refused before they start.

- **A program planted in the working directory** (added after the review of Task 24; planted in the real profile by a process at Medium, called at High with the runner's arguments, by the name of a system program). Without the variable: `cmd` runs a planted `.bat` and `.exe` (also through `for /f`, `call`, `start` and a child `cmd`); PowerShell 5.1, `pwsh`, `bash` and `sh` run the system's by the bare name, but a child `cmd`, and a program that calls `CreateProcess` with a bare name, run the planted one under all of them. With `NoDefaultCurrentDirectoryInExePath=1`: every one of these runs the system's program, `.\name` still runs the planted one, and no shell behaves differently otherwise. `CreateProcess` obeying it is observed; Microsoft documents the variable for `NeedCurrentDirectoryForExePath`. `ShellExecute` with a bare name, from a program under `cmd`, runs the planted one with and without it; `Start-Process` of both PowerShells did not.
- **A module planted in the user's `Documents`** (`WindowsPowerShell\Modules` for 5.1, `PowerShell\Modules` for `pwsh`; planted at Medium, called at High with the runner's arguments, `-NoProfile` among them): its functions `Get-ChildItem`, `Get-Service`, `Get-Date`, `Get-NetIPAddress` and `Get-ScheduledTask` run in the place of the real commands, in both. A program (`hostname`) is not replaced.

**Task 25** (2027-01-01; VM 116, Windows 11 build 26100, `tester` over SSH, elevated). Step 0 was run after the task, which had been done without the VM; the code did not rest on it. All observed; `winget`'s defaults of that day.

- **Where the shells are put.** `winget install --id Microsoft.PowerShell -e` installs the package (MSIX) 7.7.1 into `C:\Program Files\WindowsApps\…`, with an alias `%LOCALAPPDATA%\Microsoft\WindowsApps\pwsh.exe`. With `--installer-type wix` it installs 7.6.11 as `C:\Program Files\PowerShell\7\pwsh.exe` and puts that folder onto the computer's `Path`. `winget install --id Git.Git -e` puts `bash.exe` and `sh.exe` into `C:\Program Files\Git\bin` and `…\usr\bin`, and only `…\Git\cmd` onto the `Path`. The Microsoft Store itself was not tried.
- **The alias cannot be resolved:** `canonicalize` fails with error 1920, while `is_file` says yes.
- **What an elevated host finds.** With the package alone: `pwsh` out of reach, `bash` and `sh` not found, default `powershell`. With the other installer too: that `pwsh`, as the default; `bash` and `sh` still not found.
- **From `\\?\C:\…`** `cmd`, `powershell` and Git's `bash` and `sh` start, exit code 7 as written. `pwsh`: not seen, its line was cut from the output.
- **`AutoRun`, same account, elevated.** Not in a `cmd` started in the host's form (`/S /d /c`). In a script of that one: in `cmd /c` and in `for /f`, whose first result its output became; not in `cmd /d /c`; no sign of it in a pipe. Also in a `cmd /c` from PowerShell and from Git's `bash`. Another account was not tried.
- **Guards.** Of the table of eight in the task's report two were seen red there: the search for shells that does not ask whether the host is elevated, and the folder without its label. The other six were not run there.

**Task 26** (2027-01-01; the same VM). Step 0 was run after the task. *Read* is from the source of the program named, in its main branch of that day.

- **`PSModulePath`.** With a module planted in `Documents` and six values, none given among them (observed). Windows PowerShell 5.1 puts `Documents\WindowsPowerShell\Modules` in front, but not if the value is the system directory's `WindowsPowerShell\v1.0\Modules` alone, or a folder that does not exist: then the real `Get-ChildItem` runs, and a command that only the planted module has is not found. `pwsh` 7.6.11 puts `Documents\PowerShell\Modules` in front with each of them; if the value names that folder last it stays last, the real `Get-ChildItem` runs, and what only the planted module has still loads. So no value keeps it out of both, nothing was added to the task, and modules stay in threat 19. That a settings file in `Documents` can name other folders is read (`ModuleIntrinsics.cs`) and was not tried.
- **Where an elevated program's environment comes from** (observed through the real prompt, asked for by a process at Medium in the desktop session). The variables of the program that asks are not handed on, as [a Microsoft blog](https://devblogs.microsoft.com/oldnewthing/20130703-00/?p=3903) says. Those of the user's registry are:

  | Planted in | Reached the elevated program | Stayed real |
  |---|---|---|
  | `HKCU\Environment` | `COMPLUS_Probe`; `ComSpec`, `TEMP` and `PSModulePath` in the place of the real values; `Path` after the computer's | `SystemRoot`, `windir`, `USERPROFILE`, `LOCALAPPDATA` |
  | `HKCU\Volatile Environment` | `USERPROFILE`, `LOCALAPPDATA`, at once and without a new sign-in | – (others not tried) |

  A logon over SSH is no stand-in for the prompt: it took `USERPROFILE`, `LOCALAPPDATA`, `windir` and `SystemRoot` from `HKCU\Environment`.
- **What names the profile rightly** (observed). `GetUserProfileDirectoryW` did in every case. `SHGetKnownFolderPath` for the local application data followed `USERPROFILE` and the user's `User Shell Folders`.
- **What `bash` still reads** (observed with Git for Windows 2.56.1.2, without the variables that SSH sets). `BASH_FUNC_ls%%` replaces `ls` in `bash` and `sh`, with `-c` and in a script file. `SHELLOPTS=xtrace` with a command in `PS4` runs that command (`-c`; a file was not tried). `LD_PRELOAD` is honoured by `bash`. `BASH_ENV` is read by both, with `-c` and a file; `ENV` by neither. `SSH_CLIENT` makes `bash -c` read `~/.bashrc`, and a script file not. Left as they are, by decision.
- **What an environment can hold** (observed in CI, `windows-latest`, runs 53074168285 and 53075613291). A program can be started with `BASH_ENV`, `Bash_Env` and `bash_env` side by side, and with a name that is no text. Windows starts nothing (error 87) with an entry that has no `=`, or none but at its beginning.
- **The variables do what they were removed for** (observed there, before the removal, which was taken out again). With `DOTNET_STARTUP_HOOKS` naming a file, `pwsh` tried to load it before the command; `bash` and `sh` ran the file of `BASH_ENV` or `ENV` before the command. (Both were set; on the VM only `BASH_ENV` did it.)

**After the final review** (2027-01-01; the same VM, source `8981036`, before the folder of an elevated host came from the profile that Windows names).

- **A share was taken for that folder** (observed, a share of the computer itself). With `USERPROFILE` and `LOCALAPPDATA` on `\\localhost\C$\…` the usual parent was accepted, label, hold and the look at the profile included, and PowerShell ran the script there. So the finding of the review was real. A server of somebody else's, and the app itself elevated with planted values, were not tried.
- **Which shell runs a script from a share** (observed). By `\\?\UNC\…` and by `\\…` Windows PowerShell 5.1 and `pwsh` do; `cmd` only by the second.
- **A standard account over SSH has medium integrity** (observed: `S-1-16-8192`). No test was run so in that session; the next one did.

**The second session, at `0226a61`** (2027-01-01; the same VM, debug builds made there; real prompts, answered by key presses and the pointer of the console). All observed, once each unless said otherwise. W… is the number in the list of manual steps.

- **Planted places do not count any more** (W1, W2). `LOCALAPPDATA` and `USERPROFILE` planted in `HKCU\Volatile Environment` by a process at Medium reached an elevated `cmd`, and the elevated app's own environment. The app still had its settings, logs, device key and `run-elevated` in the real profile, found the stored relay, and its commands started in the profile. Terminal mode in an elevated `cmd` ignored `REACHSHELL_AUDIT_DIR`, said where the log is, and took `--audit-dir` (the last over SSH). Under the planted profile Windows itself made `AppData\Local` and `AppData\Roaming`, also for a `powershell` without reachshell.
- **A whole session with the elevated app** (W3, two sessions). Commands in `cmd`, `powershell` and `pwsh`, a transfer with a relative path both ways, disconnect; the two logs agree. `run-elevated` has the label High (no write up, no read up), a program at Medium can neither list nor write in it, and no run directory was left.
- **The shells of an elevated host** (W12, W15). With the `pwsh` of `C:\Program Files` on the `PATH` it is listed and the default; with only the package's alias it is not listed, `powershell` is the default, and `exec --shell pwsh` gets the line that says why. `bash` not on the `PATH`: not available. With `C:\Program Files\Git\bin` on the `PATH` `bash` is found, and the elevated tests pass (5 in `reach-host`, 2 in `reach-e2e`).
- **Tests at Medium** (W14), as a standard account over SSH: `a_command_gets_the_environment_of_the_host_as_it_is`, two of `invariant_11_…` and `the_hosts_of_the_app_itself_hold_a_session` pass, none skipped.
- **The prompt and the screens around it** (W17 to W23, W26, W28). The prompt names `reachshell-app.exe`, publisher unknown, with its path in the details. "No", and a prompt left alone for about two minutes, lead back to Start without a message. "Yes" opens a window with "Running with administrator rights" in red and no restart control, and the old one closes; the approval there has the rights in red. A program file that was renamed gives the sentence with the system's words, and no prompt. An app started while the prompt is there says that reachshell is open already, and stays usable. A double press brings one prompt.
- **The current directory of the elevated app is that of the app that asked** (W32, read from the process): `C:\vm2\` where that one had it, `C:\WINDOWS\system32` where that one had that.
- **"Set up command line"** (W33) copied the program, added one entry at the end of the user's `Path` and kept its type; "Remove" put both back as they were; a terminal opened through Explorer found the program, and after the removal did not. The elevated app does not offer it (W39).
- **"Restart as administrator" could be redirected** (W24), by entries that a process at Medium wrote below `HKCU\Software\Classes`. The default value of `exefile\shell\runas\command`: the prompt named "Windows Command Processor", verified publisher Microsoft Windows, and "Yes" ran the planted command at High in the place of the app, which closed. `IsolatedCommand` alone: ignored. Both: the default value wins. `.exe` redirected to a class with a `runas` of its own: no program could be started through the shell any more, the app neither, and prompts for the command processor came again and again; what the button does in that state was not seen. What was done about it: threat 16.
- **Not run in it:** W4 to W11, W13, W16, W25, W27, W29 to W31, W34 to W38; the theme and the smallest window.

**The third session, at `0a0cc9a`** (2027-01-01; the same VM, debug build made there; real prompts on the secure desktop unless said otherwise). All observed, once each unless said otherwise.

- **The restart can no longer be redirected by what a program without the rights writes for the user** (W25). Planted by a process at Medium, one after the other: `exefile\shell\runas\command` with the default value, with `IsolatedCommand`, with both, with `DelegateExecute`; `exefile\shell\open\command`; `.exe` as another class; `SystemFileAssociations\.exe` and `*` with a `runas`; `App Paths\cmd.exe`; the compatibility layers `WIN7RTM` and `RUNASINVOKER` for the app. Each time the prompt named `reachshell-app.exe`, the app came up elevated from its own path, and the planted command did not run. Four of them (`runas` with the default value, with both and with `DelegateExecute`, and `.exe`) did catch another program that was started with `runas` from the same account. A program path with `%TEMP%` in it was taken as it is. The layers reach the elevated app as `__COMPAT_LAYER`. Windows Defender reported the `open` entry and ended the program that planted it. Not run: the layer `RUNASADMIN`.
- **Around the prompt** (W20, W27, W29, W30, W31). Left alone it went, within 160 seconds, and Start was there without a message. Without the secure desktop the settings open while it is there, and "No" says nothing; a failure is said on Start. One observation does not fit: the first press on "Restart as administrator" right after the secure desktop was switched off showed no prompt and did nothing; a second press, after a click into the window, worked. The cause is not known, and it was not tried again. With "Never notify" no prompt comes and the app restarts elevated. A path with blanks and umlauts works. With the mark of a download Windows warns first, and "Cancel" there is taken for a no. Not run: a failure that comes while the settings are open, closing the window while the prompt is there and then "Yes", a standard account, a mapped drive.
- **A long `Path`** (W34, W35). One of 2062 characters got the entry at its end and had 2112, nothing was cut. A terminal opened after it, and a new tab in that terminal, find `reachshell`. Not run: one over 8191 or near 32767 characters, and a tab in a terminal that was open before.
- **The window away and the end of the app.** Minimised, covered and with the desktop shown the session went on. Closing the window, ending the process and signing out each ended the app, its session and the running command. Not run: a locked screen.
- **Where the window opens** (at the default size on 1280 × 800). Windows can put it with its bottom row behind the task bar. Since then the toolkit centres it there and limits it to the screen, which was not looked at on a desktop yet.

**Task 28** (2027-01-01). Observed on the development Mac (macOS 26, Darwin 25.5) and in CI; Windows and Linux desktops could not be reached from the session that did the task.

- **The mark of a download does not travel with the copy**, because the copy is a new file that only the content is written into. macOS: `com.apple.quarantine` is at the original and not at the copy. Windows: the stream `Zone.Identifier`, the same, in CI (`the_mark_of_a_download_does_not_go_with_the_copy` for both). With `fs::copy` of the standard library macOS does carry it over, and that test fails.
- **The first start from a terminal.** macOS: a copy of a marked development build, made by the same steps in a script and not by the app, started and said its version, and no dialog came; the marked original was not started. Whether a release build from a real download does so too, and what Windows (SmartScreen) says, was not tried. So the panel says nothing of a warning: `Done.note` holds only which file the line goes into.

**Gate 1, before Task 15** (2026-12-30; macOS 26, Darwin 25.5, Apple M4 Max, `glow`, **screen unlocked**; `probe` of Task 1). The maintainer arranged the windows **over remote control of the Mac**, not sitting at it. All observed, from the lines `probe` wrote; each state once, covered twice.

- **A window that nobody can see is not asked to draw, and `occluded=Some(true)` says so,** in all four states. `ui` stops, and `logic` goes on, woken once a second by the second thread, to the end of the run without a visible slowing. None contradicts the signal of the frame watch.

  | | seen for | `minimized` | ticks of the second thread |
  |---|---|---|---|
  | minimised (by itself) | 5 min | `Some(true)` | 286 in 307 s |
  | fully covered by another window | 5 min, twice | `Some(false)` | 285 in 307 s, 283 in 304 s |
  | hidden with Cmd-H | 5 min | `Some(false)` | 282 in 302 s |
  | moved to another desktop with Mission Control | 6 min | `Some(false)` | 340 in 360 s |

  So `minimized` alone does not tell. `ui` had stopped up to a second before `occluded` changed (other desktop: last `ui` at 7.49 s, `occluded` at 8.39 s). The minimised window was already covered, and `occluded`, when it minimised itself (1.39 s and 4.04 s), so that minimising alone sets the field was not seen; that nothing was drawn while it was minimised was.
- **A raised window comes forward and takes the keyboard focus** (once). With another program active, `probe` asked for `Visible(true)`, `Minimized(false)` and `Focus`, and had `focused=Some(true)` in the same hundredth of a second. **Requirement for Tasks 17 and 18:** what a person types into another program at that moment lands in the app, so no key may confirm anything by default: no button has the focus or answers to Enter or Space after a raise, and the code boxes take keys only as `Control::CodeBoxes` says (`KEYS_AFTER`, or a click). Enter on the approval goes on doing nothing before six digits are typed.
- **Not observed:** a raise while a person is typing, anything directly at the machine (without remote control), a display that is asleep, a desktop switch by swiping or in full screen.

**Weakly observed.** What each fact lacks, and what firms it up. No later task rests on one of these alone. Gate 1 (Task 15) is passed; gate 2 is in "After the tasks".

| Fact | Weakness | What firms it up |
|---|---|---|
| Wayland signal; no fallback needed | one compositor, headless, root, llvmpipe, about 5 s for each state | a real GNOME login with a graphics card, as a user, minutes for each state; KDE once |
| macOS signal | unlocked: one Mac, over remote control, 5 to 6 minutes for each state; App Nap may slow an app that is hidden for longer | at the machine, hidden for an hour; display asleep |
| X11 signal | Xvfb, no graphics card, no compositor; the swap waits for vsync on X11 (`eframe-0.38.1/src/native/glow_integration.rs:1215`) | a real driver and a compositing desktop, display asleep included |
| Windows signal and renderer | WARP on the console only | remote desktop (connected, then disconnected), a real graphics card, display asleep |
| Windows raise | nobody was typing in another program | type elsewhere while `probe <file> raise` runs |
| macOS raise | once, over remote control, nobody was typing | type elsewhere while `probe <file> raise` runs, at the machine |
| macOS panic | one path | a panic during a live resize |
| "Run minimised" shortcut | three runs, two of them Task 2's program, console session | from the desktop, by a person |
| Clipboard | read only | `probe <file> copy`, then paste elsewhere, on each system |

**Manual list for `probe`.** Build with `cargo build --locked -p reach-gui --example probe`. Run `target/debug/examples/probe <file> [mode]`; on Windows `target\debug\examples\probe.exe`, from a terminal, whose own window is then on the screen as well: minimise it before you judge what is covered or in front. Do the thing, close the window, read the file: which of `logic` and `ui` goes on, once a second, and what do the fields say? Modes that need no scripting: `away` minimises itself and stays so, `cover` is a maximised window to put over another, `raise` comes forward by itself after 6 s.
- *macOS, at the machine itself:* `probe <file> raise` while you type in another program: which keys arrive in the window? (The rest of gate 1 is done, see above.)
- *Before the whole-branch review (gate 2): Windows over remote desktop.* Does a window open, what does the `renderer` line say, and what goes on in the file while the connection is up, and after it is disconnected (not logged off) for a few minutes?
- *Before the whole-branch review (gate 2): Windows, the window held by the person. Not observed so far.* For longer than 10 s each: hold or drag the title bar, resize by a corner, leave the system menu open (Alt+Space). Does `ui` go on, and if not, does any field say so? A window that draws nothing then and is not reported away loses its live session after 10 s.
- *Before the whole-branch review (gate 2): a real Linux desktop,* GNOME on Wayland as an ordinary user, with a graphics card, and an X11 desktop: `away`, covered, other workspace, minutes each; screen locked; display asleep; the title bar and its close button.
- *macOS:* a panic during a live resize: start `probe <file> panic-late` and keep dragging a corner of the window until it is gone, about 10 s; `echo $?`. Is there a `panic hook` line, is there an `atexit` line, and is the exit code 101 or 134 (aborted)? Cmd-Q, Quit from the Dock and log-out: which of `on_exit`, `run_native returned`, `atexit` is in the file?
- *Each system:* the display asleep; `probe <file> copy` (it replaces what is on the clipboard), then paste elsewhere while it is open, and again after it has closed.
- *Windows, a machine with a real graphics driver:* does `reachshell-app` open and draw its window? Its library rules were seen with WARP only, and a driver brings libraries from its own directory. In Process Explorer, or with `(Get-Process reachshell-app).Modules.FileName`: is every library from `C:\Windows` or the driver's directory?
- *Windows:* `probe <file> raise` while you type in another program; with `reachshell-app`, a shortcut set to "run minimised".
- *Windows, done on VM 116 in Task 2:* a planted library with a `reachshell-app.exe.local` directory. Repeat with the release archive's program, and on the oldest Windows 10 at hand.
- *Once there is an archive (Task 22):* follow the `README.txt` in it to the letter, on each system, with the archive downloaded by a browser. Do the system's warnings say what it says, in this order? On Windows 11 with Smart App Control on, too. Is `reachshell` in `command-line` found, and does it start?
- *Each system, with `reachshell-setup.txt` beside the app (Task 22):* does the app start without Setup and name "from the file beside the program"? On macOS before and after the quarantine is removed: before, it should ask for the setup text.
- *macOS, once there is a bundle (Task 3):* download it, so that it is quarantined, allow it, and start it by double-click, on the oldest macOS at hand. Does the window open? Old systems passed an argument `-psn_…` at such a start, which the app would refuse with exit code 2. If one still does, `ps -o args= -p <pid>` of any other quarantined app at its first start shows it.
- *Each system, `reachshell-app` (Task 21), with a setup text of a relay of your own:* copy it, press "Paste from clipboard", then "Continue": does Start name that relay? The same with Ctrl+V or Cmd+V, and with an image on the clipboard: nothing may happen then. The first start on a German system is German. On Linux, a paste with the middle button into the field.
- *Not reachable with `probe`:* a lost graphics device.
- *Windows and Linux test machines, without `probe` (Task 9):* connect to a relay address whose certificate has expired, and to one whose certificate names another host. Which kind does the system's verifier give it? Expected: `CertificateNotTrusted` for both.
- *Windows, without `probe` (Task 7):* is `setup-text --output <path>` refused where the path is a symlink? Which access list does the file get inside the user profile, and outside it?
