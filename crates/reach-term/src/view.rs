//! The live view and the approval request as text.
//!
//! Every line is either one of the program's own, made of the constants below,
//! or a line of a block of untrusted text, which starts with a marker of the
//! block (see `sanitize`). The program's own lines never start with a marker.

use std::collections::BTreeMap;

use reach_audit::{Exit, TransferResult};
use reach_host::{ConnectorError, EndReason, HostEvent, SpendReason};
use reach_proto::exec::Shell;
use reach_proto::ids::DeviceKeyFingerprint;
use reach_proto::limits::MAX_LABEL_CHARS;
use reach_proto::transfer::{Direction, Failure};

use crate::sanitize::{Block, END_ISOLATE, ISOLATE, Markers, Marks, Utf8, columns, in_line};

/// Most bytes of one command's output, both streams together, that are shown.
/// Its text is always shown whole.
const OUTPUT_CAP: usize = 64 * 1024;

/// A command text longer than this is announced as unusually long.
const LONG_COMMAND: usize = 4096;

/// Most columns of one piece of the label.
const LABEL_WIDTH: usize = 56;

/// A label with more digits than this could spell out a verification code.
const MAX_LABEL_DIGITS: usize = 3;

const COMMAND_MARKERS: Markers = Markers {
    line: "> ",
    wrapped: ">+",
    returned: ">^",
    exact: true,
    name: false,
};
/// A path is shown like a command's text, and as one name.
const PATH_MARKERS: Markers = Markers {
    name: true,
    ..COMMAND_MARKERS
};
const STDOUT_MARKERS: Markers = Markers {
    line: "    ",
    wrapped: "   +",
    returned: "   ^",
    exact: false,
    name: false,
};
const STDERR_MARKERS: Markers = Markers {
    line: "  ! ",
    wrapped: "  !+",
    returned: "  !^",
    exact: false,
    name: false,
};

const WARNING: &str = "Only continue if you know the person helping you and asked for this help \
yourself. They will be able to run any command on this computer.";
const INVITE_INTRO: &str = "Send this invite to the person helping you:";
const INVITE_EXPIRY: &str = "It works once and expires in {n} minutes. Press Ctrl-C to stop.";

const REQUEST: &str = "A helper wants to connect.";
const LABEL_INTRO: &str = "Name the helper chose:";
const LABEL_NOTE: &str = "(not verified)";
const AI_NOTICE: &str = "Output from this computer will be sent to an AI service.";
const ELEVATED: &str =
    "This program has administrator rights: the helper can change anything on this computer.";
const DEVICE: &str = "Device fingerprint:";
const PROMPT: &str = "Type the six-digit code your helper tells you, or 'deny':";
/// For an answer that is neither a code nor `deny`. It says nothing about the
/// codes.
pub(crate) const REPROMPT: &str =
    "That was not understood. Type the six-digit code your helper tells you, or 'deny':";

const ACTIVE: &str = "Session active. Every command the helper runs is shown here. Press Ctrl-C to \
disconnect.";
pub(crate) const STOPPING: &str = "Disconnecting.";

const COMMAND: &str = "Command {command} ({shell}):";
const OUTPUT_OF: &str = "Command {command}:";
const LONG_AHEAD: &str =
    "The next command is unusually long ({n} bytes, {lines} lines). Read it to the end.";
const LONG_BEHIND: &str = "That was the end of command {command} ({n} bytes, {lines} lines).";
const MORE_BYTES: &str = "(command {command}: {n} more bytes of output are not shown)";
const NO_MORE_SHOWN: &str = "(command {command}: the rest of its output is not shown)";
const DROPPED: &str =
    "(command {command}: {n} bytes of output were not shown because the screen was too slow)";
const EXIT_CODE: &str = "(command {command} ended with exit code {n})";
const TIMED_OUT: &str = "(command {command} was stopped because it took too long)";
const KILLED: &str = "(command {command} was stopped)";
const SKIPPED: &str =
    "(command {command}: {n} bytes of output are missing above, the screen could not keep up)";

const TO_HOST: &str = "Transfer {command}, to this computer ({n}):";
const TO_HOST_REPLACING: &str =
    "Transfer {command}, to this computer ({n}), may replace a file that is there:";
const FROM_HOST: &str = "Transfer {command}, from this computer:";
const WRITTEN: &str = "(transfer {command} finished: written, SHA-256 {sha256})";
const REPLACED: &str =
    "(transfer {command} finished: replaced the file that was there, SHA-256 {sha256})";
const SENT: &str = "(transfer {command} finished: sent {n}, SHA-256 {sha256})";
const TRANSFER_FAILED: &str = "(transfer {command} failed: {n})";
const CUT_SHORT: &str = "it was cut short, or the content is not what was announced";
const INFO_SENT: &str = "The helper asked what kind of computer this is.";

/// Said by a host program that will not start in this terminal.
pub(crate) const NOT_INTERACTIVE: &str = "reachshell shows you everything the helper does and lets \
you stop it. For that it must run in a terminal window, without input or output redirected.";
/// Said by a host program whose terminal is too narrow for the live view.
pub(crate) const TOO_NARROW: &str = "This window is too narrow to show what the helper does. Make \
it at least 80 columns wide and start again.";
/// The error of a terminal or a host that did not finish in time.
pub(crate) const STALLED: &str = "the terminal or the host did not finish in time";
/// The last thing on a screen that fell behind.
pub(crate) const TOO_SLOW: &str =
    "The session was ended: this screen could not show what happens fast enough.";

/// The last thing on a screen when more arrived than is kept for it.
pub(crate) const TOO_MUCH: &str =
    "The session was ended: more arrived than this program keeps waiting for the screen.";

const NO_CLEAN_UP: &str = "Files of earlier commands are not cleared away from {directory}: \
the file system cannot lock files.";
/// The line about files of earlier commands that are still there. The three
/// texts come from the file system: each is put in once and not read again, so
/// a name that reads like a part to fill in stays what it is.
fn leftovers_remain(directory: &str, entry: &str, reason: &str) -> String {
    format!(
        "Some files of earlier commands could not be removed; they are in {directory}. \
         The first is {entry}: {reason}"
    )
}

const RELAY_CONNECTING: &str =
    "Connecting to the relay {relay}. The invite is shown once it is reached.";
const RELAY_UNREACHABLE: &str =
    "No connection to the relay: {error}. Still trying; press Ctrl-C to stop.";
const RELAY_RESTORED: &str = "Connected to the relay again.";

const RELAY_FAILED: &str = "The connection to the relay could not be made: {error}.";

const END_HOST_DISCONNECTED: &str = "This computer ended the session.";
const END_HELPER_DISCONNECTED: &str = "The helper ended the session.";
const END_CONNECTION_LOST: &str = "The connection to the helper was lost.";
const END_HOST_CLOSED: &str =
    "The session ended because this program could no longer show what happens.";
const AUDIT_LOG_UNAVAILABLE: &str = "The audit log of this session cannot be written: {error}.";
const END_AUDIT_FAILED: &str = "The session ended because the audit log could not be written.";
const END_TOO_MANY_REFUSALS: &str =
    "The session ended because too many of the helper's commands were refused.";
const END_HELPER_STALLED: &str = "The session ended because the helper stopped receiving.";

const SPENT_SESSION_ENDED: &str = "The invite has been used and cannot be used again.";
const SPENT_DENIED: &str = "You refused the helper. The invite cannot be used again.";
const SPENT_WRONG_CODE: &str =
    "The code did not match. The connection was closed and the invite cannot be used again.";
const SPENT_TOO_MANY_FAILURES: &str =
    "Too many failed attempts to connect. The invite cannot be used again.";
const SPENT_EXPIRED: &str = "The invite has expired.";
const SPENT_HOST_CLOSED: &str = "The invite is no longer valid because this program is closing.";

/// What is remembered of a command that is running.
#[derive(Default)]
struct Command {
    /// Bytes of its output that are shown.
    shown: usize,
    /// Bytes of its output that are over the cap.
    hidden: u64,
    stdout: Utf8,
    stderr: Utf8,
}

/// The line of output that has not ended yet.
struct Open {
    seq: u64,
    stderr: bool,
    block: Block,
}

/// The live view: turns events into the text to append to the terminal.
#[derive(Default)]
pub struct View {
    commands: BTreeMap<u64, Command>,
    /// The transfers that are running, and which way each goes.
    transfers: BTreeMap<u64, Direction>,
    open: Option<Open>,
    /// The command whose output was written last.
    last: Option<u64>,
    /// The host is still looking for its relay: no invite was shown.
    uninvited: bool,
}

/// The text of one event on its own.
#[must_use]
pub fn render(event: &HostEvent) -> String {
    let mut view = View::default();
    let mut text = view.render(event);
    text.push_str(&view.finish());
    text
}

fn line(out: &mut String, text: &str) {
    out.push_str(text);
    out.push('\n');
}

/// A constant with the program's own values in it.
fn filled(text: &str, command: u64, n: impl std::fmt::Display) -> String {
    text.replace("{command}", &command.to_string())
        .replace("{n}", &n.to_string())
}

/// A size in the largest unit it reaches, the decimal cut off: rounded up it
/// could read as 1024 of a unit. The form of every size this program shows.
#[must_use]
pub fn readable_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;
    let (unit, name) = match bytes {
        0..KIB => return format!("{bytes} B"),
        KIB..MIB => (KIB, "KiB"),
        _ => (MIB, "MiB"),
    };
    format!("{}.{} {name}", bytes / unit, bytes % unit * 10 / unit)
}

impl View {
    /// What this event adds to the screen. Never holds a verification code.
    #[must_use]
    pub fn render(&mut self, event: &HostEvent) -> String {
        let mut out = String::new();
        // Output continues an open line; everything else starts after it.
        if !matches!(event, HostEvent::CommandOutput { .. }) {
            self.close_line(&mut out);
        }
        match event {
            HostEvent::InviteReady { invite, expires_in } => {
                self.uninvited = false;
                line(&mut out, WARNING);
                line(&mut out, "");
                line(&mut out, INVITE_INTRO);
                // Not wrapped: it is copied as a whole.
                line(&mut out, &in_line(invite));
                line(
                    &mut out,
                    &filled(INVITE_EXPIRY, 0, expires_in.as_secs() / 60),
                );
            }
            HostEvent::ApprovalRequested {
                label,
                device,
                elevated,
                candidates: _,
            } => approval(&mut out, label, device, *elevated),
            HostEvent::SessionActive => line(&mut out, ACTIVE),
            HostEvent::CommandStarted { seq, shell, text } => {
                self.started(&mut out, *seq, *shell, text);
            }
            HostEvent::CommandOutput { seq, stderr, bytes } => {
                self.output(&mut out, *seq, *stderr, bytes);
            }
            HostEvent::CommandFinished {
                seq,
                exit,
                output_skipped,
            } => {
                self.end_command(&mut out, *seq);
                let how = match exit {
                    Exit::Code(code) => filled(EXIT_CODE, *seq, code),
                    Exit::TimedOut => filled(TIMED_OUT, *seq, 0),
                    Exit::Killed => filled(KILLED, *seq, 0),
                };
                if *output_skipped > 0 {
                    line(&mut out, &filled(SKIPPED, *seq, output_skipped));
                }
                line(&mut out, &how);
            }
            HostEvent::TransferStarted {
                seq,
                direction,
                path,
                size,
                force,
            } => self.transfer_started(&mut out, *seq, *direction, path, *size, *force),
            HostEvent::TransferFinished {
                seq,
                result,
                size,
                sha256,
            } => {
                self.transfer_finished(&mut out, *seq, result, *size, sha256);
            }
            HostEvent::InfoSent { .. } => {
                line(&mut out, INFO_SENT);
                self.last = None;
            }
            HostEvent::RelayConnecting { relay } => {
                self.uninvited = true;
                line(
                    &mut out,
                    &RELAY_CONNECTING.replace("{relay}", &in_line(relay)),
                );
            }
            HostEvent::RelayUnreachable { error } => {
                let why = in_line(&error.to_string());
                line(&mut out, &RELAY_UNREACHABLE.replace("{error}", &why));
            }
            HostEvent::RelayRestored => line(&mut out, RELAY_RESTORED),
            HostEvent::CleanUpUnavailable { directory } => {
                let directory = in_line(&directory.display().to_string());
                line(&mut out, &NO_CLEAN_UP.replace("{directory}", &directory));
            }
            HostEvent::LeftoversRemain {
                directory,
                entry,
                reason,
            } => {
                let text = leftovers_remain(
                    &in_line(&directory.display().to_string()),
                    &in_line(&entry.display().to_string()),
                    &in_line(reason),
                );
                line(&mut out, &text);
            }
            HostEvent::RelayFailed { error } => relay_failed(&mut out, error),
            HostEvent::AuditLogUnavailable { reason } => {
                let why = in_line(reason);
                line(&mut out, &AUDIT_LOG_UNAVAILABLE.replace("{error}", &why));
            }
            HostEvent::SessionEnded { reason } => {
                self.end_commands(&mut out);
                line(&mut out, end_text(*reason));
            }
            HostEvent::InviteSpent { reason } => {
                if !self.uninvited {
                    line(&mut out, spent_text(*reason));
                }
            }
        }
        out
    }

    /// What is still to be shown when no more events come.
    #[must_use]
    pub fn finish(&mut self) -> String {
        let mut out = String::new();
        self.close_line(&mut out);
        self.end_commands(&mut out);
        out
    }

    /// A line of the program's own that no event brings. What is known of the
    /// running commands stays.
    pub(crate) fn notice(&mut self, text: &str) -> String {
        let mut out = String::new();
        self.close_line(&mut out);
        line(&mut out, text);
        out
    }

    /// Says that output of a command is left out because the screen is behind.
    pub(crate) fn skipped(&mut self, seq: u64, bytes: u64) -> String {
        // The header is written again with what follows.
        self.last = None;
        self.notice(&filled(DROPPED, seq, bytes))
    }

    /// The whole text, however long: what runs is never hidden.
    fn started(&mut self, out: &mut String, seq: u64, shell: Shell, text: &str) {
        let long = |notice: &str| {
            filled(notice, seq, text.len()).replace("{lines}", &text.lines().count().to_string())
        };
        if text.len() > LONG_COMMAND {
            line(out, &long(LONG_AHEAD));
        }
        line(
            out,
            &filled(COMMAND, seq, 0).replace("{shell}", &shell.to_string()),
        );
        let mut block = Block::new(&COMMAND_MARKERS);
        block.push(out, text);
        block.close(out);
        if text.len() > LONG_COMMAND {
            line(out, &long(LONG_BEHIND));
        }
        self.commands.insert(seq, Command::default());
        self.last = Some(seq);
    }

    /// The path is the helper's, so it is shown under the rules of a command's
    /// text, and with every blank that could pass for none or for another.
    fn transfer_started(
        &mut self,
        out: &mut String,
        seq: u64,
        direction: Direction,
        path: &str,
        size: Option<u64>,
        force: bool,
    ) {
        let intro = match direction {
            Direction::ToHost => {
                let intro = if force { TO_HOST_REPLACING } else { TO_HOST };
                filled(intro, seq, readable_size(size.unwrap_or_default()))
            }
            Direction::FromHost => filled(FROM_HOST, seq, 0),
        };
        line(out, &intro);
        Block::new(&PATH_MARKERS).push_name(out, path);
        self.transfers.insert(seq, direction);
        // Output that follows says again whose it is.
        self.last = None;
    }

    fn transfer_finished(
        &mut self,
        out: &mut String,
        seq: u64,
        result: &TransferResult,
        size: u64,
        sha256: &str,
    ) {
        let direction = self.transfers.remove(&seq);
        let how = match *result {
            TransferResult::Done if direction == Some(Direction::FromHost) => {
                filled(SENT, seq, readable_size(size))
            }
            TransferResult::Done => filled(WRITTEN, seq, 0),
            TransferResult::Replaced => filled(REPLACED, seq, 0),
            // How a transfer is recorded that ended with its session, which is
            // the usual way to come by this reason.
            TransferResult::Failed(Failure::Mismatch) => filled(TRANSFER_FAILED, seq, CUT_SHORT),
            TransferResult::Failed(failure) => filled(TRANSFER_FAILED, seq, failure.line()),
        };
        line(out, &how.replace("{sha256}", sha256));
        self.last = None;
    }

    fn output(&mut self, out: &mut String, seq: u64, stderr: bool, bytes: &[u8]) {
        let command = self.commands.entry(seq).or_default();
        let room = OUTPUT_CAP.saturating_sub(command.shown).min(bytes.len());
        let head = bytes.get(..room).unwrap_or_default();
        let over = bytes.len() - room;
        command.shown += room;
        let first_hidden = over > 0 && command.hidden == 0;
        command.hidden = command.hidden.saturating_add(over as u64);
        let decoder = if stderr {
            &mut command.stderr
        } else {
            &mut command.stdout
        };
        let text = decoder.decode(head);
        if !text.is_empty() {
            self.write_output(out, seq, stderr, &text);
        }
        if first_hidden {
            self.close_line(out);
            line(out, &filled(NO_MORE_SHOWN, seq, 0));
            self.last = None;
        }
    }

    fn write_output(&mut self, out: &mut String, seq: u64, stderr: bool, text: &str) {
        if self
            .open
            .as_ref()
            .is_some_and(|open| (open.seq, open.stderr) != (seq, stderr))
        {
            self.close_line(out);
        }
        if self.last != Some(seq) {
            line(out, &filled(OUTPUT_OF, seq, 0));
            self.last = Some(seq);
        }
        let open = self.open.get_or_insert_with(|| Open {
            seq,
            stderr,
            block: Block::new(if stderr {
                &STDERR_MARKERS
            } else {
                &STDOUT_MARKERS
            }),
        });
        open.block.push(out, text);
    }

    fn close_line(&mut self, out: &mut String) {
        if let Some(mut open) = self.open.take() {
            open.block.close(out);
        }
    }

    /// Shows what a command still holds and forgets it.
    fn end_command(&mut self, out: &mut String, seq: u64) {
        let Some(mut command) = self.commands.remove(&seq) else {
            return;
        };
        // A character that was cut off.
        for (stderr, decoder) in [(false, &mut command.stdout), (true, &mut command.stderr)] {
            let rest = decoder.finish();
            if !rest.is_empty() {
                self.write_output(out, seq, stderr, rest);
            }
        }
        self.close_line(out);
        if command.hidden > 0 {
            line(out, &filled(MORE_BYTES, seq, command.hidden));
            self.last = None;
        }
    }

    fn end_commands(&mut self, out: &mut String) {
        while let Some(seq) = self.commands.keys().next().copied() {
            self.end_command(out, seq);
        }
    }
}

/// The approval request. The label comes first and stands away from the
/// fingerprint and the prompt.
fn approval(out: &mut String, label: &str, device: &DeviceKeyFingerprint, elevated: bool) {
    line(out, "");
    line(out, REQUEST);
    line(out, LABEL_INTRO);
    for piece in label_pieces(label) {
        // Isolated, so that right-to-left letters reorder nothing around it.
        line(
            out,
            &format!("  \"{ISOLATE}{piece}{END_ISOLATE}\" {LABEL_NOTE}"),
        );
    }
    line(out, AI_NOTICE);
    if elevated {
        line(out, ELEVATED);
    }
    line(out, &format!("{DEVICE} {device}"));
    line(out, "");
    line(out, PROMPT);
}

/// The label as it is shown, in pieces that fit a line.
///
/// The helper chose it. It gets no quotation mark that could close the quotes
/// around it, and if it has digits enough for a verification code it gets none:
/// the code has to come from the person, not from the screen.
fn label_pieces(label: &str) -> Vec<String> {
    let label: String = label.chars().take(MAX_LABEL_CHARS).collect();
    let code_like = label.chars().filter(|c| c.is_numeric()).count() > MAX_LABEL_DIGITS;
    let mut pieces = vec![String::new()];
    let mut column = 0;
    let mut marks = Marks::default();
    for c in label.chars() {
        // Room for the widest before it is known what is shown: a mark that
        // starts a piece has nothing to sit on.
        if column + 2 > LABEL_WIDTH {
            pieces.push(String::new());
            column = 0;
            marks = Marks::default();
        }
        let c = marks.show(match c {
            '"' => '\'',
            c if code_like && c.is_numeric() => '#',
            c => c,
        });
        column += columns(c);
        if let Some(piece) = pieces.last_mut() {
            piece.push(c);
        }
    }
    pieces
}

fn relay_failed(out: &mut String, error: &ConnectorError) {
    let why = in_line(&error.to_string());
    line(out, &RELAY_FAILED.replace("{error}", &why));
}

fn end_text(reason: EndReason) -> &'static str {
    match reason {
        EndReason::HostDisconnected => END_HOST_DISCONNECTED,
        EndReason::HelperDisconnected => END_HELPER_DISCONNECTED,
        EndReason::ConnectionLost => END_CONNECTION_LOST,
        EndReason::HostClosed => END_HOST_CLOSED,
        EndReason::AuditFailed => END_AUDIT_FAILED,
        EndReason::TooManyRefusals => END_TOO_MANY_REFUSALS,
        EndReason::HelperStalled => END_HELPER_STALLED,
    }
}

fn spent_text(reason: SpendReason) -> &'static str {
    match reason {
        SpendReason::SessionEnded => SPENT_SESSION_ENDED,
        SpendReason::Denied => SPENT_DENIED,
        SpendReason::WrongCode => SPENT_WRONG_CODE,
        SpendReason::TooManyFailures => SPENT_TOO_MANY_FAILURES,
        SpendReason::Expired => SPENT_EXPIRED,
        SpendReason::HostClosed => SPENT_HOST_CLOSED,
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::*;

    #[test]
    fn an_approval_request_ends_with_the_question() {
        let shown = render(&HostEvent::ApprovalRequested {
            label: "anna".to_owned(),
            device: DeviceKeyFingerprint([7; 32]),
            candidates: ["111111", "222222", "333333"].map(|c| c.parse().unwrap()),
            elevated: false,
        });
        assert!(shown.ends_with(&format!("{PROMPT}\n")), "{shown}");
    }

    #[test]
    fn a_command_its_output_and_its_end_read_in_this_order() {
        let mut view = View::default();
        let shown: String = [
            HostEvent::CommandStarted {
                seq: 1,
                shell: Shell::Sh,
                text: "echo hi".to_owned(),
            },
            HostEvent::CommandOutput {
                seq: 1,
                stderr: false,
                bytes: Bytes::from_static(b"hi\n\xe2"),
            },
            HostEvent::CommandFinished {
                seq: 1,
                exit: Exit::Code(0),
                output_skipped: 0,
            },
        ]
        .iter()
        .map(|event| view.render(event))
        .collect();
        assert_eq!(
            shown.replace([ISOLATE, END_ISOLATE], ""),
            "Command 1 (sh):\n> echo hi\n    hi\n    \u{fffd}\n(command 1 ended with exit code 0)\n"
        );
    }
}
