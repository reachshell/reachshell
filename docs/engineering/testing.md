# Testing

This is a tool that hands out remote command execution. Tests are how we know the security invariants hold after every change, on every platform.

## Test-first

Work proceeds red, green, refactor: write a test that fails for the right reason, make it pass with the least code, then tidy. A change without a test that would have failed before it is incomplete. For a bug, the work starts with the test that reproduces it. How the failure is kept is under "Rules".

## Layers

| Layer | What it covers | Where | Runs |
|---|---|---|---|
| Unit | Pure logic: invite and setup text codecs, frame format, verification code, log chaining, state machines | `#[cfg(test)]` beside the code | every push |
| Property | Round-trips and invariants over generated input (`proptest`): `decode(encode(x)) == x`, decoders reject or accept but never panic, a log with any record altered fails verification | beside the code | every push |
| Component | One crate against in-memory fakes: host core over a duplex stream, relay with fake sockets, session process over in-memory IPC | `crates/*/tests/` | every push |
| End-to-end | Relay, host and helper together in one process over loopback, real SSH, real child processes, files both ways, both audit logs compared | `crates/reach-e2e/tests/e2e.rs` | every push, all three OS |
| Security invariants | One named test per invariant in the [threat model](../architecture/threat-model.md) | `crates/reach-e2e/tests/invariants.rs`; for the app, `invariant_*` in `crates/reach-e2e/tests/app.rs` (1, 5, 6 and 7: no approval without the typed code, the code on no screen before it is typed, a window that hangs or is away, closing the window, the access token) | every push, all three OS (invariant 10, `invariant_10_a_lower_integrity_client_cannot_open_the_session_pipe`, is one of Windows and runs there only; invariant 11, `invariant_11_an_elevated_host_runs_what_it_wrote_with_a_shell_of_the_system` in `crates/reach-e2e/tests/elevated.rs`, needs an elevated process there and skips itself by the rule for `as_elevated_…`; two more of its family, `invariant_11_…` beside the code of `reach-host`, ask as an elevated host asks and need no elevation, so they do their checks on every Windows machine) |
| Adversarial | A hostile peer in each position: lying relay, wrong host key, wrong secret, key-exchange downgrade, oversized lengths, second helper, replayed invite, connection cut at every protocol step and at given bytes of a transfer, a link that is slow, every place taken, content that looks like the protocol | `crates/reach-e2e/tests/adversarial.rs` | every push |
| Fuzz | Every parser of this workspace that reads bytes from outside: invite, setup text, relay path, headers and plain requests, helper label, authentication password, command header, channel header of every operation, IPC frames, note of an ended session, audit log, the access list in which Windows gives out integrity labels (`access_list`); and the step from untrusted text to what a screen shows (`shown_text`) (`cargo-fuzz`) | `fuzz/` | 60 s per target per push, 30 min nightly, Linux only |
| Platform | Shell selection, quoting, exit codes, encodings, process-tree kill, file permissions, per OS | `crates/reach-host/tests/` | every push, all three OS |
| App | `reach-app`, the app without its window. Its screens as plain state transitions (event in, view model out). Its driver over a real host core with a helper of the test, on a paused clock: events, ticks and the end of a host, whatever the window does, and also if the driver itself fails. Driver and screens over a relay, with the real helper and real processes. Its settings on a real disk, in a directory of the test (`tests/settings.rs`): links, pipes, rights, leftovers, two that write at once. No pixel tests. | `crates/reach-app`, `crates/reach-e2e/tests/app.rs` | every push, all three OS |
| Drawn window | `reach-gui`: every screen drawn at the smallest size of the window in both languages, and a person's clicks and keys on it, with `egui_kittest`: no window, no renderer, no pixels. The tests look at the tree for screen readers (which controls, their names, enabled or not, the focus) and at the painted texts (their words and places); a table written from the design has what each screen must say. Of the field for the setup text they look at everything the toolkit keeps or hands out for a letter of it. For the rows of the live view they count what was asked for, made and painted, scroll as a person does, and compare places before and after. No test opens a window or a file manager: the window is built with what shows a folder, and a test build has a refusal in the place of the real one (`a_test_build_has_no_file_manager`; `other_programs_are_reached_only_from_the_app_itself` in `tests/manifest.rs`). | `crates/reach-gui/src/draw/`, `crates/reach-gui/tests/support/` | every push, all three OS |
| Life of the app | How the app ends. The window over its driver, drawn by `egui_kittest` (`src/app/tests.rs`): what it reports, copies and is told, and when it closes. What follows the window, with a function in the place of the toolkit and a real host whose events come from the test (`src/lib.rs`, `src/life.rs`). Unix: two helper programs with the app's driver, its host core and its ways to end, and no window; the test is relay and helper, and looks at the processes of a command after an exit, a panic and each signal; one program has a host that does not close, for the second signal. Windows: a helper program starts the app as a double-click does, without a console, and reads and closes the box it shows. | `crates/reach-gui/src/`, `crates/reach-gui/tests/{life,program}.rs`, `crates/reach-gui/examples/` | every push, on their systems |
| Command line | What "Set up command line" writes and removes, in a directory of the test (`tests/command_line.rs`, `src/command_line.rs`), and from the buttons to the disk and back (`src/settings.rs`). Windows: the search path in a key of the registry of the test's own, below `HKCU\Software`, which is removed after it (`src/platform/windows.rs`). No test touches the real search path, a file of a shell or a home directory. | `crates/reach-gui/` | every push, all three OS |
| Source rules | What no behaviour shows for every place: the lints of the crates, what the window may name | `crates/reach-e2e/tests/manifests.rs`, `crates/reach-gui/tests/manifest.rs` | every push |
| Forbidden calls | `spawn_blocking` in each of the six forms that tokio 1.55 has in our build, outside the one function that drops its error, which quotes a panic, and two places with an `expect` and its reason (`disallowed-methods` in `clippy.toml`). A new version of tokio can bring another form: look when it is raised. Test files allow it for themselves. The errors of other tasks are not covered. | `cargo clippy` | every push, all three OS |
| CLI | The executable's arguments, output and exit codes | `crates/reachshell/tests/` | every push |

## Rules

- **Invariants are tested by name.** Each numbered invariant in the threat model has a test in `invariants.rs` (11: in `elevated.rs`) whose name contains its number (`invariant_1_no_channel_before_approval`), through the full stack; component tests of the same invariant carry the number too. Adding an invariant adds a test in the same change.
- **Failure paths are first-class.** For each step of the connection sequence there is a test where that step fails or the connection drops there, asserting the invite is in the state the overview defines for that step ("When an invite is spent") and no process survives.
- **Deterministic.** No sleeps as synchronisation, no fixed ports, no dependence on the network. Time is paused and advanced; ports are assigned by the OS; randomness in tests is seeded. The exception is what involves real processes, which live by the real clock: `reach-e2e` and the tests of the executable poll until a process is gone and wait out real command timeouts (8 seconds, 30 on Windows), every wait bounded. A test that moves the clock while real work goes on (disk, sockets, processes) stops it at the bound it checks and waits in real time, so that the clock measures the timers of the product and not the machine.
- **Real shells on real platforms.** Command execution is tested against the actual shells on each CI runner, including output that is not UTF-8, very large output, commands that ignore termination, and commands that spawn grandchildren.
- **Secrets stay out of logs**, checked: an end-to-end test runs a full session with known secret values and searches every diagnostic log and error message for them.
- **Tests that need real root** are named `as_root_…`, run only where `REQUIRE_ROOT_TESTS` is set and are otherwise skipped visibly, as root too; their own CI step on Linux sets it (`sudo`) and fails if none ran. That of `reachshell` checks the directories of the system, refuses to run where those exist already and removes them afterwards; that of `reach-gui` checks that the app refuses. The other tests of the executable give it places by `REACHSHELL_` variables, which root does not read: they skip themselves, visibly, as root.
- **Tests that need an elevated process** (Windows) are named `as_elevated_…`, and the test of invariant 11 is one of them under its own name. Elsewhere they skip themselves, visibly, and pass; where `REQUIRE_ELEVATED_TESTS` is set they fail instead. A CI step on Windows, whose runner is elevated, sets it, and fails if none ran or if one did not say `as elevated: checked`. A session over OpenSSH as an administrator is elevated too; one as a standard account has medium integrity, which is a way to run the tests that want no elevation (seen on Windows 11, VM, 2027-01-01, where `invariant_11_…` of `reach-host`, `a_command_gets_the_environment_of_the_host_as_it_is` and `the_hosts_of_the_app_itself_hold_a_session` passed so). Two tests of `reach-gui` run only where the variable is set, and skip themselves, visibly, in any other elevated process: for a moment they change which program Windows starts for this user (`as_elevated_a_planted_…`). Their keys must not be there before, are removed one by one by name, and are volatile, so that those of a test that was killed do not outlast the sign-in. Two tests do the opposite and skip themselves, visibly, where the process is elevated, and so on CI: `command_files_stay_in_the_profile_when_temp_is_redirected` in `reach-host` and `the_hosts_of_the_app_itself_hold_a_session` in `reach-e2e`. Nothing moves the command files of an elevated host out of the real profile, which no test writes into. So `Runner::new()` as an elevated host runs it, which makes the folder at its usual place, runs in no test of CI: that is a manual step on Windows, a whole session with an app that was restarted as administrator (done on the VM on 2027-01-01, at `0226a61`). What stands for a program that is not elevated is a thread or a process one integrity level down: a thread with a lowered token where `unsafe` is allowed, in the tests of a `platform` module, and elsewhere a copy of the test program whose file is labelled Medium with `icacls`.
- **A fuzz finding becomes a unit test** with the offending input, committed with the fix.
- **Every guard is seen to fail without its test.** A guard is a check whose only purpose is to refuse, bound or protect: an ownership check, a limit, a re-check after taking a lock, a refusal branch. Each has a test that is shown to fail when the guard is removed. The author shows this before review: remove or neutralise the guard, name the test that goes red, restore it; the change description or report lists guard → test → observed failure. A guard for which no such test can be written (a race too narrow to hit) says so in a comment at the guard and in the change description, with what was tried. Test-first covers what was thought of before writing; guards added while writing are exactly what it misses, and a green test proves nothing until it has been seen red against the thing it guards.
- **Red first is shown, not committed.** The test and the change that makes it pass are in one commit, so that no commit is red on purpose and `git bisect` can use each. The proof is the failing run on the author's computer, before the change or with it taken out again: the pull request quotes the test's name and its message. A test that can only fail on another system is pushed without the change to a throwaway branch `proof/<topic>`, never to the branch of the pull request. The pull request links the CI run and quotes the failure as well, since a run's log is not kept for ever, and the branch is deleted afterwards. Commits from before this rule stay as they are, some of them red.
- **Flaky means broken.** A test that fails intermittently is fixed or deleted the day it is noticed, never retried.

## Limits of the runners

The app for Linux is built on GitHub's `ubuntu-22.04` runner, for a glibc that is old enough (`prerelease.yml`). GitHub has jobs on it fail on purpose on days from 23 March 2027 on and retires it on 17 April 2027. Until then the job needs another home, such as a container of Ubuntu 22.04, or the app a newer minimum than glibc 2.35.

`reach-gui` is not among the crates that the nightly mutation run changes: it has about 950 places to change, and its tests take about a minute for each, which is more than the 350 minutes that a job may take. It needs its own split before it can join.

## End-to-end harness

`reach-e2e` runs the relay in-process on a port of 127.0.0.1, the host core and the helper over the real tunnel. Its library has what the hostile cases need: a relay of the test's own that can alter, record, replay, swallow or hold back bytes, or drop the connection after a given number of them (`Mitm`), an SSH client that sends exactly what it is told to (`RawSsh`, and `RawSession` with an approved session), a host that answers each request as the test says (`with_hostile_host`), a capture of every diagnostic line, a look at everything in a directory before and after, and checks that processes are gone. The capture is one for the whole test process; a test that moves much data and does not look at it leaves itself out (`logs::leave_out`), because another test searches all of it. The product crates have nothing built in for any of it.

They do have a few entry points that are public only for tests and fuzz targets, all `#[doc(hidden)]`:

| Entry point | For |
|---|---|
| `reach_host::HostHandle::live_command_tasks` | counting the tasks of commands |
| `reach_relay::RelayCore::usage` (and `Usage`) | counting what the relay holds |
| `reach_client::ipc::LocalSockets::{serve, serve_until}` | a session process inside the test |
| `LocalSockets::{request_timeout, stall_limit}` | shorter or longer limits on local clients |
| `LocalSockets::{endpoint_name, connect_raw}` | a client that does not follow the protocol |
| `reach_host::Runner::in_directory` | run directories under a parent of the test's own, which has to be as private as the usual one |
| `reach_host::HostConfig::command_files` | the same for a whole host; no test writes into the user's own directories |
| `reach_tunnel::{connect_with, register_with}` | another limit on reaching the relay |
| `reach_host::fuzzing::{exec_header, helper_label}`, `reach_relay::{parse_headers, plain_answer}`, `reach_client::ipc::frame::decode_reply`, `reach_client::ipc::parse_note`, `reach_audit::verify_reader`, `reach_transfer::fuzzing::labels_in` | fuzz targets |
| `reach_gui::testing::search_system_libraries_only` | a program that then asks for a planted library (Windows) |
| `reach_gui::testing::renderer_setup` | printing how the app sets up its renderer, with and without variables in the environment |
| `reach_gui::testing::set_up_command_line`, `reach_gui::testing::remove_command_line` | the copy of the command-line program and its removal, between two paths of the test. Neither comes near the search path |
| `reach_gui::testing::run_without_a_window` | the app's driver and ways to end, over the real hosts or the caller's, in a program that then exits or panics. It draws nothing and reports no frame, so the frame watch ends a session unless the caller plays the window. The app itself never calls it (`the_app_runs_only_behind_its_window`) |

The rule for adding one: only for what a test or fuzz target cannot reach through the public interface; `#[doc(hidden)]`; it reads or counts, or changes a limit that only the caller's own process lives with, and never switches off or goes around a check (authentication, approval, pinning, a size limit on input); and it is added to this table in the same change.

What holds a step of the product back is no such entry point. The seven there are, a disk that stands still under a transfer (`before_every_step_on_the_disk` in `reach-host`) and under a note (`LocalSockets::before_a_note` in `reach-client`), a process that was started and is not known to the runner yet (`Runner::before_a_group_is_known` in `reach-host`), a shell that is being looked for (`BEFORE_LOOK` in `reach-host`), a command file that is closed and not held yet (`BEFORE_HOLD`, there), one that is held and whose shell is not started yet (`BEFORE_SPAWN`, there), and the folder of an elevated Windows host that was checked and has nothing in it yet (`AFTER_CHECK`, there), are compiled under `cfg(test)` only, and their tests are inside those crates: no program and no other crate can have them.

## Fuzzing

`fuzz/` is a workspace of its own with its own lock file. It needs a nightly compiler and `cargo-fuzz`:

```
RUSTUP_TOOLCHAIN=nightly fuzz/run.sh invite 60
```

The script starts from the seeds committed in `fuzz/seeds/<target>/`, a few valid inputs each, and uses `fuzz/dicts/<target>.dict` where there is one: without them most targets never get past rejecting their input, and the checks behind a successful parse do not run. A new or changed format changes its seeds in the same change. What a run finds is kept in `fuzz/corpus/`, which is not committed.

Where a parser is not part of a crate's interface, the crate has a `#[doc(hidden)]` entry point for its target.

## CI

Every push: format, clippy, `cargo deny`, `cargo audit`, all test layers on Windows, macOS and Linux, short fuzz run (Linux). Nightly (`nightly.yml`): long fuzz run, dependency advisory check, the whole suite ten times on each system (five of them with every core busy), and a mutation run. A red main branch is the top priority.

Every push to main also builds the unsigned pre-release downloads (`prerelease.yml`): the command-line program by itself, and the app with the command-line program beside it. Every check is made on what comes out of the packed archive (for the command-line program by itself, on the files that are uploaded):

- *Every download* (`packaging/check-archive.sh`): it holds the files it should and no other, so no `reachshell-setup.txt`; `README.txt` says that the program is unsigned, what each system says about that and what each licence file is for, in the app's download also how to unpack it, what the person does after the setup text and what the helper does, and has no setup text in it; `SHA256SUMS` holds and lists every file. The programs start and say their version.
- *Windows*: the app is a window program and carries its version; the libraries that either program names are loaded from the system directory only, and neither needs the Visual C++ runtime.
- *macOS*: the bundle has no key that would hide the app, both programs are linked for the oldest macOS that it names, and the ad hoc signature holds, that of the program inside too.
- *Linux*: the app needs no glibc above 2.35 and no library but those of glibc and `libgcc_s`; without a display it says so and exits 2; on a display without a screen (Xvfb, `packaging/check-display.sh`) it stays up for 5 seconds and ends within 10 seconds of `SIGTERM` with exit code 0. The command-line program is static.

Nobody starts the app from a downloaded archive on a real desktop there: that is in the manual session below.

## Outside automated tests

- Before each release: a manual session on a freshly installed machine of each OS, following the user documentation exactly.
- An elevated host at its usual place, with `USERPROFILE` and `LOCALAPPDATA` planted in `HKCU\Volatile Environment` by a program without the rights, and elevated through the prompt: nothing of reachshell may appear at the planted place (done on the VM on 2027-01-01, at `0226a61`).
- The prompt of Windows at "Restart as administrator": no test can answer it. What is handed to Windows and what comes of each answer is tested with a function in the place of the call, and the call itself with `runas` in an elevated process, which is not asked, and with another verb. The programs that these tests start have no window (`Launch::hidden`, which the app never sets). Two of them plant in `HKCU\Software\Classes` what a program without the rights could, first see `Start-Process` of PowerShell fall for it, and then that the app's call does not (`as_elevated_a_planted_verb_is_passed_over`, `as_elevated_a_planted_class_is_passed_over`). That the prompt comes and names the app, also with those entries planted, and a yes and a no to it, belong to the manual session on Windows.
- Before 1.0: an external security review of the invite, rendezvous and approval design.

## The mutation run

`cargo-mutants` changes the code in small ways, one at a time (a condition turned round, a function that returns at once), and runs the tests of the changed crate, each night on Linux. A change that no test notices is listed in the run's summary and its `mutants-<crate>` file. Each one is either a guard or branch without a test, which gets its test, or a change that makes no difference a test could see, which gets a line in `.cargo/mutants.toml` saying why. The list is read after each run that changed it; it does not fail the run.

To try one crate at home: `cargo install --locked cargo-mutants@27.1.0`, then `cargo mutants -p reach-audit`. Code that is only built on Windows is left out, because the run is on Linux.
