# reachshell Milestone 2 (Helper CLI complete) Implementation Plan

> **Note of 2027-01-01:** built and merged into `main` on 2026-12-29 (pull request #8). The boxes below were not kept: one without a tick does not mean open work.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A helper can copy one file to and from a host (`push`, `pull`), ask what the host is (`info`), list its sessions (`sessions`) and compare the two audit logs of a session (`audit compare`), on Windows, macOS and Linux, with every transfer shown to the host person, logged on both sides, and never leaving a partial or altered file.

**Architecture:** A transfer is one SSH session channel like a command: an `exec` request whose JSON payload has an `op` field, then bytes framed by a stated size and a trailing SHA-256, with one acknowledgement byte per 64 KiB block written. The file work of both sides (write beside the target, check, rename; read a regular file) lives in one new crate, `reach-transfer`, so that invariant 9 has one implementation. Host core and helper core wire it to their channels, events, audit logs and local IPC.

**Tech Stack:** as milestone 1 (Rust 1.101.0, `russh` =0.67.1, `tokio`, `serde`/`serde_json`, `sha2`, `tempfile`, `rustix`, `clap`). No new dependency is expected; one that turns out to be needed gets its justification in the commit body.

**Spec:** `docs/superpowers/specs/2026-12-28-reachshell-m2-helper-cli-design.md`. Also binding: `AGENTS.md`, `GLOSSARY.md`, `docs/architecture/overview.md`, `docs/architecture/threat-model.md`, `docs/engineering/rust-guidelines.md`, `docs/engineering/testing.md`.

**Scope:** Milestone 2 only. Not in this plan: directories, resume, progress, SFTP, GUI, release builds, Windows release string in `info`.

## Global Constraints

- Everything in the milestone 1 plan's Global Constraints still holds (pinned toolchain, `--locked`, lints, dependency direction, glossary names, zeroizing secrets, bounded channels and timeouts, paused time in tests, the four gates, Conventional Commits with the session's attribution line).
- `#![forbid(unsafe_code)]` in `reach-transfer`. `unsafe` only in a `platform` module of a crate that already has one, each block with `// SAFETY:`; if a task seems to need more, stop and report BLOCKED with options.
- `docs/engineering/testing.md`, guard rule: every guard gets a test that was seen to fail with the guard removed. Each task's report lists guard → test → observed failure.
- Documents change with the code, in the same task: `overview.md` for shape, `threat-model.md` for a message, parser, limit or threat, `GLOSSARY.md` for a word, the seams table for a test-only entry point.
- Words: *transfer* (never upload, download, copy), *push*/*pull* only as command names; direction is "to the host" / "from the host" in code (`Direction::ToHost`, `Direction::FromHost`).
- A command's wire format, limits and behaviour do not change. A header without `op` is a command.
- Texts of the program are English, in constants beside the existing ones.
- Stop list of `AGENTS.md`. A change to an existing `invariant_*` test other than adding cases is on it.

### Fixed values (`reach_proto::limits`, new)

| Constant | Value |
|---|---|
| `MAX_TRANSFER_SIZE` | 512 MiB (`536_870_912`) |
| `MAX_TRANSFER_PATH_LEN` | 4096 bytes |
| `MAX_TRANSFER_HEADER_LEN` | 32 KiB |
| `TRANSFER_BLOCK` | 64 KiB |
| `MAX_UNACKED_BLOCKS` | 16 |
| `TRANSFER_IDLE_LIMIT` | 60 s |
| `TRANSFER_HASH_LEN` | 32 bytes |
| `ENDED_NOTE_MAX_AGE` | 24 h |
| `EXIT_TRANSFER_FAILED` | 1 |

`MAX_EXEC_HEADER_LEN` (1024) stays the limit of a command's header and of `info`'s.

### The transfer stream (both directions)

- Sender to receiver: for `pull` first 8 bytes of size, big-endian (for `push` the size is in the header); then exactly `size` content bytes; then `TRANSFER_HASH_LEN` bytes, the SHA-256 of the content; then end of file.
- Receiver to sender: one byte `0x06` for each `TRANSFER_BLOCK` of content written to disk, and one for a shorter last block (none for a size of 0). Nothing else before the result.
- Result of `push`: the host's exit status, 0 or `EXIT_TRANSFER_FAILED`, with one line of reason on the error stream before it. Result of `pull`: the host sends exit status 0 after the hash, or `EXIT_TRANSFER_FAILED` with a reason instead of the size; the helper closes the channel when it is done either way.
- A receiver that holds `MAX_UNACKED_BLOCKS` blocks it has not yet written and is sent more fails the transfer. A side that sees no progress (a block, an acknowledgement, the hash, the result) for `TRANSFER_IDLE_LIMIT` fails it.
- Reasons are a closed set, `reach_proto::transfer::Failure`: `Exists`, `NotFound`, `NotAFile`, `IsADirectory`, `TooLarge`, `NoParent`, `Denied`, `NoSpace`, `Mismatch` (size or hash), `Overrun`, `Stalled`, `Io`. Each has one fixed English line; no path and no OS error text goes to the other side.

## Review Focus

1. **A link swapped in at or beside the target while a push runs** — the bytes must land in the directory entry that was named, replacing a link, never through it; the beside-file must not be openable through a planted name.
2. **A sender that lies about size** — fewer bytes then EOF, more bytes than stated, a right size with a wrong hash, a `pull` size above the limit: nothing appears at the target, the partial file is gone, the session lives on.
3. **A session that ends mid-transfer** (disconnect, lost network, host Ctrl-C) — the partial file is removed on both sides and both logs get their finished record or the session-closed record, never a hang.
4. **A slow or stopped receiver disk** — sender memory stays bounded, and after 60 s the transfer fails rather than holding one of the eight places for ever.
5. **Paths that are valid but awkward** — spaces, non-ASCII, right-to-left text and control characters in the remote path on the host's screen; a path that is a directory; a relative path; a Windows path with backslashes and a drive.

---

### Task 1: Wire types and limits (`reach-proto`)

**Files:**
- Create: `crates/reach-proto/src/transfer.rs`
- Modify: `crates/reach-proto/src/lib.rs`, `crates/reach-proto/src/limits.rs`, `crates/reach-proto/src/exec.rs` (only to share `Shell`)
- Test: in-file unit tests; `fuzz/fuzz_targets/request_header.rs`, `fuzz/Cargo.toml`, `fuzz/seeds/request_header/`, `fuzz/dicts/request_header.dict`, CI and nightly matrices

**Interfaces:**
- Produces:
  ```rust
  pub enum Direction { ToHost, FromHost }                       // serde: "to_host" / "from_host"
  pub enum Failure { Exists, NotFound, NotAFile, IsADirectory, TooLarge, NoParent,
                     Denied, NoSpace, Mismatch, Overrun, Stalled, Io }
  impl Failure { pub fn line(self) -> &'static str; pub fn from_line(line: &str) -> Option<Self> }
  #[serde(deny_unknown_fields)] pub struct PushHeader { pub seq: u64, pub path: String, pub size: u64, pub force: bool }
  #[serde(deny_unknown_fields)] pub struct PullHeader { pub seq: u64, pub path: String }
  #[serde(deny_unknown_fields)] pub struct InfoHeader { pub seq: u64 }
  pub enum Request { Command(ExecHeader), Push(PushHeader), Pull(PullHeader), Info(InfoHeader) }
  pub enum HeaderError { TooLong, NotJson, UnknownOp, Malformed, BadSeq, BadTimeout, BadPath, TooLarge }
  pub fn parse_request(payload: &[u8]) -> Result<Request, HeaderError>;
  pub fn encode_request(request: &Request) -> Vec<u8>;
  pub struct HostInfo { pub version: String, pub os: String, pub arch: String, pub release: Option<String>,
                        pub user: String, pub elevated: bool, pub default_shell: Shell, pub shells: Vec<Shell> }
  pub const ACK: u8 = 0x06;
  ```
- `parse_request` is pure. It checks length first (1024 for a command or `info`, `MAX_TRANSFER_HEADER_LEN` when `op` is `push` or `pull`; a payload over 1024 without a transfer `op` is `TooLong`), that the first byte is `{`, reads `op` (absent → command), then parses the one struct strictly. `seq >= 1`; a command's timeout in range as today; a path is non-empty, at most `MAX_TRANSFER_PATH_LEN` bytes, without NUL; `size <= MAX_TRANSFER_SIZE` else `TooLarge`.

- [ ] **Step 1:** Failing tests: `a_header_without_op_is_a_command` (today's command header parses to `Request::Command` with equal fields); `each_op_parses_to_its_request`; `an_unknown_op_is_refused`; `an_unknown_field_is_refused_for_every_op`; `a_command_header_keeps_its_limit_of_1024` (1025 bytes → `TooLong`); `a_path_header_may_be_long_but_not_longer_than_32_kib`; `a_path_of_4096_bytes_of_control_characters_fits` (JSON-escaped, parses); `a_path_with_nul_or_empty_or_4097_bytes_is_refused`; `a_size_above_the_limit_is_refused`; `seq_zero_is_refused`; `every_failure_has_a_line_and_reads_back`; `encode_then_parse_gives_the_same_request`.
- [ ] **Step 2:** Run; expect compile failure, then red.
- [ ] **Step 3:** Implement. Move the header checks now in `reach-host/src/exec.rs::parse_header` here; leave a thin `parse_header` there until Task 4 replaces it.
- [ ] **Step 4:** Fuzz target `request_header` calling `parse_request` (replaces nothing; `exec_header` stays). Seeds: one valid header per op. Add to both workflow matrices and to the fuzz list in `testing.md` and threat 13.
- [ ] **Step 5:** Gates; commit `feat(reach-proto): name transfers and information in the channel header`.

### Task 2: Audit records (`reach-audit`)

**Files:**
- Modify: `crates/reach-audit/src/record.rs`, `crates/reach-audit/tests/log.rs`, `fuzz/seeds/audit_log/`
- Modify: writers' call sites only as far as the changed field needs (`reach-host/src/connection.rs`, `reach-client/src/ssh.rs`)

**Interfaces:**
- Produces, added to `Record`:
  ```rust
  TransferStarted { seq: u64, direction: Direction, path: String, force: bool },
  TransferFinished { seq: u64, result: TransferResult, size: u64, sha256: String },
  InfoSent { seq: u64 },
  // reach_audit:
  pub enum TransferResult { Done, Replaced, Failed(Failure) }   // serde: "done" | "replaced" | {"failed": "<reason>"}
  ```
- Changes `SessionOpened.elevated` from `bool` to `Option<bool>` (`null` = unknown). The host writes `Some(..)`, the helper `None` (REACHSHELL-10).
- `size` and `sha256` of a failed transfer are what was received or sent so far (`sha256` of those bytes).

- [ ] **Step 1:** Failing tests: `a_transfer_and_information_are_recorded_and_verify`; `the_helper_does_not_claim_to_know_elevation` (helper-side opened record serialises `"elevated":null`); `a_log_from_before_this_change_with_a_boolean_still_verifies`; update the golden log test with one record of each new kind.
- [ ] **Step 2–4:** Red, implement, green. Seeds for the fuzz target with each new record.
- [ ] **Step 5:** `overview.md` record list made true. Commit `feat(reach-audit): record transfers and requests for information`.

### Task 3: File work of a transfer (`reach-transfer`, new crate)

**Files:**
- Create: `crates/reach-transfer/Cargo.toml`, `src/lib.rs`, `src/incoming.rs`, `src/outgoing.rs`, `src/stream.rs`, `src/platform/{mod,unix,windows}.rs`, `tests/files.rs`
- Modify: workspace `Cargo.toml`, `overview.md` (crate list, dependency direction: depends on `reach-proto` only; used by `reach-host` and `reach-client`)

**Interfaces:**
- Produces (all blocking; callers use `spawn_blocking`):
  ```rust
  pub struct Incoming { /* the file beside the target */ }
  impl Incoming {
      /// Refuses now what can be refused now: no parent, a directory at the target,
      /// an existing target without `force`.
      pub fn create(target: &Path, force: bool) -> Result<Self, Failure>;
      pub fn write(&mut self, block: &[u8]) -> Result<(), Failure>;      // hashes as it writes
      /// Size and hash must match, then the rename. `Ok(true)` if something was replaced.
      pub fn commit(self, size: u64, sha256: &[u8; 32]) -> Result<bool, Failure>;
      pub fn written(&self) -> (u64, [u8; 32]);                           // for the failed record
  }   // Drop removes the beside-file.
  pub struct Outgoing { /* an open regular file */ }
  impl Outgoing {
      pub fn open(path: &Path) -> Result<Self, Failure>;                  // regular file, size <= limit
      pub fn size(&self) -> u64;
      pub fn read(&mut self, block: &mut [u8]) -> Result<usize, Failure>; // Mismatch if it ends early or grows past size
      pub fn finish(self) -> [u8; 32];
  }
  pub fn resolve(base: &Path, named: &str) -> PathBuf;                    // relative → under base; nothing expanded
  // stream.rs, pure:
  pub struct Credit { /* blocks sent or received, acknowledged */ }
  impl Credit { pub fn new(size: u64) -> Self; pub fn may_send(&self) -> u64 /* bytes */;
                pub fn sent(&mut self, bytes: u64); pub fn acknowledged(&mut self, acks: usize) -> Result<(), Failure>;
                pub fn received(&mut self, bytes: u64) -> Result<usize /* acks now due after writing */, Failure>; }
  ```
- Beside-file: `tempfile::Builder` with prefix `.reachshell-`, suffix `.part`, 16 random characters, created in the target's directory (mode 0600 on Unix, `create_new`). The directory is opened once and the beside-file and the rename are made relative to it where the platform allows (`rustix` `openat`/`renameat` on Unix) so that a swapped parent cannot redirect them.
- Rename: without `force`, one that does not replace (`renameat2 RENAME_NOREPLACE` on Linux, `renamex_np RENAME_EXCL` on macOS, `persist_noclobber`/`MoveFileExW` without replace on Windows); where the system has none, hard-link then unlink. With `force`: plain rename; on Unix first copy the lower nine permission bits of an existing regular target to the beside-file. A link at the target is replaced. A directory, or on Windows a link or junction to one, is `IsADirectory`.
- OS errors map to `Failure` (`NotFound`, `Denied`, `NoSpace`, else `Io`).

- [ ] **Step 1:** Failing tests in `tests/files.rs` (temp directories, no network): `a_file_arrives_whole_under_its_name`; `nothing_is_at_the_target_before_commit`; `a_wrong_hash_leaves_no_file_and_no_beside_file`; `a_wrong_size_leaves_no_file` (short and long); `dropping_removes_the_beside_file`; `an_existing_target_is_refused_without_force` (file, link, dangling link); `a_target_that_appears_during_the_transfer_is_not_replaced_without_force`; `force_replaces_a_file_and_keeps_its_permission_bits_but_not_setuid` (Unix); `force_replaces_a_link_and_leaves_what_it_pointed_to` (content of the pointee unchanged); `a_directory_is_never_replaced`; `a_missing_parent_is_said`; `the_parent_swapped_for_a_link_does_not_redirect_the_file` (Unix: rename the parent away and plant a link after `create`; the committed file is in the original directory); `a_new_file_is_for_its_owner_only` (Unix); `only_a_regular_file_is_sent` (directory, FIFO on Unix → `NotAFile`); `a_file_over_the_limit_is_not_opened`; `a_file_that_shrinks_while_read_is_a_mismatch`; `a_relative_name_is_under_the_base_and_nothing_is_expanded` (`~`, `$HOME`, `..` kept as written). Unit tests of `Credit`: `sixteen_blocks_may_be_on_the_way_and_no_more`; `a_short_last_block_is_acknowledged`; `more_than_was_allowed_is_an_overrun`; `more_acknowledgements_than_blocks_is_a_mismatch`; `a_size_of_zero_needs_no_acknowledgement`.
- [ ] **Step 2–4:** Red, implement, green on all three systems (CI).
- [ ] **Step 5:** Commit `feat(reach-transfer): write a file beside its target and rename it when it is whole`.

### Task 4: Host — transfers and information on a channel (`reach-host`)

**Files:**
- Create: `crates/reach-host/src/transfer.rs`, `crates/reach-host/src/info.rs`
- Modify: `src/ssh.rs`, `src/channels.rs`, `src/connection.rs`, `src/exec.rs`, `src/events.rs`, `src/lib.rs` (`fuzzing`), `src/runner/platform/*` (list of shells, release string), `Cargo.toml`
- Test: `crates/reach-host/tests/transfers.rs`, additions to `tests/host.rs`

**Interfaces:**
- Consumes: Task 1 `parse_request`, Task 2 records, Task 3 `Incoming`/`Outgoing`/`Credit`/`resolve`.
- Produces:
  ```rust
  // events.rs
  TransferStarted { seq: u64, direction: Direction, path: String, size: Option<u64>, force: bool },
  TransferFinished { seq: u64, result: TransferResult, size: u64, sha256: String },
  InfoSent { seq: u64 },
  // runner
  pub fn shells() -> Vec<Shell>;          // those `Os::executable` finds
  pub fn host_info(elevated: bool) -> HostInfo;
  ```
- `exec_request` dispatches on `Request`. A command goes the way it goes today. `Push`: channel state `Receiving`; `Handler::data` only hands bytes to the transfer's task through a bounded queue of `MAX_UNACKED_BLOCKS` blocks and fails the transfer with `Overrun` when the queue is full (it never waits); the task writes through `Incoming` in `spawn_blocking`, sends `ACK`s and the result through the session `Handle`. `Pull`: the task reads through `Outgoing` and sends under `Credit`, fed by the `ACK`s that `Handler::data` passes on. `Info`: answers one JSON `HostInfo` on stdout, exit status 0.
- Order for a transfer, as for a command: audit *started* → event *started* (must arrive, 5 s) → work → audit *finished* → event *finished* → result on the wire. A refusal that is known before work (exists, no parent, not found, too large) still gets all four.
- The remote path is resolved with `resolve(working_directory(), path)`.
- A transfer holds its place until its task ends; session end drops the task, which drops `Incoming` (beside-file removed).
- `weight()` counts the path bytes of `TransferStarted`.

- [ ] **Step 1:** Failing tests (`tests/transfers.rs`, with the crate's existing raw client helpers): `a_push_arrives_and_is_shown_and_logged`; `a_pull_is_sent_and_shown_and_logged`; `a_push_before_approval_runs_nothing` (channel refused as for a command); `a_push_with_a_wrong_hash_leaves_nothing_and_says_mismatch`; `a_push_cut_short_leaves_nothing` (EOF early; channel close early); `a_push_with_more_bytes_than_stated_fails`; `a_sender_that_ignores_acknowledgements_is_failed_and_memory_stays_bounded` (send 17+ blocks while the disk task is held by a test seam: `Overrun`, queue never above 16); `a_transfer_without_progress_for_sixty_seconds_fails_and_frees_its_place` (paused time, both directions); `the_ninth_channel_is_refused_also_when_transfers_hold_places`; `a_transfer_number_must_rise_like_a_command_number`; `disconnect_in_the_middle_removes_the_beside_file`; `information_names_version_system_user_elevation_and_shells`; `refused_transfers_count_as_refusals_no_more_than_commands_do` (the 64 limit unchanged); `the_audit_log_failing_ends_the_session_during_a_transfer`.
- [ ] **Step 2–4:** Red, implement, green.
- [ ] **Step 5:** `overview.md`: "One transfer on the wire" beside "One command on the wire"; line 37 made true; events list. `threat-model.md`: threats 13, 18, 21–23 as touched; limits. Seams table if a seam was added. Commit `feat(reach-host): receive and send one file on a channel, and say what this computer is`.

### Task 5: Live view (`reach-term`)

**Files:**
- Modify: `crates/reach-term/src/view.rs`, `src/screen.rs`
- Test: `crates/reach-term/tests/view.rs`

**Interfaces:**
- Consumes: Task 4 events.
- Lines (constants): `Transfer {seq}, to this computer ({size}):` / `Transfer {seq}, from this computer:`; the path as an *exact* block with the command markers' rules (odd spaces and carriage returns shown, bidi isolated, wrapped by the program); `(transfer {seq} finished: written, SHA-256 {hash})`, `…: replaced the file that was there, SHA-256 …`, `…: sent {size}, SHA-256 …`, `(transfer {seq} failed: {reason line})`; `The helper asked what kind of computer this is.` Sizes in B/KiB/MiB with one decimal. The hash is shown whole.
- `screen.rs`: all three are `Entry::Must`; `weight` counts the path.

- [ ] **Step 1:** Failing tests: `a_transfer_is_shown_with_direction_size_and_path`; `a_path_with_controls_bidi_and_odd_spaces_is_shown_like_command_text` (same expectations as the command-text test for the same string); `a_long_path_is_wrapped_by_the_program_with_markers`; `a_replaced_file_is_said_to_be_replaced`; `a_failed_transfer_names_its_reason`; `a_transfer_that_cannot_be_shown_within_ten_seconds_ends_the_session` (existing mechanism, new entry kind); `a_request_for_information_is_one_line`.
- [ ] **Step 2–4:** Red, implement, green.
- [ ] **Step 5:** `overview.md` "what the terminal shows"; threat 24. Commit `feat(reach-term): show each transfer and each request for information`.

### Task 6: Helper core — transfers, information, local requests (`reach-client`)

**Files:**
- Create: `crates/reach-client/src/transfer.rs`
- Modify: `src/ssh.rs`, `src/ipc/frame.rs`, `src/ipc/server.rs`, `src/ipc/client.rs`, `src/audit.rs`, `Cargo.toml`, `fuzz/seeds/ipc_frame/`
- Test: `crates/reach-client/tests/client.rs`, `tests/ipc.rs`

**Interfaces:**
- Consumes: Tasks 1–3.
- Produces:
  ```rust
  impl ActiveSession {
      pub async fn push(&self, local: &Path, remote: &str, force: bool) -> Result<Transferred, TransferError>;
      pub async fn pull(&self, remote: &str, local: &Path, force: bool) -> Result<Transferred, TransferError>;
      pub async fn info(&self) -> Result<HostInfo, ExecError>;
  }
  pub struct Transferred { pub size: u64, pub sha256: String, pub replaced: bool }
  pub enum TransferError { NotActive, Lost, Refused, AuditLog, Local(Failure), Remote(Failure) }
  // ipc/frame.rs
  Request::Push { local: PathBuf, remote: String, force: bool }, Request::Pull { remote: String, local: PathBuf, force: bool }, Request::Info
  Reply::Transferred { size: u64, sha256: String, replaced: bool }, Reply::Failed { local: bool, reason: Failure }, Reply::Info { info: HostInfo }
  ```
- `local` must be absolute (the CLI makes it so); otherwise `BadRequest`.
- `push`: `Outgoing::open` first; a local failure takes no number and writes no record. Then number + *started* record + header under the `last_seq` lock, as `announce` does; send under `Credit`; *finished* record.
- `pull`: `Incoming::create(local, force)` first (local refusal: no number, no record). Read the 8 size bytes; above `MAX_TRANSFER_SIZE` → fail with `TooLarge` before writing; write blocks, acknowledge each after it is on disk, `commit` with the host's hash. The local path comes from the request only; nothing the host sends names a file.
- Idle limit and failure mapping as in Global Constraints. A lost session mid-transfer drops `Incoming`.
- Requests run in their own task like `Exec`, so a transfer outlives the command that asked for it. Time limit of the IPC client for them: none beyond the session's own.
- **Debt (REACHSHELL-27):** when appending to the helper's audit log fails, the session ends (`Phase::Ended(Lost, "the audit log could not be written")`), instead of every later command failing.
- **Debt (REACHSHELL-9):** the local server keeps one of its connection places for `Disconnect`; `open_channel` attempts that wait for the host are bounded at `MAX_CONCURRENT_COMMANDS`.

- [ ] **Step 1:** Failing tests: `a_push_sends_size_content_and_hash_and_records_both_ends`; `a_pull_writes_only_the_named_local_path`; `a_pull_larger_than_the_limit_writes_nothing` (host states 512 MiB + 1); `a_pull_whose_hash_is_wrong_leaves_no_file`; `a_pull_with_more_or_fewer_bytes_than_stated_leaves_no_file`; `a_host_that_sends_without_waiting_for_acknowledgements_is_failed`; `an_existing_local_file_is_refused_before_anything_is_sent_and_takes_no_number`; `a_missing_local_file_takes_no_number`; `a_lost_session_in_the_middle_removes_the_beside_file`; `information_is_passed_on_as_the_host_said_it`; `an_audit_log_that_cannot_be_written_ends_the_session` (remove the log, next command: session ended, `wait`/`exec` say why); `disconnect_gets_through_when_every_other_place_is_taken`; frame tests for the new requests and replies, including `a_relative_local_path_is_a_bad_request` and unknown fields refused.
- [ ] **Step 2–4:** Red, implement, green. New `ipc_frame` seeds.
- [ ] **Step 5:** `overview.md` session process and IPC list; threat 9, 10, 11. Commit `feat(reach-client): transfer one file and ask what the host is`.

### Task 7: Commands `push`, `pull`, `info` (`reachshell`)

**Files:**
- Create: `crates/reachshell/src/cmd/transfer.rs`, `src/cmd/info.rs`
- Modify: `src/cli.rs` (also the hand-written `known` list), `src/cmd/mod.rs`
- Test: `crates/reachshell/tests/cli.rs`

**Interfaces:**
- `reachshell push [-s NAME] [--force] <LOCAL> <REMOTE>`, `reachshell pull [-s NAME] [--force] <REMOTE> <LOCAL>`, `reachshell info [-s NAME] [--json]`.
- The local path is made absolute against the current directory, without resolving links.
- Output on success, stdout, one line: `sent <LOCAL> to <REMOTE> (<size>, SHA-256 <hash>)` / `received <REMOTE> as <LOCAL> (…)`, with `, replacing the file that was there` when so. Failure: stderr `reachshell: <reason line> (on this computer|on the host)`, exit 1. Session errors as `exec`: exit 125.
- `info`: `key: value` lines in the order of `HostInfo`; shells comma-separated; a missing release is left out. `--json`: the object on one line.

- [ ] **Step 1:** Failing tests (real binary, as the existing CLI tests): `push_then_pull_gives_back_the_same_bytes`; `push_refuses_an_existing_remote_file_with_exit_1_and_force_replaces_it`; `pull_refuses_an_existing_local_file_with_exit_1`; `a_relative_local_path_is_taken_from_the_current_directory`; `info_prints_what_the_host_said_and_json_is_one_object`; `push_without_a_session_exits_125`; `the_new_commands_are_known_to_the_command_line_check`.
- [ ] **Step 2–4:** Red, implement, green.
- [ ] **Step 5:** `overview.md` exit codes; `README.md` state. Commit `feat(reachshell): push, pull and info`.

### Task 8: `sessions`, and a session that ended unseen says why

**Files:**
- Create: `crates/reachshell/src/cmd/sessions.rs`, `crates/reach-client/src/ipc/note.rs`
- Modify: `crates/reach-client/src/daemon.rs`, `src/ipc/path.rs`, `crates/reachshell/src/cli.rs`, `src/cmd/{mod,connect,wait,exec}.rs`
- Test: `crates/reach-client/tests/ipc.rs`, `crates/reachshell/tests/cli.rs`

**Interfaces:**
- Produces:
  ```rust
  impl LocalSockets {
      pub fn leave_note(&self, name: &str, kind: ErrorKind, message: &str) -> io::Result<()>;
      pub fn take_note(&self, name: &str) -> Option<(ErrorKind, String)>;     // reads and removes
      pub fn notes(&self) -> Vec<(String, ErrorKind, String)>;                 // reads, does not remove
      pub fn clear_old_notes(&self, older_than: Duration);
  }
  ```
- The note is a file `<name>.ended` in the sessions directory (owner only), one JSON line; on Windows in the directory the device key is in, under `sessions/`. Written by the session process when it ends for any reason but `Disconnect`. The message is the fixed English line of the reason, never text from the host.
- `resolve` with a name that has no live session and a note: the command prints `reachshell: session "<name>" ended: <message>` and exits with the code that reason has for `wait` (1 for refused, else 125), then the note is gone. Without `-s`, with no live session and exactly one note: the same.
- `reachshell sessions [--json]`: one line per live session `NAME  pending  code 123 456` / `NAME  active`, then one per note `NAME  ended  <message>`; listing removes the notes it showed. No session and no note: `no sessions`, exit 0.
- `connect` calls `clear_old_notes(ENDED_NOTE_MAX_AGE)` and removes a note of the name it takes.
- The lock file of a session stays; the help text of `sessions` says in one sentence that `<name>.lock` files are kept on purpose.

- [ ] **Step 1:** Failing tests: `a_refusal_nobody_waited_for_is_said_by_the_next_command` (deny with no `wait` connected; then `wait` prints the reason, exit 1; a second `wait` says no session); `a_lost_session_is_said_once`; `disconnect_leaves_no_note`; `sessions_lists_pending_with_its_code_then_active_then_ended`; `sessions_with_nothing_says_so_and_exits_0`; `a_note_older_than_a_day_is_cleared_by_connect`; `a_note_is_readable_by_its_owner_only` (Unix); `a_note_holds_no_text_from_the_host`.
- [ ] **Step 2–4:** Red, implement, green.
- [ ] **Step 5:** `overview.md` (session process, line 112 on a past refusal); threat 10, 11. Commit `feat(reachshell): list sessions, and say why one ended unseen`.

### Task 9: `audit compare`

**Files:**
- Create: `crates/reach-audit/src/compare.rs`
- Modify: `crates/reach-audit/src/lib.rs`, `crates/reachshell/src/cli.rs`, `src/cmd/audit.rs`
- Test: `crates/reach-audit/tests/compare.rs`, `crates/reachshell/tests/cli.rs`, and `crates/reach-e2e/tests/e2e.rs` (replace the hand comparison in `both_audit_logs_verify_and_agree_per_command` by `compare`)

**Interfaces:**
- Produces:
  ```rust
  pub fn compare(mine: &Verified, theirs: &Verified) -> Result<Comparison, CompareError>;
  pub struct Comparison { pub differences: Vec<Difference>, pub notes: Vec<Note> }
  pub enum CompareError { SameSide, OtherSession, NoOpening }
  pub enum Difference { Keys, VerificationCode, OnlyOn { side: Side, seq: u64 }, Text { seq: u64 }, Exit { seq: u64 },
                        Output { seq: u64, stderr: bool }, Path { seq: u64 }, Direction { seq: u64 },
                        Content { seq: u64 }, Kind { seq: u64 } }
  pub enum Note { NotClosed { side: Side }, RefusedBeforeText { seq: u64 }, CutShort { seq: u64 }, NotKept { seq: u64 } }
  ```
- Honest differences (not reported; each named in `overview.md`): time and order; `shell` `"default"` against a resolved shell; `elevated` `null` against a value; version; closing reason; label (the host's is sanitised). Exits agree when equal, or when either side has `Killed`/`TimedOut`/`Code(124|125)` (then output hashes are not compared → `Note::CutShort`). A command only in the helper's log whose helper exit is `Code(125)` or `Killed` → `Note::RefusedBeforeText`; any other record on one side only → `Difference::OnlyOn`. A transfer both sides call failed → `Note::CutShort`, sizes and hashes not compared. A `FromHost` transfer the host has as done and the helper as failed → `Note::NotKept`. Done on both sides: path, direction, size and hash must be equal.
- CLI: `reachshell audit compare <MINE> <THEIRS>`: verifies both first (a broken file: exit 2, naming which). Prints `the logs agree (N commands, M transfers)` and the notes, exit 0; or each difference on a line, exit 1.

- [ ] **Step 1:** Failing tests, each building two logs with the writer: `two_honest_logs_agree`; `a_changed_command_text_is_a_difference`; `a_changed_output_is_a_difference`; `a_command_missing_on_the_helper_side_is_a_difference`; `a_command_the_host_never_had_and_the_helper_saw_refused_is_a_note`; `a_killed_command_with_different_output_is_a_note_not_a_difference`; `a_transfer_with_another_hash_is_a_difference`; `a_pull_the_helper_did_not_keep_is_a_note`; `two_logs_of_one_side_or_of_two_sessions_cannot_be_compared`; `another_key_or_code_is_a_difference`; CLI: exit codes 0, 1, 2 and the lines.
- [ ] **Step 2–4:** Red, implement, green.
- [ ] **Step 5:** `overview.md` line 149 and threat-model line 14 made true. Commit `feat(reach-audit): compare the two logs of a session`.

### Task 10: An audit directory others can write to is refused for every user

**Files:**
- Modify: `crates/reach-host/src/platform/unix.rs`, `crates/reachshell/src/paths.rs`, `crates/reach-client/src/audit.rs` or its platform module
- Test: beside the existing owner/mode tests; `crates/reachshell/tests/cli.rs`

**Interfaces:**
- Unix, not root: an audit directory (default or `--audit-dir`/variable) must be a directory, not a link, owned by the user, and not writable by group or others; the refusal names the directory and the reason, as root's does. A missing one is created 0700 as today. Windows: unchanged (said in threat 16).
- Root's whole-path rule is untouched.

- [ ] **Step 1:** Failing tests: `an_audit_directory_others_can_write_in_is_refused_for_a_user_too`; `one_of_another_owner_or_a_link_is_refused`; `a_private_one_is_used`; CLI: `host` and `connect` exit non-zero with the directory and reason.
- [ ] **Step 2–4:** Red, implement, green.
- [ ] **Step 5:** Threat 16. Commit `fix: refuse an audit directory that others can write in, for every user`.

### Task 11: Full-stack tests, invariant 9, documents

**Files:**
- Modify: `crates/reach-e2e/tests/{e2e,invariants,adversarial}.rs`, `crates/reach-e2e/src/{rig,raw_ssh}.rs`
- Modify: `docs/architecture/threat-model.md` (invariant 9, threat 9), `docs/architecture/overview.md`, `GLOSSARY.md`, `README.md`, `docs/engineering/testing.md`

- [ ] **Step 1:** `e2e.rs`: `a_file_goes_to_the_host_and_comes_back_the_same` (through relay, host core, helper; both logs `compare` clean); `info_and_sessions_through_all_three_roles`.
- [ ] **Step 2:** `invariants.rs`: `invariant_9_a_transfer_writes_only_its_named_path_and_only_whole`, cases each asserting target absent or unchanged and no `.reachshell-*.part` left, in both directions: content cut short; one byte altered (through `Mitm` this must already fail SSH — so alter at the raw client / a hostile host stub instead); longer than stated; hash wrong; a link planted at the target during the transfer (`--force`: link replaced, pointee untouched; without: refused); the session ended mid-way by each side; a `pull` whose stated size is over the limit; a hostile host that sends a path-like name in its answer (nothing but the named local path exists afterwards). Sabotage each guard once and note the observed failure.
- [ ] **Step 3:** `adversarial.rs`: `a_transfer_survives_or_fails_cleanly_at_each_drop_point` (extend `drop_at_each_step`); `eight_transfers_at_once_and_the_ninth_is_refused`; `a_transfer_through_a_slow_link_finishes` (no 60 s failure while bytes move); `hostile_file_content_is_delivered_as_bytes`.
- [ ] **Step 4:** Documents: invariant 9 with its test names; threat 9 without "comes in milestone 2"; every "milestone 2" future tense in `overview.md`, `threat-model.md`, `README.md` made present; glossary entry *Transfer* extended by "written whole or not at all"; testing.md layers table.
- [ ] **Step 5:** Gates; CI green on three systems and fuzz. Commit `test(reach-e2e): transfers through all three roles, and invariant 9`.

## After the tasks

Whole-branch review on the most capable model, plus a read-only second review; real machines: Windows VM and Linux container (push and pull of a small and a 300 MiB file in both directions, `--force`, a locked target on Windows, `info`, `sessions` after a refusal, `audit compare` of real logs); then the pull request.
