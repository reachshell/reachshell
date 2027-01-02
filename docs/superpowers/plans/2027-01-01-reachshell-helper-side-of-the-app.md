# reachshell: the helper's side of the app ("Give help") Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A helper starts `reachshell-app`, enters relay, token and invite there, reads the code, and sees and ends their sessions in the window, while their agent uses the session with the command-line program as today.

**Architecture:** The app starts the session process `reachshell session-daemon` that came with it, by the code `connect` uses, which moves from `reachshell` to `reach-client`. `reach-app` gets a third part of the model (the helper's state), a seam `Helpers` beside `Hosts`, and a helper's task beside the driver that alone talks to session processes and reads the helper's audit log through a new following reader of `reach-audit`. `reach-gui` draws the new screens and gets no edge to `reach-client`.

**Tech Stack:** as milestone 3 (Rust 1.101.0, edition 2024, `tokio`, `egui`/`eframe`, `rustix`, `windows-sys`, `zeroize`, `proptest`, `egui_kittest`). No crate is new to the workspace. `reach-client` gets, with the code that moves: `libc` (Unix), tokio's `process` (Unix) and `fs` (Windows), and `Win32_System_Threading` outside its tests; `reach-app` gets the edge to `reach-client`. `reachshell` has all of these today for the same code; the change description says so. Three development dependencies of `reach-client` come with Task 4 (see "No new dependency").

**Spec:** `docs/superpowers/specs/2027-01-01-reachshell-helper-side-of-the-app-design.md` (called "the design" below), approved as a whole on 2027-01-01. Also binding: `AGENTS.md`, `GLOSSARY.md`, `docs/architecture/overview.md`, `docs/architecture/threat-model.md`, `docs/engineering/rust-guidelines.md`, `docs/engineering/testing.md`, ADRs 0006, 0012, 0013, 0015 and 0019, and the design of milestone 3, whose rules for the window hold unless the design says otherwise.

**Delivery:** one branch, `helper-side-of-the-app`, cut from `helper-ui-design` (which carries the design, ADR 0019 and this plan, with `main` at `90b5528` merged in). The order of the tasks is the plan's own and not the design's "Order of work": the entry on Start comes in Task 9, and the real drawing of the helper's screens in Task 16. In between a new screen is drawn as its title and the controls it offers, so every state can be used (C1, C24). After every task the four gates pass and the app does what it did before or more. Since the helper's screens are unfinished from Task 9 to Task 16, the branch is never merged in part. The branch reaches `main` as one pull request, by a merge commit, after the whole-branch review and the maintainer's yes. No relay is changed or updated. Marks such as (C8) name a ruling of the scan made before the build; the rule itself stands where the mark is.

**Scope:** the design and nothing more. Not in this plan: live output of a running command, a field for commands, MCP, both roles at once, an open relay, a count of wrong tokens in the relay, a check of the host's `Setup`.

## Global Constraints

- **Test first.** The failing test is written and seen to fail for the stated reason before the implementation. A bug found on the way starts with its reproducing test.
- **Red-first proof without a red commit.** Where a task says "seen red", the proof is made on a throwaway branch `proof/<topic>` that is deleted afterwards, or in the working tree before the commit. No commit on the branch of this plan fails a gate. Each task's report lists guard → test → observed failure (`docs/engineering/testing.md`).
- **The four gates** pass before a task is called done:
  ```
  cargo fmt --all --check
  cargo clippy --workspace --all-targets --locked -- -D warnings
  cargo test --workspace --locked
  cargo deny check
  ```
- **Sentences.** Every sentence a person reads in the window is a `reach_app::Text` with its English in `text/en.rs` and its German in `text/de.rs`, **character for character** as in the design's two tables (86 rows and 19 rows, all approved on 2027-01-01). No approved sentence is reworded, shortened or joined with another. A sentence that a task finds missing is written in English and German at once, used, and added to the list `docs/superpowers/plans/2027-01-01-helper-side-new-sentences.md` (one table: where, English, German, why the design's tables did not serve); the maintainer sees that list once, at the end. Text that is not the program's (names, paths, command text, output, lines of a session process, everything out of a log or a reply) reaches a screen only as `reach_text::Shown`.
- **No new dependency.** The changes to manifests are the features named under Tech Stack, the edge of the `fuzz` workspace to `reach-app` (Task 8), and three development dependencies of `reach-client` (Task 4, C13): `reach-relay` (a relay in the process; part of this workspace), `rcgen` (a certificate made by the test; maintained by the rustls project) and `tokio-rustls` (a TLS server that shows it; the rustls project too). All three are in the workspace, `reach-tunnel` uses them for the same tests, and no shipped program gets an edge. Each change is justified in the change description (purpose, why existing code does not serve, who maintains it). `Cargo.lock`, and `fuzz/Cargo.lock` where cargo changes it, are staged with the manifest that changes them. Anything else is a stop.
- **The compiler's list counts, not the file list (C1).** `Effect`, `Screen`, `Control`, `Action` and `Report` are matched without a catch-all, and `Start {…}` is written out in several places. A task owns every place the compiler names after its change, whatever its file list says, and adds no `_ =>` arm.
- **No `unsafe` outside a `platform` module**, each block with `// SAFETY:`. `reach-app`, `reach-audit`, `reach-text` and `reach-host` keep `forbid`.
- **Stop list of `AGENTS.md`.** Report BLOCKED with options, before any code, on: anything that lets the relay see or act on session content; any way for the host program to run without its visible live view and disconnect control; a new cryptographic construction; weakening or deleting an `invariant_*` test (the existing tests of invariant 5 get new inputs and lose no assertion); `unsafe` outside a `platform` module; a dependency from outside crates.io.
- **The host's side does not change** except for the two things the design lists: Start (second card, opens without a relay) and "Back to start" on `Ended`. `crates/reach-app/src/watch.rs` is not edited. No test of the live view, the frame watch or invariant 5 is changed in what it asserts.
- **Secrets.** Token, setup text and invite reach no frame, accessibility tree, log, error, `Debug`, argument or environment variable, and no test prints one. They are held in `Zeroizing` and wiped as the design's table "Secrets" says. Test data uses made-up values; no picture, report or artifact shows a real invite (`rs1.…`) or setup text (`rss1.…`).
- **The token check** is a registration as a host under a random session ID over `reach_tunnel::register`, dropped at the answer. It adds no message, changes no relay code and needs no relay update. A task that finds it needs one stops.
- **Documents change with the code, in the same task:** the task that makes a sentence of `overview.md`, `threat-model.md`, `GLOSSARY.md`, `testing.md`, a README or an ADR true writes it. ADR 0020 (a helper's session outlives the window) is written in Task 13. What is left is Task 18.
- **Security findings of the builder's check.** S1 (a planted log must not become the work view of a session) is held by `invariant_13_the_work_view_is_of_this_session_and_verified` (Task 15) and the tests of `helping/log.rs` in Task 13, whose report lists these guards with what was seen red (C25); S2 (memory bound) by `the_work_view_stays_within_its_bound_for_any_records` (Task 8) and the fuzz target (begun in Task 5, with the work view behind it from Task 8).
- **Time.** The model takes `std::time::Instant` and reads no clock. The helper's task makes every stamp as `tokio::time::Instant::now().into_std()` and turns the log's Unix milliseconds into ages itself. Tests of model and task run with time paused and start no process; tests that start real processes run in real time. Where such a test needs a limit to pass, the limit is a parameter of a `#[doc(hidden)]` variant of the function, as `reach_tunnel::register_with` has it, with an entry in the table of `testing.md`, and a plain assertion holds the real value (C10).
- **Every wait has a limit and every buffer a bound.** `reach-host` and `reach-client` do not depend on each other. `reach-gui` has no edge to `reach-client` and names no `Record`, `Reply` or `Request`.
- **Glossary words** in code, tests, commits and documents: *app*, *helper*, *host person*, *session process*, *setup text*, *invite*, *verification code*, *access token*, *work view* (never live view, monitor, history), *note*, *audit log*.
- **No reference to any employer**, in code, commits, documents or test data.
- **Commits:** Conventional Commits, one per task unless the task says otherwise, ending with a `Co-Authored-By:` trailer that names the model that did the work. Files are staged by name. Never squash-merge.
- **Shared test machines:** `cargo build -j 2`, `--test-threads=2`, one `cargo` process for each guest, no repeat loops, sources by `git fetch`. Processes are ended only by the number of one the task started; files are removed only by name and only if the task made them.

### Fixed values

| Constant | Value | Where |
|---|---|---|
| `SESSION_START_VERSION` | `1` | `reach_client::start` |
| `CODE`, `ERROR`, `OTHER_VERSION`, `NAME_IN_USE` | `"code "`, `"error "`, `"other-version"`, `"name-in-use"` | `reach_client::start` |
| `MAX_ANSWER` | 4096 bytes | `reach_client::start` (moved) |
| `START_PATIENCE` | 60 s (`CONNECT_TIMEOUT * 6`, as today) | `reach_client::start` |
| `PROJECT_RELAY` | `"wss://relay.reachshell.dev"` | `reach_app` |
| `NAME_STEM_CHARS` | 23 | `reach_app::helping` |
| `ID_CHARS`, `ID_CHARS_AGAIN` | 4, 8 | `reach_app::helping` |
| `SESSIONS_SHOWN` | 32 | `reach_app::helping` |
| `LIST_EVERY`, `STATUS_EVERY`, `LOG_EVERY` | 2 s, 1 s, 1 s | `reach_app::helping` |
| `LIST_HOLDS_PRESSES` | 1 s after its order changed | `reach_app::helping` |
| `END_ANSWERS_WITHIN` | 55 s (`IPC_REQUEST_TIMEOUT` + `IPC_DISCONNECT_TIMEOUT`) | `reach_app::helping` |
| `LOG_READ_AT_ONCE` | 16 MiB | `reach_app::helping` |
| `LOGS_LOOKED_AT`, `FIRST_LINE_READ` | 4096 files, 64 KiB | `reach_app::helping` |
| `WORK_RUNNING_FULL`, `WORK_RUNNING_KEPT` | 8, 32 (`MAX_CONCURRENT_COMMANDS`, `MAX_IPC_CONNECTIONS`) | `reach_app::view` |
| `HELPER_NAME_FILE`, its bound | `helper_name`, 4096 bytes (`MAX_SETTING_FILE_LEN`) | `reach_app::settings` |
| Time shown on `Code` | `APPROVAL_TIMEOUT` (5 min) from the arrival of the code | `reach_proto::limits` |

## Review Focus

Conditions the design implies and no test of its own names. Each has its test in the task named.

1. **Pasted text with a space or a line end around it** (copied out of a chat) in the address, token and invite fields: it is taken as the text without them, as `Setup` takes a setup text today. → Tasks 10 and 11.
2. **The computer slept, or its clock was set:** a tick after a long gap and a log whose times lie in the future. "About {time} minutes left" never shows a negative or a wrapped number and stops at 0; an age below zero is zero; nothing panics. → Tasks 11 and 12.
3. **A list that arrives in another order at every round, or with more than 32 sessions:** the list is sorted by name before it is compared, so only a real change of order holds presses for a second, and `EndSession` can always be pressed within two rounds. → Task 9.
4. **One session process that never answers** (stopped, or all its places held): the list, the state of every other session, the log of the session in view and `Cancel`/`Back` go on; at most one request besides `Wait` is open for that session. → Task 13.
5. **The shipped program is there but cannot be started, and the helper's name cannot be stored** (a directory in its place, no right to run it, a full disk): "Connect" gives the sentence for a failed connection with the system's reason as a `Shown` row and the field empty; a name that cannot be stored does not stop the session. → Tasks 7 and 13.

---

### Task 1: The detached start and the usual places move to `reach-client`

A person sees no difference. This is the move alone; Task 2 changes behaviour.

**Files:**
- Create: `crates/reach-client/src/start/mod.rs`, `crates/reach-client/src/start/platform/{mod.rs,unix.rs,windows.rs,breakaway.rs,handle_list.rs,command_line.rs}`, `crates/reach-client/src/places.rs`
- Modify: `crates/reach-client/src/lib.rs` (its comment that only the Windows module has `unsafe`), `crates/reach-client/Cargo.toml`, `crates/reachshell/src/platform/{mod.rs,unix.rs,windows.rs}` (lose `Detached`, `spawn_detached`, `keep_notes` and the three Windows files), `crates/reachshell/src/{paths.rs,cmd/connect.rs}`, `crates/reachshell/Cargo.toml`, `docs/architecture/overview.md` (Crates: what moved), `Cargo.lock`
- Test: the moved unit tests, in their new files; `crates/reach-client/src/places.rs`

**Interfaces:**
- Produces:
  ```rust
  // reach_client::start
  #[derive(Clone, Copy, Debug)]
  pub enum Withheld<'a> { Name(&'a str), Prefix(&'a str) }   // variables the child does not get; on Windows without regard to case
  pub struct Detached { pub input: …, pub output: …, /* the child */ }    // the types each system's file has today: `ChildStdin` on Unix, `tokio::fs::File` on Windows
  impl Detached { pub fn kill(&mut self) -> io::Result<()>; }           // one that has ended already is no failure
  pub fn spawn_detached(program: &Path, arguments: &[OsString], withheld: Withheld<'_>,
                        directory: Option<&Path>) -> io::Result<Detached>;   // None: the caller's directory, as today
  // reach_client::places
  pub struct Places { pub device_key: PathBuf, pub audit_dir: PathBuf, pub sockets: LocalSockets }
  pub fn usual_device_key(config_dir: &Path) -> PathBuf;             // <config>/reachshell/device_key
  pub fn usual_audit_dir(state_dir: &Path) -> PathBuf;               // <state>/reachshell/audit
  pub fn usual_sockets(config_dir: Option<&Path>) -> Result<LocalSockets, IpcError>;
      // LocalSockets::user(), on Windows with the notes beside the device key in `sessions` (today's `keep_notes`);
      // without a configuration directory: without notes, as today
  pub fn usual_places(config_dir: &Path, state_dir: &Path) -> Result<Places, IpcError>;     // the three together, for the app
  ```
- `reachshell::paths` calls the **single** function in each of its three `Source::User` branches, with what `reach_host::{config_dir, state_dir}` give, and never `usual_places` (C11): a host's audit directory must not depend on sockets or on a configuration directory. Each branch fails for the reasons it fails for today and for no other. The rules about variables and root stay there. This departs from the design's one function for both callers. `connect` passes `Withheld::Name(RELAY_TOKEN)` and `None`.

- [ ] **Step 1: Failing tests.**
  ```rust
  // start/platform/unix.rs and windows.rs
  #[tokio::test] async fn a_prefix_takes_every_variable_that_begins_with_it()
      // child prints its environment; REACHSHELL_A and REACHSHELL_RELAY_TOKEN set in the parent, Prefix("REACHSHELL_"):
      // neither arrives, PATH does. Windows: "reachshell_b" does not arrive either.
  #[tokio::test] async fn a_name_takes_that_variable_alone()
  #[tokio::test] async fn the_child_starts_in_the_directory_it_is_given()      // Some(dir): its working directory is dir
  // places.rs
  #[test] fn the_usual_places_are_those_the_command_line_program_uses()
      // usual_places(c, s): device_key == c/reachshell/device_key, audit_dir == s/reachshell/audit;
      // and both equal what usual_device_key(c) and usual_audit_dir(s) give;
      // Windows: a note left by `sockets` is in c/reachshell/sessions
  ```
- [ ] **Step 2:** Run `cargo test -p reach-client --locked -- start:: places::`. Expected: the modules do not exist.
- [ ] **Step 3:** Move the files with `git mv`, then change signatures. The moved tests keep their names and assertions.
- [ ] **Step 4:** `cargo test -p reach-client -p reachshell --locked`: pass, with no expectation in `crates/reachshell/tests/` edited. If one would have to change, **stop**: the move is not behaviour-preserving.
- [ ] **Step 5:** Gates. Commit `refactor(reach-client): the detached start and the usual places live with the helper core`.

### Task 2: One way to start a session, and the number between starter and session process

**Files:**
- Modify: `crates/reach-client/src/start/mod.rs`, `crates/reach-client/src/start/platform/{unix.rs,windows.rs,command_line.rs}` (`given`), `crates/reachshell/src/cmd/{connect.rs,daemon.rs}`, `crates/reachshell/src/cli.rs` (`DaemonArgs`), `crates/reachshell/tests/cli.rs`, `docs/architecture/overview.md` ("Session process and local IPC": who starts it, the number), `docs/architecture/threat-model.md` (row 13: the starter's answer line), `docs/engineering/testing.md` (the entry point `start_session_with`)
- Test: `crates/reach-client/tests/start.rs` (new; its stand-in child is a small test program of the crate), `crates/reachshell/tests/cli.rs`

**Interfaces:**
- Consumes: Task 1.
- Produces:
  ```rust
  pub fn spawn_detached(program: &Path, arguments: &[OsString], withheld: Withheld<'_>,
                        given: &[(OsString, OsString)], directory: Option<&Path>) -> io::Result<Detached>;
      // Task 1's function with `given` (C8). What is withheld is taken out first, then `given` is added, so a given
      // REACHSHELL_ variable survives the prefix. On Windows that is in `command_line::environment`.
  pub const SESSION_START_VERSION: u32 = 1;
  pub const CODE: &str = "code ";  pub const ERROR: &str = "error ";
  pub const OTHER_VERSION: &str = "other-version";  pub const NAME_IN_USE: &str = "name-in-use";
  pub fn default_name(session: &SessionId) -> String;            // "host-" and the first 4 characters, as connect has it
  pub struct StartRequest<'a> {
      pub program: &'a Path, pub name: &'a str, pub label: &'a str,
      pub withheld: Withheld<'a>, pub directory: Option<&'a Path>,
      pub given: &'a [(OsString, OsString)],                     // variables added for the child; empty outside tests
  }
  #[derive(Debug)] pub enum StartError {
      Program(io::Error),          // could not be started, or cannot be heard
      OtherVersion,                // the line `other-version`: the invite was not read
      NameInUse,                   // the line `name-in-use`: nothing was dialled
      Told(String),                // `error <text>`, one line, as the session process wrote it
      Silent,                      // ended without a line
      Late { ended: io::Result<()> },   // no line within START_PATIENCE; the child was told to end
  }
  pub struct Started { pub code: VerificationCode, pub in_place_of_note: Option<(PathBuf, io::Error)> }
  pub async fn start_session(request: &StartRequest<'_>, invite: &Zeroizing<String>,
                             sockets: &LocalSockets) -> Result<Started, StartError>;
      // validate_name; clear_old_notes(ENDED_NOTE_MAX_AGE); in_place_of_note; spawn with the arguments
      // `session-daemon --name=… --label=… --start-version=<SESSION_START_VERSION>`; the invite on standard input;
      // one line of at most MAX_ANSWER bytes. Dropping the future before it answers ends the child.
      // On Unix the exit status of a child that ended is collected, here or by a task this function leaves behind.
  #[doc(hidden)] pub async fn start_session_with(request: &StartRequest<'_>, invite: &Zeroizing<String>,
                             sockets: &LocalSockets, patience: Duration) -> Result<Started, StartError>;
      // the same with another patience, for the test (C10); start_session calls it with START_PATIENCE
  ```
- `session-daemon` takes `--start-version <u32>` (optional for `clap`, so that a missing one is answered and not a usage error). Absent or another number: it prints `other-version`, exits with `EXIT_REACHSHELL_ERROR`, and has read nothing from standard input. `DaemonError::Ipc(IpcError::NameInUse)` is answered with the line `name-in-use` instead of `error …`.
- `connect` becomes: read arguments, `Invite::decode`, `start_session`, print. It prints for `NameInUse` the text of `IpcError::NameInUse` as today, for every other case what it prints today, and for `OtherVersion` the one new line of the terminal (English, not a `Text`; goes on the list of new sentences): `the session process is from another version of reachshell; unpack the whole download again. This attempt did not use the invite.`
- **Accepted (C12):** the complaint about a directory in the place of a note ("no note can say why this session ends") comes with `Started`, so `connect` prints it only when the start succeeded. Today it comes before the start, also when that fails. Without a session no note is needed. The existing test covers the success and stays.
- **Threat row 13 (C34)** gets the answer line: at most 4096 bytes, one line, compared with fixed words, and the rest shown only as cleaned text. It gets no fuzz target for that reason, and the row says so.

- [ ] **Step 1: Failing tests.**
  ```rust
  // reach-client/tests/start.rs, against a stand-in child
  #[tokio::test] async fn a_child_that_says_its_code_gives_the_code()
  #[tokio::test] async fn a_child_that_says_nothing_and_ends_is_silent()                  // StartError::Silent
  #[tokio::test] async fn a_child_that_says_too_much_is_not_believed()                    // 5000 bytes without a line end: Silent, and at most MAX_ANSWER were read
  #[tokio::test] async fn a_child_that_never_answers_is_ended_when_the_patience_is_over()   // real time, start_session_with and a short patience: Late; the child is gone
  #[test] fn the_patience_is_a_minute()                                                   // START_PATIENCE == 60 s
  #[tokio::test] async fn what_is_given_arrives_although_its_prefix_is_withheld()         // Prefix("REACHSHELL_") and a given REACHSHELL_A: the child has the given value, not the parent's
  #[tokio::test] async fn the_line_other_version_says_so()  #[tokio::test] async fn the_line_name_in_use_says_so()
  #[tokio::test] async fn a_start_that_is_dropped_ends_its_child()
  #[tokio::test] async fn the_child_gets_the_number_the_name_and_the_label_and_the_invite_on_its_input_alone()
      // the invite is in no argument and in no variable of the child
  #[cfg(unix)] #[tokio::test] async fn a_child_that_ended_leaves_no_zombie()              // its PID is gone from the process table within 5 s
  // reachshell/tests/cli.rs
  #[test] fn session_daemon_without_a_number_reads_no_invite()      // standard input is a pipe that is never written; it answers `other-version` and ends
  #[test] fn session_daemon_with_another_number_reads_no_invite()
  #[test] fn connect_says_what_it_said_when_the_name_is_in_use()    // the existing expectation, unchanged
  ```
- [ ] **Step 2:** Run. Expected: `start_session` not found; the two `session_daemon_*` tests hang up to their limit or fail on the usage error.
- [ ] **Step 3:** Implement. Guard seen red: compare the number after reading the invite → `session_daemon_with_another_number_reads_no_invite` fails.
- [ ] **Step 4:** `cargo test -p reach-client -p reachshell --locked`: pass; every other expectation of `crates/reachshell/tests/` unedited. `invariant_7_no_role_writes_a_library_log` starts `session-daemon` itself and gets `--start-version=1` as an argument (C9): a new input, no assertion changes, and no stop under `AGENTS.md`. The number does not become optional for its sake.
- [ ] **Step 5:** Gates. Commit `feat(reach-client): one way to start a session, with a number both sides compare`.

### Task 3: Why a session ended, a note that stays, and three requests with fixed bytes

**Files:**
- Create: `crates/reach-client/src/ended.rs`
- Modify: `crates/reach-client/src/{lib.rs,session.rs,ssh.rs}` (the lines become the constants; no line changes), `crates/reach-client/src/daemon.rs` (`DaemonError::Stopped` repeats "the session process was told to stop"), `crates/reach-client/src/ipc/note.rs`, `crates/reach-client/src/ipc/frame.rs` (tests only), `GLOSSARY.md` (*Note*: "The command-line program shows it once; the app shows it and leaves it")
- Test: in those files

**Interfaces:**
- Produces:
  ```rust
  #[derive(Clone, Copy, PartialEq, Eq, Debug)]
  pub enum Ended { ByHost, ConnectionLost, Here, LogNotWritten, NotApproved, Unknown }
  pub fn ended_of(line: &str) -> Ended;       // a line of the log's SessionClosed, of Phase, or of ConnectError; Unknown for any other
  impl LocalSockets { pub fn read_note(&self, name: &str) -> Option<(ErrorKind, String)>; }   // as take_note, and the note stays
  ```
  Mapping (the lines as they are in the source today): `"host disconnected"`, `"the host ended the session"` → `ByHost`; `"connection lost"`, `ConnectError::Lost` → `ConnectionLost`; `"helper disconnected"`, `"the session was disconnected"`, `"the session process was told to stop"` → `Here`; `"the audit log could not be written"`, the prefix of `ConnectError::AuditLog` → `LogNotWritten`; `ConnectError::Refused` and the sign-in line → `NotApproved`.

- [ ] **Step 1: Failing tests.**
  ```rust
  #[test] fn every_end_line_of_the_three_sets_has_its_meaning()
      // built from Phase::{disconnected, stopped, host_ended, lost, not_recorded, not_approved(each ConnectError)},
      // the three reasons `ActiveSession::disconnect` writes, and each ConnectError's text: none is Unknown but those the table leaves so
  #[test] fn the_daemons_line_for_a_stop_is_the_constant()        // beside DaemonError: Stopped's text equals it, and ended_of gives Here (C30)
  #[test] fn a_line_nobody_wrote_is_unknown()                     // "", "HOST DISCONNECTED", "host disconnected\n", 4 KiB of text
  #[test] fn reading_a_note_leaves_it()                           // read_note twice gives it twice; take_note afterwards still finds it
  #[test] fn read_note_reads_what_take_note_reads_and_no_more()   // a link, a directory, a file that is too long or another user's: None, as for take_note
  #[test] fn the_bytes_of_status_wait_and_disconnect_are_fixed()
      // frame::encode(&Request::Status) etc. equal three byte literals written out in the test;
      // decode_reply of the literal replies `status`, `approved`, `error`, `done` gives the values
  ```
- [ ] **Step 2:** Run. Expected: `ended_of` not found.
- [ ] **Step 3:** Implement. Guard seen red: change one constant's text → `every_end_line_…` fails for that line.
- [ ] **Step 4:** Gates. Commit `feat(reach-client): the reasons a session ends by one function, and a note that can be read and left`.

### Task 4: Asking a relay whether it lets this address and token in

**Files:**
- Create: `crates/reach-client/src/check.rs`
- Modify: `crates/reach-client/Cargo.toml` (development dependencies `reach-relay`, `rcgen`, `tokio-rustls`, all from the workspace; C13), `Cargo.lock`, `crates/reach-client/src/lib.rs` (`pub use check::{Checked, check_relay}`, `pub use reach_tunnel::Trouble`), `docs/architecture/overview.md` (the one connection the app makes outside a session; the paragraph on tests that cross the lines: those of `reach-client` run a `reach-relay`), `docs/architecture/threat-model.md` (rows 17 and 32)
- Test: `crates/reach-client/tests/check.rs` (a relay in the process and a TLS server with a certificate of the test, as the tests of `reach-tunnel` have them; `tests/client.rs` has neither)

**Interfaces:**
- Produces:
  ```rust
  #[derive(Clone, Copy, PartialEq, Eq, Debug)]
  pub enum Checked { Registered, Unauthorized, CertificateNotTrusted, NotARelay, NotAsked(Trouble) }
  pub async fn check_relay(setup: &RelaySetup) -> Checked;
      // reach_tunnel::register(relay, token, a SessionId from the system's randomness); the Registered is dropped at once.
      // Over within CONNECT_TIMEOUT. Makes no invite, key or Host. TunnelError::Unauthorized → Unauthorized;
      // trouble() CertificateNotTrusted / NotARelay → those; everything else, a failure of randomness included → NotAsked(trouble)
  ```

- [ ] **Step 1: Failing tests** (names from the design).
  ```rust
  #[tokio::test] async fn the_check_tells_a_wrong_token_from_a_right_one()         // right, wrong, none at a relay that wants one; none at an open relay
  #[tokio::test] async fn the_check_leaves_nothing_at_the_relay()                  // RelayCore::usage() is {0, 0, 0} within a second of the answer
  #[tokio::test(start_paused = true)] async fn the_check_is_over_within_its_limit()   // a server that accepts and says nothing: NotAsked(NoAnswer), and no more than CONNECT_TIMEOUT has passed on the paused clock, which also jumps while a socket is waited for
  #[tokio::test] async fn the_check_sends_no_token_to_a_certificate_that_is_not_trusted()
      // a TLS server with a certificate of the test: CertificateNotTrusted, and the server saw no request line
  #[tokio::test] async fn something_that_answers_but_not_as_a_relay_is_told_apart()   // a plain HTTP 200: NotARelay
  #[tokio::test] async fn two_checks_use_two_session_ids()
  ```
- [ ] **Step 2:** Run. Expected: `check_relay` not found.
- [ ] **Step 3:** Implement. No file of `reach-relay` or `reach-tunnel` changes; if a test cannot pass without one, **stop**.
- [ ] **Step 4:** Gates. Commit `feat(reach-client): a relay is asked whether it lets an address and token in`.

### Task 5: A reader that follows an audit log while it is written

**Files:**
- Create: `crates/reach-audit/src/follow.rs`
- Modify: `crates/reach-audit/src/{lib.rs,verify.rs}` (one function for a line, used by both), `crates/reach-audit/src/platform/*` (the open), `fuzz/fuzz_targets/audit_log.rs`, `fuzz/seeds/audit_log/`, `docs/engineering/testing.md` (fuzz row), `docs/architecture/threat-model.md` (row 13: the following reader)
- Test: `crates/reach-audit/src/follow.rs`, `crates/reach-audit/tests/follow.rs` (property)

**Interfaces:**
- Produces:
  ```rust
  #[derive(Debug, thiserror::Error)] pub enum FollowError {
      #[error(transparent)] Audit(#[from] AuditError),          // Malformed / BrokenChain with the line, Io
      #[error("the audit log became shorter")] Shrank,
      #[error("audit log line {line} opens the session a second time")] OpenedTwice { line: usize },
  }
  pub struct Follower { /* chain, line count, the unfinished line (at most MAX_LINE_LEN + 1 bytes) */ }
  impl Follower {
      pub fn new() -> Self;
      pub fn push(&mut self, bytes: &[u8], out: &mut Vec<(u64, Record)>) -> Result<(), FollowError>;
          // any split of the file; a last line without its end is kept and is no error;
          // after an error every later call returns an error and `out` gets nothing
      pub fn lines(&self) -> usize;  pub fn closed(&self) -> bool;     // the last whole line was SessionClosed
  }
  pub struct Following { /* the open file, how far it was read, a Follower */ }
  impl Following {
      pub fn open(path: &Path) -> io::Result<Self>;       // no link followed, a regular file, on Unix this user's own; on Windows others may write
      pub fn read_more(&mut self, at_most: usize, out: &mut Vec<(u64, Record)>) -> Result<bool, FollowError>;
          // true: the end of the file was reached. A length below what was read is Shrank.
  }
  ```
- `verify_reader` keeps its signature and results, also for a second opening, which it goes on accepting (C6): refusing it would change `audit verify`; it and `Follower` call one private `fn line(bytes: &[u8], number: usize, last_hash: &mut [u8; 32]) -> Result<(u64, Record), AuditError>`.

- [ ] **Step 1: Failing tests.**
  ```rust
  #[test] fn a_last_line_without_its_end_waits()                   // no record, no error; its end in the next push gives it
  #[test] fn a_broken_chain_ends_reading_for_good()                // BrokenChain{line: 3}; two records out; a later good push is an error
  #[test] fn a_line_that_is_too_long_is_malformed_before_it_is_kept()   // MAX_LINE_LEN + 2 bytes without end: Malformed, and no more than MAX_LINE_LEN + 1 held
  #[test] fn a_second_opening_is_an_error()                        // OpenedTwice{line}
  #[test] fn a_file_that_shrank_is_an_error()                      // Following over a file cut after it was read: Shrank
  #[test] fn a_link_is_not_followed_and_a_directory_is_not_opened()
  #[cfg(windows)] #[test] fn the_log_can_be_followed_while_its_writer_has_it_open()   // AuditWriter appends after Following::open
  // tests/follow.rs
  proptest! { fn any_pieces_of_a_log_give_what_verify_reader_gives(log in logs(), cuts in cuts())
      // good and damaged logs: the records before the first error equal verify_reader's, and an error comes for exactly the logs it refuses
      // with three exceptions (C6), named in the property and in the fuzz target:
      //   the end of the last line is missing: verify_reader refuses, the follower waits;
      //   the log is empty: verify_reader says AuditError::Empty, the follower waits;
      //   a second SessionOpened in a good chain: verify_reader accepts, the follower says OpenedTwice,
      //   and the records before it are equal }
  ```
- [ ] **Step 2:** Run. Expected: `Follower` not found.
- [ ] **Step 3:** Implement. Guard seen red: skip the chain comparison in `line` → `a_broken_chain_ends_reading_for_good` and the existing tests of `verify` fail.
- [ ] **Step 4:** Fuzz target `audit_log`: the first bytes choose where the input is cut; the pieces go through `Follower`; it asserts what the property asserts, with the same three exceptions. Task 8 adds the work view behind it. Seeds: one with a second opening, which verifies. No log cut in the middle of a line (C7): `the_seeds_of_the_fuzz_target_are_valid_logs` verifies every seed and is not changed, and the target cuts valid logs itself, by its first bytes.
- [ ] **Step 5:** Gates; `cargo +nightly fuzz run audit_log -- -max_total_time=60` without a finding. Commit `feat(reach-audit): a reader that follows a log while it is written`.

### Task 6: The sentences, in both languages

**Files:**
- Modify: `crates/reach-app/src/text.rs`, `crates/reach-app/src/text/{en.rs,de.rs}`
- Test: `crates/reach-app/src/text.rs`

**Interfaces:**
- Produces: one `Text` for each of the 105 rows of the design's two tables, named by where it stands (for instance `GiveHelp`, `GiveHelpAbout`, `GiveHelpElevated`, `NoRelayYet`, `SessionsHeading`, `SessionWaits`, `SessionConnected`, `SessionSilent`, `SessionElevated`, `SessionBeingEnded`, `ShowSession`, `MoreSessions`, `YourRelay`, … `ForAgent`, `ForAgentRuntimeDir`, `BackToStart`). The names are the builder's; later tasks refer to a sentence by its English. `{n}`, `{time}`, `{size}` are filled by `fill` as today; `{name}`, `{program}` and `{directory}` are filled only by `agent_sentence` (Task 7) and by the bar of `Work`, whose value is a checked session name.
- Sentences that exist and are used unchanged are not added again (the design lists them above its table).

- [ ] **Step 1: Failing test.**
  ```rust
  #[test] fn every_approved_sentence_of_the_helpers_side_is_there_word_for_word()
      // include_str! of the design; every row of the two tables under "## Sentences" (`| where | English | German |`):
      // some Text has exactly that English in Language::En and exactly that German in Language::De.
      // Asserts also that the tables have 86 + 19 rows, so that a table that moved is noticed.
  ```
  The existing tests, that every `Text` has both languages with the same names in braces, keep passing. No test says that no two sentences are equal, and none is added (C29): the 105 rows were compared before the build, and none equals another or an existing sentence.
- [ ] **Step 2:** Run. Expected: fails at the first row, "Give help".
- [ ] **Step 3:** Add the sentences. Where an existing `Text` already has the very words of a row (for instance "Connect" if there is one), the row uses it and the test finds it.
- [ ] **Step 4:** Gates. Commit `feat(reach-app): the sentences of the helper's side`.

### Task 7: Names, the sentence for the agent, and the helper's name on disk

Pure functions and one file. No screen yet.

**Files:**
- Create: `crates/reach-app/src/helping/{mod.rs,name.rs,sentence.rs}`
- Modify: `crates/reach-app/src/lib.rs` (`pub const PROJECT_RELAY`), `crates/reach-app/src/{settings.rs,value.rs}`, `crates/reach-app/Cargo.toml` (the edge to `reach-client`, with its comment), `Cargo.lock`, `crates/reach-host/src/{ssh.rs,lib.rs}`, `crates/reach-app/tests/settings.rs`, `docs/architecture/overview.md` (Crates: the new edge; Files: `helper_name`), `docs/architecture/threat-model.md` (rows 8, 10 and 13: the two name fields, the file), `docs/adr/0019-*.md` is not edited
- Test: in those files

**Interfaces:**
- Produces:
  ```rust
  pub const PROJECT_RELAY: &str = "wss://relay.reachshell.dev";
  // helping/name.rs
  #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
  pub struct SessionName { /* [u8; MAX_SESSION_NAME_LEN] and a length */ }       // Copy, so that a Control can carry it
  impl SessionName { pub fn parse(name: &str) -> Option<Self>;  pub fn as_str(&self) -> &str; }   // validate_name's rule
  pub(crate) fn stem(typed: &str) -> String;                   // the design's rule; at most NAME_STEM_CHARS; may be empty
  pub(crate) fn session_name(typed: &str, session_id: &str, id_chars: usize) -> SessionName;
      // stem, or "host" if it is empty, then '-' and the first id_chars (4 or 8) characters of the ID
  pub(crate) fn name_to_come(typed: &str) -> String;           // the same with "…" in place of the ID's characters, for the line under the field
  pub(crate) fn own_label(typed: &str) -> Option<String>;      // reach_host::cleaned_label; None: nothing is left, the field counts as empty
  // helping/sentence.rs
  #[derive(Clone, Debug, PartialEq, Eq)] pub struct NoSentence;      // exported by lib.rs: a public screen of Task 12 holds it (C17)
  pub(crate) fn agent_sentence(language: Language, name: SessionName, program: &Path,
                               runtime_dir: Option<&Path>) -> Result<String, NoSentence>;
      // runtime_dir is Some on macOS and Linux only; a path that does not fit a sentence: NoSentence
  pub(crate) fn fits_a_sentence(path: &Path) -> bool;
      // UTF-8, and no ", ', `, $, line end, on Unix no backslash, nothing that shown_line would change
  // settings.rs
  impl Store { pub fn helper_name(&self) -> Option<String>;                   // one line, up to 4096 bytes, no link, on Unix this user's and closed to others
               pub fn set_helper_name(&self, name: Option<&str>) -> io::Result<()>; }   // as set_language; None removes the file
  // reach-host
  pub fn cleaned_label(user: &str) -> Option<String>;          // the words that are left, or None
  // value.rs
  Value::Session(SessionName)                                  // the one name a sentence takes: "Connected · session {name}"
  ```
  **Ruling:** the design says `sanitise_label` is "made public and not changed". It returns `UNKNOWN_LABEL` when nothing is left, which the app could not tell from a person who typed that word. So its rule becomes `cleaned_label`, and `sanitise_label` stays crate-private as `cleaned_label(user).unwrap_or(UNKNOWN_LABEL)`: the host's behaviour and its tests do not change. The comparison of the two is a test in `reach-host/src/ssh.rs`, since `reach-app` cannot reach `sanitise_label`; `reach-app` tests `own_label` against fixed examples, and Task 15 holds the whole way to the approval (C15).

- [ ] **Step 1: Failing tests.**
  ```rust
  #[test] fn a_name_is_made_of_what_was_typed()
      // ("Jörg M.", "3fa9c1d2…", 4) → "joerg-m-3fa9"; ("", …) and ("山田", …) and ("---", …) → "host-3fa9";
      // "Straße  ÄÖÜ" → "strasse-aeoeue-3fa9"; 40 letters → 23 + '-' + 4; with 8 characters at most 32 in all
  proptest! { fn whatever_is_typed_gives_a_name_the_session_process_accepts(typed in any::<String>(), id in ids(), eight in any::<bool>())
      // reach_client::ipc::validate_name(session_name(..).as_str()) is Ok, and it ends in '-' and the ID's characters }
  #[test] fn the_line_under_the_field_shows_the_name_to_come()     // "Jörg M." → "joerg-m-…"
  #[test] fn the_own_name_is_what_the_host_will_show()             // fixed examples for own_label: spaces joined, invisible characters gone, cut at MAX_LABEL_CHARS; "unknown" → Some("unknown"); "🙂" and "" → None
  // reach-host/src/ssh.rs
  #[test] fn a_cleaned_label_is_what_the_approval_shows()         // a table of cases (reach-host has no proptest, and gets none)
      // cleaned_label(x) == Some(y): sanitise_label(x) == y; None: sanitise_label(x) == UNKNOWN_LABEL
  #[test] fn the_sentence_names_the_program_and_the_session()      // English and German equal the table's row with {name} and {program} replaced
  #[test] fn the_second_sentence_is_there_with_a_runtime_directory_and_not_without()
  #[test] fn a_path_with_a_character_a_shell_acts_on_gives_no_sentence()
      // one path for each of " ' ` $ \n \r, a backslash on Unix, U+202E, a path that is not UTF-8; the program's and the directory's
  #[test] fn a_windows_path_with_backslashes_gives_a_sentence()    // cfg(windows)
  // tests/settings.rs (life of the setting)
  #[test] fn the_helpers_name_is_there_after_a_restart_and_gone_after_it_was_emptied()
  #[test] fn a_helpers_name_that_is_a_link_or_open_to_others_counts_as_none()     // Unix
  #[test] fn a_helpers_name_that_cannot_be_stored_is_an_error_and_nothing_else_changes()   // Review Focus 5: the directory is a file
  ```
- [ ] **Step 2:** Run. Expected: the module `helping` does not exist.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Gates. Commit `feat(reach-app): session names, the sentence for the agent and the helper's name`.

### Task 8: The view takes records as well as host events, with a bound for what runs

**Files:**
- Modify: `crates/reach-app/src/view.rs` (if it passes 3,500 lines, its input type and the bound go to `crates/reach-app/src/view/input.rs`), `crates/reach-app/src/model.rs` (the one call site), `crates/reach-app/src/lib.rs` (the entry point for tests), `crates/reach-audit/src/{record.rs,lib.rs}` (`kept_output`), `fuzz/fuzz_targets/audit_log.rs`, `fuzz/Cargo.toml` (the edge to `reach-app`), `fuzz/Cargo.lock`, `docs/architecture/threat-model.md` (row 16: the bound on running entries, and the lengths at which a log stops), `docs/engineering/testing.md` (the entry point)
- Test: `crates/reach-app/src/view.rs`, `crates/reach-app/tests/model_properties.rs`

**Interfaces:**
- Consumes: Task 6 (the rows' sentences).
- Produces:
  ```rust
  // reach-audit, which has the decoder; reach-app gets no dependency for it (C36)
  pub fn kept_output(kept: &str) -> Option<Vec<u8>>;     // the bytes of a record's `stdout` or `stderr`; None if it is not base64 or is more than AUDIT_OUTPUT_CAP
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub(crate) enum Side { Host, Helper }
  pub(crate) enum ViewInput<'a> {                                   // private to reach-app; not a HostEvent, which the frame watch goes by
      CommandStarted { seq: u64, shell: Shell, text: &'a str, at: Instant },    // reach_proto::exec::Shell, a closed set (C5)
      Output { seq: u64, stderr: bool, bytes: Cow<'a, [u8]> },      // host: as it comes; helper: both streams at the end, stdout first
      CommandFinished { seq: u64, exit: Exit, cut: bool, at: Instant },        // cut: the log's mark that it does not have all the output
      TransferStarted { seq: u64, to_host: bool, path: &'a str, at: Instant },
      TransferFinished { seq: u64, result: &'a TransferResult, size: u64, at: Instant },
      InfoSent { at: Instant },
      /* and what HostEvent has besides, for Side::Host */
  }
  impl View { pub(crate) fn new(notes: &[Note], side: Side, now: Instant) -> Self;
              pub(crate) fn take(&mut self, input: &ViewInput<'_>);                // `event` becomes: turn the HostEvent into inputs, take each
              pub(crate) fn not_kept(&self) -> u64; }                              // running entries beyond WORK_RUNNING_KEPT
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub(crate) struct NotOfASession;
  pub(crate) fn inputs_of<'a>(record: &'a Record, age: impl Fn(u64) -> Instant, out: &mut Vec<ViewInput<'a>>)
      -> Result<(), NotOfASession>;
      // one log record → inputs. NotOfASession, and nothing in `out`, for a record that no session process writes:
      // a command text over MAX_COMMAND_LEN, a path over MAX_TRANSFER_PATH_LEN, a shell that `Shell::from_str` does not know,
      // output for which `reach_audit::kept_output` gives None (C36).
      // The log stops there for good, as where a line does not verify (Tasks 12 and 13)
  #[doc(hidden)] pub fn work_view_keeps(records: &[(u64, Record)]) -> usize;
      // the one entry point for tests/model_properties.rs and the fuzz target (C3): takes the records into a View of
      // Side::Helper up to the first NotOfASession and gives the largest kept_bytes() on the way. The types stay pub(crate)
  pub(crate) const WORK_RUNNING_FULL: usize = 8;   pub(crate) const WORK_RUNNING_KEPT: usize = 32;
  const _: () = assert!(WORK_RUNNING_FULL * MOST_OF_ONE + (WORK_RUNNING_KEPT - WORK_RUNNING_FULL) * MOST_OF_A_SHORT_ONE <= VIEW_KEPT_BYTES);
  ```
- `Side::Helper` rules (design, "What is shown"): the 9th to the 32nd running entry keep number, shell and the first row of their text, followed by "The rest of this command is not shown, because many run at once."; beyond 32 nothing is kept but a count, shown as "Not shown, because too many ran at once: {n}. They are in the log."; the end of an entry that was not kept is ignored; "Error output" stands above the second stream; a `cut` end adds "The log does not have all of this output."; a running command says "Output appears when a command has ended." **Security (C4):** the constant assertion counts a text of `MAX_COMMAND_LEN` at most, but the log reader bounds only the line (`MAX_LINE_LEN`, 8 MiB), and one byte of text can cost 7 kept bytes. So the two lengths are checked in `inputs_of`, before anything is kept; without that a forged log with a good chain goes over the 96 MiB with four running entries. `Side::Host` behaves as today: its assertion `MAX_CONCURRENT_COMMANDS * MOST_OF_ONE <= VIEW_KEPT_BYTES` and every existing test stay as they are.

- [ ] **Step 1: Failing tests.**
  ```rust
  #[test] fn a_log_record_becomes_the_rows_of_the_table()           // one test for each record kind, against the design's table "What is shown"
  #[test] fn the_ninth_running_command_keeps_one_row_and_says_so()
  #[test] fn beyond_thirty_two_running_commands_are_counted_and_their_ends_ignored()
  #[test] fn a_short_entry_that_ends_shows_its_end_and_no_more_of_its_text()
  #[test] fn error_output_stands_under_its_heading_after_standard_output()
  #[test] fn everything_out_of_a_log_is_shown_text()                // command text with U+202E and an escape sequence: the row has neither
  #[test] fn a_record_no_session_process_writes_gives_no_input()    // a text of MAX_COMMAND_LEN + 1 bytes, a path of MAX_TRANSFER_PATH_LEN + 1, the shell "fish2": NotOfASession, `out` empty; at exactly the two lengths: Ok
  #[test] fn output_that_does_not_decode_or_is_too_long_gives_no_input()     // "%%%", and AUDIT_OUTPUT_CAP + 1 bytes, in either stream: NotOfASession, `out` empty; at exactly the cap: Ok
  // reach-audit/src/record.rs
  #[test] fn kept_output_gives_what_the_digest_kept()               // OutputDigest::finish and back: empty, some bytes, more than the cap; not base64: None
  // tests/model_properties.rs, through work_view_keeps — S2
  proptest! { fn the_work_view_stays_within_its_bound_for_any_records(records in any_records())
      // starts without ends, ends without starts, repeated numbers, texts and paths up to MAX_LINE_LEN,
      // some of carriage returns alone (the dearest byte): work_view_keeps(records) <= VIEW_KEPT_BYTES }
  ```
- [ ] **Step 2:** Run. Expected: `Side` not found.
- [ ] **Step 3:** Implement. Guards seen red: keep every running entry in full → the property fails, at the latest with fifteen starts of 1 MiB of carriage returns each (text that costs the full 7 bytes for a byte); leave out the check of the lengths → it fails with four starts of 4 MiB of carriage returns.
- [ ] **Step 4:** `cargo test -p reach-app --locked`: pass, with no existing test of `view.rs` edited in what it asserts.
- [ ] **Step 5:** The fuzz target hands what `Follower` gives to `work_view_keeps` and asserts the bound. `cargo +nightly fuzz run audit_log -- -max_total_time=60` without a finding. Gates. Commit `feat(reach-app): the view takes log records, and bounds what a log can make it keep`.

### Task 9: Start is the first screen, with "Give help", the list, and "Back to start"

The host's side changes here, in the two ways the design allows. The helper's actions lead nowhere yet but to Start.

**Files:**
- Create: `crates/reach-app/src/helping/{seam.rs,state.rs}`, `crates/reach-app/src/model/helper_tests.rs`
- Modify: `crates/reach-app/src/{model.rs,screen.rs,lib.rs}`, `crates/reach-app/src/model/setup_tests.rs`, `crates/reach-app/tests/model_properties.rs`, `crates/reach-gui/src/draw/{start.rs,ended.rs,mod.rs}` every other place the compiler names (C1): `crates/reach-app/src/driver.rs` (`Driver::report`, `carry_out`), `crates/reach-gui/src/{app.rs,window.rs,lib.rs}`, and each `Start {…}` in `crates/reach-gui/src/lib.rs`, `crates/reach-gui/tests/support/scripted.rs`, `crates/reach-e2e/src/window.rs` and the tests of `reach-app`; the tests of `app`, `settings` and `draw` that expect Setup first (none is an `invariant_*` test), `docs/architecture/overview.md` ("The app": Start first, the second card, "Back to start"), `docs/architecture/threat-model.md` (row 28; the test of invariant 5 for the last screen), `docs/adr/0012-*.md` and `0013-*.md` (a pointer each)
- Test: `model/helper_tests.rs`, `tests/model_properties.rs`, `crates/reach-gui/src/draw/tests/`

**Interfaces:**
- Consumes: Tasks 6 and 7.
- Produces (the seam's types; its functions come in Task 13):
  ```rust
  // helping/seam.rs — pub, re-exported by lib.rs
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum SessionState { Pending, Active, Silent, Elevated }   // ended sessions are not listed
  #[derive(Clone, PartialEq, Eq, Debug)] pub struct Listed { pub name: SessionName, pub state: SessionState }
  #[derive(Debug)] pub enum HelperReport { Listed(Vec<Listed>), /* Tasks 10 to 12 add theirs */ }
  #[derive(Debug)] pub enum HelperOrder { List, Polls(bool), /* Tasks 10 to 12 add theirs */ }    // model → helper's task; not `Order`, which model.rs and driver.rs each have (C16)
  // model.rs
  Control::{GiveHelp, ShowSession(SessionName), EndSession(SessionName), BackToStart}
  Action::{GiveHelp, ShowSession(SessionName), EndSession(SessionName), BackToStart}
  Effect::Helper(HelperOrder)                                       // carry_out drops it until Task 13
  impl App { pub fn helper(&mut self, report: HelperReport, now: Instant) -> Vec<Effect>; }   // from the helper's task alone
  Start { /* adds */ pub helper_name: Option<String>, pub program: Shipped, pub runtime_dir: Option<PathBuf>,
          pub default_label: String }                                                          // the model asks the system for nothing (C22)
  #[derive(Clone, Debug)] pub enum Shipped { At(PathBuf), Missing, Translocated }           // the `reachshell` beside the app
  // lib.rs
  pub fn default_label() -> String;          // reach_client::default_label(), for `first()` in reach-gui, which has no edge to reach-client
  // screen.rs
  #[derive(Clone, Debug)] pub enum RelayAtStart { Ready(Relay), Missing, Problem(Problem) }
  #[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum GiveHelp { Offered, Elevated }
  #[derive(Clone, Debug)] pub struct SessionRow { pub name: SessionName, pub state: SessionState, pub ending: bool }
  StartScreen { pub relay: RelayAtStart, pub give_help: GiveHelp, pub sessions: Vec<SessionRow>, pub more: u64, /* elevated, problems as today */ }
  Relay { /* adds */ pub address: Shown }                                                   // the whole address; never the token
  EndedScreen: offers() lists Control::BackToStart, enabled only if HostIs::Absent and the driver has not failed
  ```
- `first()` in `reach-gui/src/lib.rs` fills `helper_name` from `Store::helper_name` and `default_label` from `reach_app::default_label()` now; `program` is `Shipped::Missing` and `runtime_dir` is `None` until Task 14.
- Rules (design, "Model: roles", "Start", "Changes to the host side"): `App::new` shows Start for every `SetupAtStart`; "Get help" with `Missing` or `Problem` leads to `Setup`, which always offers `Back` to where it was opened from; an accepted setup text leads to Start and starts no host; "Forget" ends on Start. "Give help" leads nowhere yet (Task 10). While `host != HostIs::Absent`: every helper action is ignored, `Effect::Helper(HelperOrder::Polls(false))` was given when the host began, and `Polls(true)` with `HelperOrder::List` is given only when **both** hold, whichever comes last: the host is `HostIs::Absent` and the screen is Start (C33; "Cancel" shows Start while the host is still `Ending`), and `App::helper` changes stored state and no screen. The list is sorted by name; at most `SESSIONS_SHOWN` rows, the rest counted; for `LIST_HOLDS_PRESSES` after its **order** changed a press on a row does nothing. `EndSession` takes every press otherwise, asks nothing, stays on Start and marks the row. Elevated: `GiveHelp::Elevated`, rows listed, `ShowSession` not offered. The title of every helper screen is `Text::Title`.

- [ ] **Step 1: Failing tests.**
  ```rust
  // model/setup_tests.rs — changed expectations: Start first
  #[test] fn the_app_opens_on_start_whatever_is_stored()
  #[test] fn get_help_without_a_relay_leads_to_setup_and_back_leads_to_start()
  #[test] fn an_accepted_setup_text_leads_to_start_and_starts_no_host()
  #[test] fn a_stored_file_that_cannot_be_used_is_named_on_start_and_no_host_starts()
  // model/helper_tests.rs
  #[test] fn the_list_is_sorted_and_shows_thirty_two_and_counts_the_rest()
  #[test] fn a_row_says_what_its_state_allows()                       // the design's table: Show/End for each state
  #[test] fn a_press_on_the_list_does_nothing_for_a_second_after_its_order_changed()
  #[test] fn a_list_that_arrives_in_another_order_holds_no_press()    // Review Focus 3: the same sessions shuffled, 40 of them: EndSession works at once
  #[test] fn ending_a_session_on_start_stays_on_start_and_marks_the_row()
  #[test] fn an_elevated_app_lists_and_ends_sessions_and_offers_neither_give_help_nor_show()
  #[test] fn while_there_is_a_host_helper_actions_and_reports_change_no_screen()
  #[test] fn back_on_start_the_list_is_asked_for_afresh()
  #[test] fn polling_waits_for_start_and_for_the_host_to_be_gone()     // Cancel: Start is shown, the host is Ending: no Polls(true) until it is closed; and the other order
  #[test] fn back_to_start_is_there_and_disabled_until_the_host_is_closed()     // Ending, end_shown_early, Overdue, driver failed: disabled
  #[test] fn back_to_start_drops_the_rows_of_the_ended_session()
  // tests/model_properties.rs
  proptest! { fn invariant_5_back_to_start_only_when_the_host_is_closed(inputs in inputs(), elevated in any::<bool>())
      // for any order of events, reports and presses: the screen goes from Ended to Start by BackToStart only if
      // every host that was started has been reported closed in time }
  ```
  `inputs()` of the property tests gets the four new actions and `HelperReport::Listed`; `invariant_5_a_host_starts_only_from_a_drawn_screen` and `invariant_5_disconnect_is_offered_wherever_a_helper_is_connected` keep every assertion.
- [ ] **Step 2:** Run. Expected: `Control::GiveHelp` not found.
- [ ] **Step 3:** Implement the model. Guard seen red: let `BackToStart` act while `HostIs::Ending` → the new invariant test fails.
- [ ] **Step 4:** Draw Start (two cards, the relay line or "No relay is set up yet.", the list) and the button on `Ended`; the drawn-window tests of Task 16's kind for these two screens: smallest size, both languages, no cut-off text.
- [ ] **Step 5:** Gates. Commit `feat(app): Start comes first, offers "Give help" and lists sessions; the last screen leads back to it`.

### Task 10: The helper's relay, and its check

**Files:**
- Modify: `crates/reach-app/src/{model.rs,screen.rs}`, `crates/reach-app/src/helping/{seam.rs,state.rs}`, `crates/reach-app/src/model/helper_tests.rs`, `docs/architecture/threat-model.md` (rows 27, 31, 32; row 13: the address and token fields, at most 4096 bytes each, read by parsers that are in use already and so without a fuzz target of their own, which the row says; C34), and every other place the compiler names (C1): `crates/reach-app/src/driver.rs`, `crates/reach-gui/src/{app.rs,window.rs}`, `crates/reach-gui/src/draw/mod.rs` (the new screen as its title and its offered controls until Task 16)
- Test: `model/helper_tests.rs`

**Interfaces:**
- Consumes: Task 4 (`Checked`), Task 9.
- Produces:
  ```rust
  Control::{RelayAddress, TokenField, PasteToken, UseSetupText, TryAgain, StoreAnyway, ChangeRelay}     // Continue, Back, Cancel exist
  Action::{RelayAddressIs(String), ContinueRelay { address: String, token: Zeroizing<String> },
           UseSetupText, TryAgain, StoreAnyway, ChangeRelay}
  HelperOrder::{Check { number: u64, setup: RelaySetup }, Again { number: u64 }, StoreUnchecked { number: u64 },
                StoreNow { number: u64 }, Drop { number: u64 }}
      // the helper's task holds the pair from here on and gives Effect::StoreSetup (Task 13).
      // StoreNow: a checked pair whose store had to wait for another answer of the disk
  impl App { pub(crate) fn waits_for_the_store(&self) -> bool; }     // the task gives Effect::StoreSetup only if this holds after its report
  HelperReport::Checked { number: u64, outcome: Checked }
  pub struct HelperRelayScreen { pub address: String, pub state: RelayEntry, pub came_from: CameFrom, pub problems: Vec<Problem> }
  pub enum RelayEntry { Entering { wrong: Option<Text> }, Checking, Refused(Text), NotAsked(Text) /* offers TryAgain, StoreAnyway */, NotStored(Shown) }
  Screen::HelperRelay(HelperRelayScreen)
  ```
- Rules (design, "The helper's relay", "Checking the relay", its table row by row): the address field starts with `PROJECT_RELAY`, or the address in use after `ChangeRelay`; the token is never in the screen. `ContinueRelay` trims both, parses with `RelayUrl::parse` and `AccessToken::parse`; a text that begins `rss1.` or `rs1.` in either field is dropped with its sentence; no token with `PROJECT_RELAY` is refused without asking; otherwise `HelperOrder::Check` with a fresh number and `RelayEntry::Checking`, where only `Cancel` is offered. A report with another number is ignored. **The store (C18):** on `Registered` and on `StoreAnyway` the model itself calls `asks_the_disk(Order::Store)` (its own private `Order`), or `Report::SetupStored` would be dropped and the screen wait for ever. If another disk order is open, it waits for that answer first and then calls it, with `StoreNow` for a checked pair; `StoreUnchecked` is given only at that moment too. `SetupStored` leads to `Prepare` (Task 11) if the store was asked for from `HelperRelay`, marked as checked, and not through `starts_over`, which leads to Start; a failed store → `NotStored` with "The relay could not be stored. Here is the reason:". `StoreAnyway` only in `NotAsked`; then `Prepare` marked as not checked (not remembered over a restart). `Cancel`, `Back`, a changed field and leaving the screen give `HelperOrder::Drop`. `UseSetupText` opens `Setup`; its accepted text comes back here as a `RelaySetup` and is checked by the same path instead of being stored at once. A failed check changes nothing that is stored. Until Task 11, `Prepare` is reached as a screen with nothing but its title and `Back`.

- [ ] **Step 1: Failing tests.**
  ```rust
  #[test] fn give_help_leads_to_the_relay_without_one_and_straight_on_with_one()
  #[test] fn the_address_field_starts_with_the_projects_relay_and_the_token_field_empty()      // also with a token stored
  #[test] fn each_answer_of_the_check_gives_its_sentence()             // one case for each row of the design's table
  #[test] fn a_refused_token_is_not_stored_and_offers_no_way_around()  // Unauthorized, CertificateNotTrusted, NotARelay: no StoreAnyway, no StoreSetup
  #[test] fn a_right_check_waits_for_the_disk_and_leads_to_prepare()   // Registered, then SetupStored(Ok): Prepare, not Start; a late disk gives its sentence
  #[test] fn a_store_waits_for_another_order_of_the_disk()             // Registered while a Forget is open: no store until its answer, then StoreNow
  #[test] fn store_anyway_is_offered_only_if_the_relay_could_not_be_asked()
  #[test] fn a_failed_check_leaves_the_stored_relay()
  #[test] fn an_answer_after_cancel_changes_nothing()                  // and one with an older number
  #[test] fn no_token_is_refused_for_the_projects_relay_without_asking_and_taken_for_another()
  #[test] fn a_setup_text_or_an_invite_in_a_field_is_dropped_and_named()
  #[test] fn a_pasted_address_or_token_with_spaces_around_it_is_taken_without_them()     // Review Focus 1
  #[test] fn a_setup_text_a_helper_pastes_is_checked_before_it_is_stored()
  #[test] fn while_checking_only_cancel_is_offered()
  #[test] fn the_token_is_in_no_screen_and_no_debug_of_the_model()     // format!("{app:?}")-like: Action, Effect, Screen
  ```
- [ ] **Step 2:** Run. Expected: `Screen::HelperRelay` not found.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Gates. Commit `feat(reach-app): a helper enters their relay, and it is asked before it is stored`.

### Task 11: Prepare, connect, and the code

**Files:**
- Modify: `crates/reach-app/src/{model.rs,screen.rs}`, `crates/reach-app/src/helping/{seam.rs,state.rs}`, `crates/reach-app/src/driver/for_window.rs`, `crates/reach-app/src/model/helper_tests.rs`, `docs/architecture/threat-model.md` (rows 4, 5, 15, 25), and every other place the compiler names (C1): `crates/reach-app/src/driver.rs`, `crates/reach-gui/src/{app.rs,window.rs}`, `crates/reach-gui/src/draw/mod.rs` (each new screen as its title and its offered controls until Task 16)
- Test: `model/helper_tests.rs`, `driver/for_window.rs`

**Interfaces:**
- Consumes: Tasks 2, 7, 10.
- Produces:
  ```rust
  Control::{CopySetupText, PersonField, InviteField, OwnNameField, Connect, HideCode, ShowCode}    // PasteFromClipboard, Cancel, Back, Disconnect exist
  Action::{CopySetupText, PersonIs(String), OwnNameIs(String), Connect { invite: Zeroizing<String> }, HideCode(bool)}
  Effect::{WantSetupText,                                   // the model's wish; the driver encodes its RelaySetup (Task 13)
           CopySetupText(Zeroizing<String>),                // for the window; lives on Prepare only, treated like CopyInvite
           StoreHelperName(Option<String>)}
  Report::HelperNameStored(Result<(), String>)
  HelperOrder::{Start { number: u64, invite: Zeroizing<String>, typed: String, session_id: String, host_key: String, label: Option<String> },
          CancelStart { number: u64 }, InView(Option<SessionName>)}
  pub enum StartFailed { OtherVersion, NameInUse, Silent, Told(Shown) }          // Program, Late and Told of reach-client arrive as Told; `Late` has no text of its own: the line `connect` prints for it, in English
  HelperReport::{Started { number: u64, result: Result<(SessionName, [u8; 6]), StartFailed> },
                 Waited { name: SessionName, outcome: Waited },
                 State { name: SessionName, state: Option<SessionState>, code: Option<[u8; 6]> }}    // None: it has ended or is gone
  pub enum Waited { Approved, NotApproved, EndedHere }                            // Refused and Lost are one (decision 29)
  Screen::{Prepare(PrepareScreen), Connecting(ConnectingScreen), Code(CodeScreen), Work(WorkScreen), HelperEnded(HelperEndedScreen)}
  pub struct WorkScreen { pub name: SessionName }                                // Task 12 adds the other fields of these two (C2)
  pub struct HelperEndedScreen { pub why: Filled, pub line: Option<Shown> }
  pub struct PrepareScreen { pub relay: Relay, pub checked: Option<bool>, pub person: String, pub name_to_come: String,
                             pub own_name: String, pub other_sees: Shown, pub problems: Vec<Problem>, pub above: Option<Filled>,
                             pub reason: Option<Shown>, pub program: Shipped, pub beside_warning: Vec<Text> }
  pub struct ConnectingScreen { pub relay: Shown }                               // the invite's host and port
  pub struct CodeScreen { pub name: SessionName, pub digits: Option<[u8; 6]>, /* each 0 to 9, as in ApprovalScreen */ pub left: Option<Duration> }   // None: hidden / a session this run did not start
  ```
- Rules (design, "Prepare and connect", "The code", "Starting the program"): `Connect` trims the text, checks it with `Invite::decode`, keeps session ID, the host key's fingerprint and the relay's host and port, hands the text to the task and holds none of it; accepted or refused, the field is empty afterwards (the window wipes its buffer on every `Connect`). Each `InviteError` has its sentence from the table. `Connect` is disabled for `Shipped::Missing` (the existing sentence) and `Shipped::Translocated` ("Move reachshell to the Applications folder …"). The helper's name: the line shows `own_label(typed)`, or `Start.default_label` if that is `None` (the model does not ask the system; C22); it is stored by `Effect::StoreHelperName` when `Connect` is pressed and it has changed; a failed store changes nothing else. `NameInUse` is tried once more by the **task** with 8 characters (Task 13); the model sees only the final result. Failure or `Cancel` → `Prepare`, the field empty, the sentence on top (`above`, and `reason` for `Told`). `Started` → `Code`; the model gives `HelperOrder::InView(Some(name))` and the task holds the one `Wait`. `left` counts from the arrival of the code with `APPROVAL_TIMEOUT`, is shown as whole minutes rounded up, never below 0. If the file beside the program is in use and others can read or change it, `beside_warning` has the two sentences the settings have for that. `Waited::Approved` → `Work` (here with the name alone) and `Effect::RaiseWindow` once; `NotApproved` → `HelperEnded` with "The approval did not come about. …"; `EndedHere` → "The session was ended on this computer." `ShowSession` of a pending session → `Code` without `left`. `Disconnect` on `Code` is labelled "Cancel". Closing the window on `Connecting` acts as `Cancel` and asks nothing.
- `ForWindow::shows`: `CopySetupText` lives on `Screen::Prepare` only; `RaiseWindow` also on `Screen::Work`.

- [ ] **Step 1: Failing tests.**
  ```rust
  #[test] fn each_fault_of_an_invite_has_its_sentence_and_the_field_is_empty_afterwards()      // every InviteError; ASetupText named
  #[test] fn a_pasted_invite_with_a_line_end_around_it_is_taken()                              // Review Focus 1
  #[test] fn the_model_keeps_nothing_of_the_invite_but_what_is_no_secret()                     // Debug of App and of every Effect but the HelperOrder: no byte of the secret
  #[test] fn connecting_names_the_relay_of_the_invite_not_the_stored_one()
  #[test] fn connect_is_disabled_without_the_shipped_program_and_for_a_translocated_app()
  #[test] fn the_line_under_the_own_name_shows_what_the_host_will_show()                       // typed, emptied, an emoji alone
  #[test] fn the_own_name_is_stored_at_connect_if_it_changed_and_a_failed_store_stops_nothing()
  #[test] fn each_way_a_start_fails_leads_back_to_prepare_with_its_sentence()                  // OtherVersion, NameInUse, Silent, Told
  #[test] fn cancel_while_connecting_says_that_a_new_invite_may_be_needed()
  #[test] fn closing_the_window_while_connecting_is_cancel()
  #[test] fn the_code_is_shown_large_and_hidden_on_a_press()                                   // hidden: CodeScreen.digits is None
  #[test] fn the_time_left_is_about_five_minutes_and_never_below_zero()                        // Review Focus 2: a tick 3 hours later: Some(0)
  #[test] fn a_session_the_app_did_not_start_shows_its_code_without_a_time()
  #[test] fn approved_leads_to_work_and_asks_for_attention_once()
  #[test] fn refused_and_lost_before_the_approval_read_the_same()
  #[test] fn prepare_warns_of_a_settings_file_that_others_can_change()
  #[test] fn prepare_says_whether_the_relay_was_checked()
  #[test] fn the_setup_text_for_the_window_is_dropped_when_prepare_is_left()                   // for_window.rs
  ```
- [ ] **Step 2:** Run. Expected: `Screen::Prepare` not found.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Gates. Commit `feat(reach-app): a helper pastes an invite and reads the code`.

### Task 12: Work, the end of a session, and the question at closing

**Files:**
- Modify: `crates/reach-app/src/{model.rs,screen.rs,frame.rs}`, `crates/reach-app/src/helping/{seam.rs,state.rs}`, `crates/reach-app/src/driver/for_window.rs`, `crates/reach-app/src/model/helper_tests.rs`, `crates/reach-app/tests/model_properties.rs`, `docs/architecture/threat-model.md` (row 9: the host's output is now shown to the helper too; the test of invariant 5 for helper screens), and every other place the compiler names (C1): `crates/reach-app/src/driver.rs`, `crates/reach-gui/src/{app.rs,window.rs}`, `crates/reach-gui/src/draw/mod.rs` (each new screen as its title and its offered controls until Task 16); `crates/reach-app/src/ended.rs` (its counting serves `Summary` and `WorkCounts`; C21)
- Test: `model/helper_tests.rs`, `tests/model_properties.rs`

**Interfaces:**
- Consumes: Tasks 3, 7, 8, 11.
- Produces:
  ```rust
  Control::{CopyAgentSentence, NewSession, EndAndClose, LetGoOnAndClose}          // Disconnect, ShowLogFolder, NewActivity, Back, Close exist
  Action::{CopyAgentSentence, NewSession, EndAndClose, LetGoOnAndClose}
  Effect::CopySentence(String)                                                    // lives on Work only
  HelperOrder::End(SessionName)
  pub enum LogFound { One, None, Several }
  pub struct Why { pub known: Ended, pub line: Option<Shown> }                    // line: what the function did not know, shown in English below the general sentence
  HelperReport::{Log { name: SessionName, found: LogFound },
                 Records { name: SessionName, records: Vec<(u64, Record)>, now_ms: u64, caught_up: bool },
                 LogStops { name: SessionName, path: Shown },                     // from here on it cannot be shown; path: the log's (C20)
                 EndAnswered { name: SessionName, result: Result<(), EndFailed> },
                 Over { name: SessionName, why: Option<Why> }}
  pub enum EndFailed { NoAnswer, OtherVersion }
  Screen::{SessionEnding(SessionEndingScreen), LeaveRunning(LeaveRunningScreen)}      // Work and HelperEnded exist since Task 11 and get their other fields (C2)
  pub struct WorkCounts { pub lasted: Duration, pub commands: u64, pub stopped: u64,
                          pub files_to_other: u64, pub files_from_other: u64 }    // not the host's Summary, which has a label, a path and the directions seen from there (C21)
  pub struct WorkScreen { pub name: SessionName, pub since: Option<Duration>, pub counts: Option<WorkCounts>,
                          pub sentence: Result<String, NoSentence>, pub log: LogShown }
  pub enum LogShown { Looking, Reading, Shown, NotFound, Several, Elevated }      // the rows are App::view(), as for Live
  pub struct SessionEndingScreen { pub names: Vec<SessionName>, pub may_go_back: bool, pub failed: Option<EndFailed>, pub closes: bool }
  pub struct HelperEndedScreen { pub why: Filled, pub line: Option<Shown>, pub summary: Option<WorkCounts>, pub log_folder: Shown }
  pub struct LeaveRunningScreen { pub names: Vec<SessionName> }
  ```
- Rules (design, "Work", "Ending, and closing the window", "Why it ended", "What is shown"): `Work` makes `agent_sentence` afresh whenever it is shown, in the app's language, from `Start.program` and `Start.runtime_dir`; `NoSentence` shows "No sentence can be made: …". The view is a `View` of `Side::Helper`, one for the session in view, kept while the session is known to this run; `Records` are turned into ages with `now_ms` (an age below zero is zero) and taken; `LogStops` adds "From here on the log cannot be shown: …" below the rows that verified, and below that sentence the path as a foreign row; a record for which `inputs_of` says `NotOfASession` (Task 8) ends the log in the same way, and nothing of it or after it is taken. The task looks for that before it reports records (Task 13), so the model meets one only if the task is at fault, and then shows the sentence without a path; the line "This is only an overview from the log on your computer, not proof of what happened." stands with the view. `since` and `counts` are `None` without a log. `Back` leaves the session running and goes to Start. `App::view` and `refresh`, which know only `Screen::Live` today, know `Work` too. `Disconnect` → `HelperOrder::End`, `SessionEnding`; after `END_ANSWERS_WITHIN` without an answer `Back` is offered and the sentence says that the session may still run. `Over` → `HelperEnded` only for the session in view, with the sentence for `why.known` and, for `Ended::Unknown` with a line, "The session has ended. Here is the reason:" and the line; without `why`, "It is not known why the session ended." `NewSession` → `Prepare`. **Closing** (`Action::CloseWindow`, and `Close`, which acts like it, while `HostIs::Absent`): if a session that this run started or had in view still runs → `LeaveRunning` with their names; `EndAndClose` → `HelperOrder::End` for exactly these, `SessionEnding { closes: true }`, `Effect::Exit` when all are over, otherwise the window stays and says so; `LetGoOnAndClose` → `Effect::Exit`; a second `CloseWindow` while the question or `SessionEnding` stands → `Effect::Exit`. With a host, closing is as today and asks nothing. `RestartElevated` asks nothing. An `EndSession` on Start that is not answered, or is answered in a way that cannot be read, takes the mark off the row and puts "The session could not be ended and may still be running." on Start, followed for `EndFailed::OtherVersion` by "It may come from another version of reachshell. …".

- [ ] **Step 1: Failing tests.**
  ```rust
  #[test] fn work_shows_the_sentence_for_this_session_in_the_apps_language()
  #[test] fn two_sessions_have_two_sentences_and_two_views()
  #[test] fn without_a_log_work_says_which_of_the_two_it_is_and_keeps_state_and_disconnect()    // NotFound, Several; since and counts None
  #[test] fn records_become_rows_and_counts()                           // a command, a transfer, an info: rows as Task 8; WorkCounts as the live view counts, and a file the helper pushed is in files_to_other
  #[test] fn a_log_from_the_future_shows_ages_of_zero()                 // Review Focus 2
  #[test] fn where_the_log_stops_the_rows_before_stay_and_a_sentence_and_the_path_follow()
  #[test] fn a_record_no_session_process_writes_ends_the_log()          // a text over MAX_COMMAND_LEN between two good records: the first has its row, the second has none
  #[test] fn the_code_is_not_on_work()
  #[test] fn back_leaves_the_session_running_and_start_lists_it()
  #[test] fn disconnect_takes_every_press_and_asks_nothing()            // within KEYS_AFTER of the screen's arrival too
  #[test] fn an_end_that_is_not_answered_in_fifty_five_seconds_offers_back_and_says_it_may_still_run()
  #[test] fn every_reason_for_an_end_has_its_sentence()                 // each Ended; Unknown with and without a line; no Why
  #[test] fn closing_asks_only_about_sessions_of_this_run_and_names_them()
  #[test] fn end_and_close_closes_when_all_have_ended_and_stays_if_one_does_not()
  #[test] fn a_second_close_closes_and_lets_them_go_on()
  #[test] fn closing_with_a_host_asks_nothing_as_before()
  #[test] fn restart_as_administrator_asks_nothing_about_sessions()
  #[test] fn an_end_on_start_that_fails_says_so_and_frees_the_row()
  // tests/model_properties.rs
  proptest! { fn invariant_5_no_helper_screen_while_there_is_a_host(inputs in inputs_with_helper(), elevated in any::<bool>())
      // any actions, events and reports of both kinds in any order: whenever the host is not Absent, the screen is none of the helper's }
  ```
  `inputs()` of the existing invariant tests gets every new action and report; no assertion of theirs changes.
- [ ] **Step 2:** Run. Expected: `Screen::Work` not found.
- [ ] **Step 3:** Implement. Guard seen red: let `App::helper` show a screen while the host is `Running` → the new invariant test fails.
- [ ] **Step 4:** Gates. Commit `feat(reach-app): the work view, how a helper's session ends, and the question at closing`.

### Task 13: The helper's task and `RealHelpers`

> Ruled while Task 13 was built, 2027-01-02: the log of a session is the one its session process names over the local channel (ADR 0020, which overrides the maintainer's decision 3 confirmed by the maintainer on 2027-01-03); the search through the folder, `LOGS_LOOKED_AT` and the functions this task names for it are gone. "A helper's session outlives the window" is ADR 0021. The task was built in several commits.

**Files:**
- Create: `crates/reach-app/src/helping/{task.rs,real.rs,log.rs}`, `crates/reach-app/src/helping/tests.rs` (the scripted `Helpers`), `docs/adr/0021-a-helpers-session-outlives-the-window.md`
- Modify: `crates/reach-app/src/{driver.rs,lib.rs}`, `crates/reach-app/src/driver/{for_window.rs,tests.rs}`, every caller of `Driver::spawn` (C1): `crates/reach-gui/src/{lib.rs,life.rs,settings.rs,app/tests.rs}` and `crates/reach-e2e/src/window.rs` (the tests hand in a scripted `Helpers` that lists nothing, `open()` the real one; Task 14 gives that one the shipped program), no `Cargo.toml` (`std::fs` on a blocking thread, no `fs` of tokio; C14), `docs/architecture/overview.md` (the helper's task; "Session process and local IPC": who reads notes; Files: the app reads the helper's logs), `docs/architecture/threat-model.md` (rows 11, 16, 26, 29; invariant 13), `docs/engineering/testing.md` (the `Helpers` seam, the test entry points of `RealHelpers`), `GLOSSARY.md` (*Work view*, *Setup text*, *Session name* if it has an entry)
- Test: `helping/tests.rs`, `helping/log.rs`, `driver/tests.rs`

**Interfaces:**
- Consumes: Tasks 1 to 5 and 9 to 12.
- Produces:
  ```rust
  pub trait Helpers: Send + Sync + 'static {                      // &self: the task holds a Wait open while it asks other things
      fn list(&self) -> impl Future<Output = Vec<(SessionName, bool /* elevated and out of reach */)>> + Send;
      fn check(&self, setup: &RelaySetup) -> impl Future<Output = Checked> + Send;
      fn start(&self, name: SessionName, label: Option<&str>, invite: &Zeroizing<String>)
          -> impl Future<Output = Result<[u8; 6], reach_client::start::StartError>> + Send;
      fn status(&self, name: SessionName) -> impl Future<Output = Result<(State, [u8; 6]), IpcError>> + Send;
      fn wait(&self, name: SessionName) -> impl Future<Output = Result<(), (ErrorKind, String)>> + Send;       // Ok: approved
      fn end(&self, name: SessionName) -> impl Future<Output = Result<(), IpcError>> + Send;
      fn read_note(&self, name: SessionName) -> Option<(ErrorKind, String)>;
      fn log_names(&self, id8: &str) -> Vec<OsString>;                                                         // step 1 of "Which log"
      fn find_log(&self, wanted: &Wanted) -> FoundLog<Self::Log>;                                              // one look; blocking, as the two below
      fn read_log(&self, log: &mut Self::Log, out: &mut Vec<(u64, Record)>) -> Result<bool, FollowError>;      // at most LOG_READ_AT_ONCE
      fn log_path(&self, log: &Self::Log) -> PathBuf;                                                          // for LogStops
      type Log: Send;
  }
  pub enum Wanted { OfThisRun { session_id: String, host_key: String, code: [u8; 6], there_before: Vec<OsString> },
                    Other { code: [u8; 6] } }                     // the helper's side, and for Other: no SessionClosed at its end
  pub enum FoundLog<L> { One(L), None, Several }                 // `reach_app::Found` is another type (C16)
  pub struct RealHelpers { /* program, Places or why there are none, home directory, elevated */ }
  impl RealHelpers {
      pub fn new(program: Option<PathBuf>, config_dir: Option<&Path>, state_dir: Option<&Path>, home: Option<PathBuf>, elevated: bool) -> Self;
          // as config_dir() and state_dir() give them (C11). If one is missing or usual_places fails, the failure is kept:
          // the list is empty, no log is found, and a start fails with that reason (StartError::Program)
      #[doc(hidden)] pub fn for_tests(program: PathBuf, runtime_dir: &Path, device_key: &Path, audit_dir: &Path) -> Self;
          // hands the child the three places as variables; the one place where the app gives a child a REACHSHELL_ variable
  }
  pub fn sentence_runtime_dir() -> Option<PathBuf>;              // beside RealHelpers, for Start.runtime_dir (C19): LocalSockets::user() and its runtime_dir() on macOS and Linux;
                                                                 // None on Windows and where that fails
  impl Driver { pub fn spawn<H: Hosts, P: Helpers>(app: App, hosts: H, helpers: P, setup: Option<RelaySetup>,
                                                   to_window: mpsc::Sender<Effect>, wake: impl Fn() + Send + Sync + 'static) -> Self; }
  ```
- **The task** (`helping/task.rs`): one tokio task beside the driver's, with blocking threads for disk and pipe work, fed by a bounded channel of `HelperOrder`s from `Shared::carry_out` (`Effect::Helper(order)`) and giving `HelperReport`s to the model through `Shared::change(|model, now| model.app.helper(report, now))`. It shares no queue with the host's events. `Driver::report` refuses every helper report, as it refuses `HostClosed`.
- **No order is lost without a word (C35).** The task takes its orders at once, before anything else, and never while it waits for a pipe or the disk. The bound of the channel is justified in a comment, as `ORDERS` is in `driver.rs`. If an order finds no place or the task is gone, `carry_out` tells the model at once, through `App::helper`: `End` is answered with `EndAnswered { result: Err(EndFailed::NoAnswer) }`, `Start` with `StartFailed::Silent`, `Check` and `Again` with `Checked::NotAsked(Trouble::Other)`. If the task is gone, what it held went with it: the entered pair is wiped and a start under way has ended its child.
- **What the task does.** It:
  - lists every `LIST_EVERY` while polling is on; asks `Status` of each listed session (one request open for each at most) and of the session in view every `STATUS_EVERY`; "busy, no answer, an answer that cannot be read" is `SessionState::Silent`; to a session it sends only `Status`, `Wait` and `Disconnect`;
  - holds the entered `RelaySetup` of a check in a `Zeroizing` place of its own; on `Registered` it reports and gives the window `Effect::StoreSetup(setup.encode())` in **one** `Shared::change`, the report first, so that the model waits for the disk before the disk can answer (C18); if `waits_for_the_store()` is false after the report, another disk order is open, and it keeps the pair until `StoreNow`. `StoreUnchecked` and `StoreNow` give the same effect. It wipes once the effect is given; wipes on refusal, `Drop` and a new check; a check has a number and an answer for another number is dropped;
  - turns `Effect::WantSetupText` (in `Shared::carry_out`, from the driver's `RelaySetup`) into `Effect::CopySetupText`;
  - starts a session: `session_name(typed, id, ID_CHARS)`, on `NameInUse` once more with `ID_CHARS_AGAIN`, then reports; `CancelStart` drops the start, which ends the child;
  - **which log** (design, steps 1 to 3): `log_names` when the code arrives and before `Started` is reported; `find_log(OfThisRun)` once when `Wait` answers approved, whatever screen is shown and also while there is a host; for any other session `find_log(Other)` once when it is first in view; the found log is held open until the app ends or the session is over, and never looked for again. An elevated app asks for no log and no note;
  - reads the log in view every `LOG_EVERY`. Before records are reported each goes through `inputs_of` (Task 8): at the first `NotOfASession` those before it are reported, then `LogStops` with the log's path, and reading ends for good, as it does at a `FollowError` (C4, C5, C20);
  - at a `SessionClosed` it asks for a **new** `Status`, sent after that record was read; only if that one says active → `LogStops` (C32). An answer from before the record decides nothing, or an ordinary end would now and then read as a damaged log;
  - **why it ended** in the design's order: `Status` ended → one `Wait` for the reason (a `Wait` that finds the process gone is an end without a reason, and the next step is taken); else `SessionClosed` in the log; else `read_note` (only for a session that was in view in this run); else none. Lines go through `reach_client::ended_of`; an unknown line becomes a `Shown`.
- **`RealHelpers`** starts only the program it was given, by its full path, with `Withheld::Prefix("REACHSHELL_")` and the home directory; matches a log by its file name (the 8 characters), its first line read up to `FIRST_LINE_READ` and, of those that match, the last line; looks at `LOGS_LOOKED_AT` files at most and finds none if there are more.

- [ ] **Step 1: Failing tests** (scripted `Helpers`, time paused).
  ```rust
  // driver/tests.rs and helping/tests.rs
  #[tokio::test(start_paused = true)] async fn the_window_cannot_report_for_the_helpers_task()
  #[tokio::test(start_paused = true)] async fn a_right_check_stores_the_setup_text_and_a_wrong_one_stores_nothing()
  #[tokio::test(start_paused = true)] async fn the_entered_pair_is_gone_after_the_answer_the_cancel_and_the_next_check()
  #[tokio::test(start_paused = true)] async fn copy_setup_text_reaches_the_window_and_the_model_never_had_it()
  #[tokio::test(start_paused = true)] async fn a_name_in_use_is_tried_once_more_with_eight_characters_and_then_told()
  #[tokio::test(start_paused = true)] async fn the_folder_is_noted_before_the_code_is_reported()
  #[tokio::test(start_paused = true)] async fn the_log_is_looked_for_once_at_the_approval_and_never_again()      // also on another screen and with a host
  #[tokio::test(start_paused = true)] async fn a_session_of_another_run_gets_its_one_look_when_it_is_first_shown()
  #[tokio::test(start_paused = true)] async fn a_session_that_never_answers_holds_up_nothing_else()             // Review Focus 4
  #[tokio::test(start_paused = true)] async fn polling_pauses_while_there_is_a_host_and_what_was_begun_goes_on()
  #[tokio::test(start_paused = true)] async fn the_reason_of_an_end_is_looked_for_in_the_designs_order()          // four cases
  #[tokio::test(start_paused = true)] async fn a_closing_record_while_the_session_is_active_stops_the_log()
  #[tokio::test(start_paused = true)] async fn an_active_status_from_before_the_closing_record_stops_nothing()    // active, then SessionClosed is read, then ended: no LogStops (C32)
  #[tokio::test(start_paused = true)] async fn a_record_no_session_process_writes_stops_the_log_and_names_its_path()
  #[tokio::test(start_paused = true)] async fn a_store_waits_until_the_disk_has_answered_another_order()          // one StoreSetup at a time; the screen arrives at Prepare
  #[tokio::test(start_paused = true)] async fn an_end_that_the_task_cannot_take_is_told_as_not_answered()         // the task is gone: EndFailed::NoAnswer at once (C35)
  #[tokio::test(start_paused = true)] async fn an_elevated_app_asks_for_no_log_and_no_note()
  #[tokio::test(start_paused = true)] async fn a_program_that_cannot_be_started_leads_back_to_prepare_with_the_reason()   // Review Focus 5
  #[tokio::test] async fn without_its_places_the_list_is_empty_and_a_start_says_why()     // RealHelpers::new with None for a directory
  // helping/log.rs — RealHelpers' matching, on files of a temporary folder; these hold S1 (C25)
  #[test] fn a_log_that_was_there_before_the_code_is_not_this_sessions()
  #[test] fn two_new_matches_show_none()
  #[test] fn a_log_of_the_hosts_side_or_with_another_code_or_key_does_not_match()
  #[test] fn for_another_session_a_closed_log_does_not_match()
  #[test] fn more_logs_than_the_bound_show_none()
  #[test] fn a_first_line_longer_than_its_bound_does_not_match_and_is_not_read_to_its_end()
  ```
- [ ] **Step 2:** Run. Expected: `Helpers` has no functions; `Driver::spawn` takes no helpers.
- [ ] **Step 3:** Implement. Guards seen red: look for the log again at the next round → `the_log_is_looked_for_once_…` fails; count the files that were there before → `a_log_that_was_there_before_…` fails; take the last known `Status` at a closing record → `an_active_status_from_before_…` fails. The report lists the guards of S1 (`helping/log.rs`) one by one with what was seen red.
- [ ] **Step 4:** ADR 0021: a helper's session outlives the window (the app's executable contains the helper core; the session is a process of its own; the alternative of holding it in the app, and why not). Documents of this task.
- [ ] **Step 5:** Gates. Commit `feat(reach-app): the helper's task, and the real session processes behind it`.

### Task 14: The app starts its own program, and only that

**Files:**
- Modify: `crates/reach-gui/src/{lib.rs,app.rs,life.rs,command_line.rs,settings.rs}` (`settings.rs`: the `Keep` for the helper's name; C1), `crates/reach-gui/src/platform/{mod.rs,unix.rs,windows.rs}`, `crates/reach-gui/tests/{manifest.rs,program.rs,life.rs}`, `crates/reach-gui/tests/support/scripted.rs`, `crates/reach-e2e/tests/manifests.rs`, `docs/architecture/threat-model.md` (row 29), `packaging/README.txt.in`
- Test: `crates/reach-gui/tests/{manifest.rs,program.rs,life.rs}`, `crates/reach-gui/src/platform/`

**Interfaces:**
- Consumes: Task 13.
- Produces:
  ```rust
  // reach-gui platform
  pub(crate) fn shipped(app_path: &Path) -> Shipped;      // by the existing `platform::shipped_program`; the app's own path resolved first (Unix); Translocated if it has "/AppTranslocation/" (macOS); Missing if no file is there
  pub(crate) fn home_dir() -> Option<PathBuf>;
  ```
  `open()` builds `RealHelpers::new(…)` and hands it to `Driver::spawn`; `RealHelpers::new` takes the directories as the `Option`s they are (C11). `first()` fills `Start.program` from `shipped` and `Start.runtime_dir` from `reach_app::sentence_runtime_dir()`; where the sockets are is written in `reach-client` alone and not again here (C19). `helper_name` and `default_label` are filled since Task 9. `keeps` (in `app.rs`) carries out `Effect::StoreHelperName` through `Settings` and reports `HelperNameStored`, puts `CopySetupText` and `CopySentence` on the clipboard, and does nothing with `Effect::Helper`, which never reaches it. `Ending` (`life.rs`): an end by exit, signal or panic disconnects a host as today and touches no session process.

- [ ] **Step 1: Failing tests.**
  ```rust
  // tests/manifest.rs — source rules
  #[test] fn the_window_has_no_edge_to_the_helper_core()              // [dependencies] and every target table of reach-gui's manifest; [dev-dependencies] may have it
  #[test] fn the_window_names_no_record_reply_or_request()            // as the_window_names_no_host_event
  #[test] fn one_place_in_the_app_without_its_window_starts_a_program()      // reach-app's source: `process::Command`, `Command::new` and `spawn_detached` nowhere, `start_session` in helping/real.rs alone;
      // `spawn` by itself is allowed: the driver has tasks and threads (C27)
  #[test] fn no_text_in_the_source_is_a_setup_text_with_a_token()     // every string literal outside tests and every file of packaging/: RelaySetup::decode gives no token
  // tests/program.rs — platform
  #[test] fn the_shipped_program_is_started_although_another_is_first_in_the_search_path_and_in_the_profile()
  #[cfg(target_os = "macos")] #[test] fn a_translocated_app_starts_no_session()
  #[cfg(windows)] #[test] fn as_elevated_give_help_is_not_offered()
  #[cfg(windows)] #[test] fn as_elevated_no_note_or_log_is_read()
  // tests/life.rs — life of the app
  #[tokio::test] async fn an_exit_a_signal_and_a_panic_leave_a_session_process_running()     // three cases against a stand-in session process; it is ended by its number afterwards
  #[tokio::test] async fn the_question_at_closing_is_asked_and_a_second_close_closes()
  #[cfg(unix)] #[tokio::test] async fn a_session_that_ended_leaves_no_zombie_of_the_app()
  ```
- [ ] **Step 2:** Run. Expected: `shipped` not found. The four source rules of `manifest.rs` can be green from the start, so each is proven by a planted violation in the working tree (an edge to `reach-client`; the name `Record` in the window's source; a `Command::new` and a `start_session` elsewhere in `reach-app`; a setup text with a made-up token), seen red, taken out again, and listed in the report as guard → test → failure (C28).
- [ ] **Step 3:** Implement. Guard seen red: start `reachshell` by name → `the_shipped_program_is_started_…` fails.
- [ ] **Step 4:** Gates. Commit `feat(reach-gui): the app starts the program that came with it, for a helper's sessions`.

### Task 15: The security invariants, against the real thing

**Files:**
- Modify: `crates/reach-e2e/tests/{app.rs,invariants.rs}`, `crates/reach-e2e/src/window.rs` (its `Window` with `RealHelpers` in place of the scripted ones), `crates/reach-e2e/Cargo.toml` if a feature is missing, `docs/architecture/threat-model.md` (invariant 13, the tests of 5 and 7), `docs/engineering/testing.md` (invariant 13 has its test in `app.rs`, beside invariant 11)
- Test: `crates/reach-e2e/tests/app.rs`

**Interfaces:**
- Consumes: Tasks 13 and 14. `RealHelpers::for_tests` with a real relay in the process, a real host core and the built `reachshell`.
- **Finding `reachshell` (C23):** `CARGO_BIN_EXE_reachshell` exists only for the tests of `reachshell`. A function in `reach-e2e` looks for the program in the target directory the test's own program is in (beside it, or one level up from `deps`), and fails with a sentence that names `cargo build -p reachshell` if it is not there. It never skips. The workspace gate builds it; for a run of this crate alone, build it first.

- [ ] **Step 1: Failing tests.**
  ```rust
  #[tokio::test] async fn invariant_13_the_work_view_is_of_this_session_and_verified()
      // two sessions at once: each view has its own commands. A log that matches session A (its ID, host key and code,
      // a valid chain) is planted (a) before the approval, (b) between the approval and the look, (c) after the look:
      // in (a) and (c) A's view shows A's true log; in (b) it shows none and says "More than one log fits …".
      // One altered line in the true log: the rows before it stay, nothing of that line or after it is shown.
  #[tokio::test] async fn invariant_7_the_token_and_the_invite_are_on_no_helper_screen_and_in_no_log()
      // a whole helper session with known values, after a check that failed and after one that did not: the values are in no Frame,
      // no accessibility tree of the drawn window (Task 16 adds that half), neither audit log, no diagnostic line and not in the agent's sentence
  #[tokio::test] async fn a_helpers_session_from_the_invite_to_the_disconnect()
      // invite, code, approval by the host core, `reachshell exec` of the command-line program, its row in the work view, disconnect
  #[tokio::test] async fn the_app_gone_and_started_again_finds_the_session_and_its_log()
  #[tokio::test] async fn an_invite_without_a_token_gets_none_although_one_is_stored()        // the relay of the test records what it was given
  #[tokio::test] async fn a_check_with_a_right_and_a_wrong_token_and_then_a_session_over_the_same_relay()
  #[tokio::test] async fn the_name_a_helper_typed_is_what_the_hosts_approval_shows()          // character for character as the line under the field
  ```
- [ ] **Step 2:** `cargo build -p reachshell --locked`, then run. Expected: fail to compile or fail at the first assertion.
- [ ] **Step 3:** Make them pass; a failure here is a defect of Tasks 12 to 14 and is fixed there, test first. Guards seen red: match a log by its name alone → case (b) shows the planted one; show rows before verifying → the altered line is shown.
- [ ] **Step 4:** Gates. Commit `test(e2e): the helper's side of the app against a real relay, host and session process`.

### Task 16: The helper's screens, drawn

**Files:**
- Create: `crates/reach-gui/src/draw/{helper_relay.rs,prepare.rs,code.rs,work.rs,helper_ended.rs,leave_running.rs}` (`Connecting` is drawn in `prepare.rs` and `SessionEnding` in `helper_ended.rs`; C26), tests beside them under `crates/reach-gui/src/draw/tests/`
- Modify: `crates/reach-gui/src/draw/{mod.rs,start.rs,rows.rs,look.rs,turn.rs,testing.rs}`, `crates/reach-gui/src/{app.rs,settings.rs}` (the secret fields' buffers), `crates/reach-gui/src/draw/tests/{every_screen.rs,size.rs,says.rs}`, `docs/architecture/overview.md` ("The app": the screens and their names)
- Test: `crates/reach-gui/src/draw/tests/`

**Interfaces:**
- Consumes: the screens of Tasks 9 to 12: `HelperRelay`, `Prepare`, `Connecting`, `Code`, `Work`, `SessionEnding`, `HelperEnded`, `LeaveRunning`. The drawing as a title and controls that stood in for them goes (C1). The bar of `Work` and `HelperEnded` show `WorkCounts`, whose files are counted as to and from the other computer (C21); the path of a log that stops is a foreign row below its sentence (C20). Draws only what `Frame` hands it; `Frame` gets the helper screens and the rows of the work view as it has the live view's.
- The token and invite fields are the secret field of `Setup`: dots, a fixed buffer that is wiped, nothing in the toolkit's memory; the buffer is wiped on `Continue`/`Connect`, on `Cancel` and when the screen is left. The address, person and name fields are ordinary fields whose text goes to the model with each change. The code is drawn large in two groups of three; hidden, the frame has no digits and the tree has none.

- [ ] **Step 1: Failing tests.**
  ```rust
  #[test] fn every_helper_screen_fits_the_smallest_window_in_both_languages()      // every state of each new screen; no cut-off text (size.rs's check)
  #[test] fn every_helper_screen_says_its_sentences()                              // says.rs: the sentences of the design's table for that screen and state
  #[test] fn the_token_and_invite_fields_tell_the_accessibility_tree_dots_only()
  #[test] fn a_hidden_code_is_in_no_node_of_the_tree()
  #[test] fn the_code_is_drawn_in_two_groups_of_three()
  #[test] fn a_session_name_a_path_and_a_line_of_a_session_process_are_drawn_as_foreign_text()     // behind the margin, as rows.rs draws output
  #[test] fn a_row_of_the_list_has_its_two_controls_and_they_are_disabled_as_the_model_says()
  #[test] fn disconnect_on_the_code_screen_is_labelled_cancel()
  #[test] fn the_work_view_scrolls_under_a_fixed_bar_as_the_live_view_does()
  #[test] fn invariant_5_disconnect_is_offered_wherever_a_helper_is_connected()    // existing, unchanged: still passes with the new screens in every_screen.rs
  ```
  The half of `invariant_7_…` that searches the accessibility tree is added here, in `crates/reach-gui/src/draw/tests/`, under the same name with `_in_the_window` appended.
- [ ] **Step 2:** Run. Expected: the new screens draw nothing.
- [ ] **Step 3:** Implement, one screen and its tests at a time; commits may be one for each screen (`feat(reach-gui): the <screen> of the helper's side`).
- [ ] **Step 4:** Gates.

### Task 17: What only a real machine shows

The design's "To verify while building". Each has a fallback, so none changes the design; a fallback that is needed is built here, test first, and its sentence goes on the list of new sentences.

**Files:**
- Modify: as the findings ask; `packaging/README.txt.in`; the ledger's report of this task
- Test: the steps below, on macOS (the maintainer's machine is not used for windows of the app: the Mac mini's own desktop session or a VM), Windows 11 (VM 116) and Ubuntu 24.04 with GNOME (VM 201), under the rules for shared test machines

- [ ] **Step 1: macOS.** The session process outlives the app after "Let go on and close" and after the app is ended from the Dock. Fallback: the sentence at closing says that the system may end the session.
- [ ] **Step 2: macOS.** In whose name the system asks for folder permission when the agent's `push` reads from Documents. Only the README's wording depends on it.
- [ ] **Step 3: Linux.** Whether GNOME ends the session process with the app (started from the launcher and from a terminal). Fallback as Step 1, for Linux.
- [ ] **Step 4: Log-off** on macOS and Windows while the question at closing stands: it does not hold up the log-off. Fallback: no question when the system asks the app to end.
- [ ] **Step 5: Windows.** The session process leaves the job of an app started from Explorer, from a terminal and by an agent; where it cannot, it ends with the app, and the report says in which of the three.
- [ ] **Step 6: each system.** One whole session by hand through the window with the command-line program as the agent: relay check with a wrong and the right token against a relay of the test (not the public one), invite, code, a command, a transfer, its rows, disconnect; the app closed and opened again lists a session that was left running. Pictures for the report show no invite and no setup text.
- [ ] **Step 7:** Gates if anything changed. Commit `docs: what the helper's side does on each system, as observed`, and one commit for each fallback that was built.

### Task 18: The remaining documents, and the list of new sentences

**Files:**
- Modify: `README.md` ("How it works", steps 2 to 4 of the pre-release: the app first, the terminal as the other way), `packaging/README.txt.in` (the design's list: "For the person who helps" begins with the app; when the setup text is asked for; the command-line program is needed to give help; moving the app on macOS; WSL; sessions under another `REACHSHELL_RUNTIME_DIR`; Windows without user account control; folder permissions on macOS), `docs/architecture/overview.md` (lines 7 and 30, step 3 of the sequence, "Restart as administrator" and "One app for each user": what becomes of helper sessions; whatever of the design's list is not yet true in it), `docs/architecture/threat-model.md` ("How the app ends": the table is about hosts, with a line on helper sessions; any row of the design's table not yet written; row 13 has its parts from Tasks 2, 5, 7 and 10), `docs/superpowers/specs/2026-12-29-reachshell-m3-host-app-design.md` and the design of version 1 (a dated note each at the places the design names; no other word changes), `docs/superpowers/plans/2027-01-01-helper-side-new-sentences.md`
- Test: the documents against the code

- [ ] **Step 1:** Go through the design's sections "Threat model" and "Documents to change" line by line; for each, name the file and line where it is now true, or write it. Row 13 is read whole: the log reader, the address and token fields, the two name fields, `helper_name` and the answer line, and why the short ones have no fuzz target (C34).
- [ ] **Step 2:** Every sentence of `overview.md` and `threat-model.md` that this branch touched is read against the code as it is; a sentence about a test names a test that exists (`grep` for each named test).
- [ ] **Step 3:** The list of new sentences is complete: the terminal line of Task 2, any fallback of Task 17, and any other a task added. If it is empty but for the terminal line, it says so.
- [ ] **Step 4:** Gates. Commit `docs: the app gives help too`.

---

## After the last task

The whole-branch review (most capable model) reads the branch against the design, with the Review Focus and these questions: is any helper screen reachable while there is a host; does any path show a row that was not verified or a log that was found late; does any secret reach a frame, a log, an argument or a `Debug`; did any test of the host's side lose an assertion; does any sentence differ from its row. Then the maintainer is shown, in one artifact: what was built, the list of new sentences for approval, the findings of Task 17, and the question whether to merge.
