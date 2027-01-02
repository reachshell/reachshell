//! What the audit log records.

use data_encoding::{BASE64, HEXLOWER};
use reach_proto::limits::AUDIT_OUTPUT_CAP;
use reach_proto::transfer::{Direction, Failure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// What the helper's log has in the place of a shell for a command that was sent
/// without naming one: the host then takes its own, and its log names that.
pub const DEFAULT_SHELL: &str = "default";

/// One event of a session.
///
/// Hashes are lowercase hex SHA-256; output is standard base64 with padding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Record {
    /// The session was authenticated.
    SessionOpened {
        /// Which side wrote this log.
        side: Side,
        /// Session identifier.
        session_id: String,
        /// Fingerprint of the host key, as it displays. Logs from before
        /// ADR 0018 have `SHA256:` and base64, which
        /// [`HostKeyFingerprint::from_record`](reach_proto::ids::HostKeyFingerprint::from_record)
        /// reads too.
        host_key: String,
        /// Fingerprint of the helper's device key, written the same way.
        device_key: String,
        /// Name the helper gave for itself.
        helper_label: String,
        /// Verification code of this connection.
        verification_code: String,
        /// Relay the session ran through.
        relay: String,
        /// Whether commands run with elevated privileges; `null` where the
        /// side that writes the log does not know. Never left out: `verify`
        /// refuses a line that is not what would be written.
        elevated: Option<bool>,
        /// Version of the program that wrote the log.
        version: String,
    },
    /// A command was sent to the shell.
    CommandStarted {
        /// Number the helper gave the command.
        seq: u64,
        /// Shell that runs it; in a helper's log [`DEFAULT_SHELL`] if none was named.
        shell: String,
        /// Command text.
        text: String,
        /// Hash of the command text.
        text_sha256: String,
    },
    /// A command ended.
    CommandFinished {
        /// Number the helper gave the command.
        seq: u64,
        /// How it ended.
        exit: Exit,
        /// Hash of all of standard output.
        stdout_sha256: String,
        /// Hash of all of standard error.
        stderr_sha256: String,
        /// Start of standard output, as [`OutputDigest`] keeps it.
        stdout: String,
        /// Start of standard error, as [`OutputDigest`] keeps it.
        stderr: String,
        /// Whether either stream was longer than what is kept.
        truncated: bool,
    },
    /// A transfer of one file began.
    TransferStarted {
        /// Number the helper gave the transfer.
        seq: u64,
        /// Which way the file goes.
        direction: Direction,
        /// The path on the host, as the helper named it.
        path: String,
        /// Whether a file that is there is replaced.
        force: bool,
    },
    /// A transfer ended.
    TransferFinished {
        /// Number the helper gave the transfer.
        seq: u64,
        /// How it ended.
        result: TransferResult,
        /// Bytes of content; of a failed transfer, those written or sent
        /// until then. In the host's log what was sent is never less than what
        /// left; it can be more, by what the connection still held.
        size: u64,
        /// Hash of those bytes.
        sha256: String,
    },
    /// The helper asked the host for information about itself. It records the
    /// request, on both sides before anything is answered: whether an answer
    /// came, and what it said, is not in the log. The name is older than this
    /// meaning and stays, since logs have it.
    InfoSent {
        /// Number the helper gave the request.
        seq: u64,
    },
    /// The session ended.
    SessionClosed {
        /// Why it ended.
        reason: String,
    },
}

/// The side of a session that writes a log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// The computer that receives help.
    Host,
    /// The person giving help.
    Helper,
}

/// How a command ended: `{"code":3}`, `"timed_out"` or `"killed"` on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Exit {
    /// The command exited with this code.
    Code(i32),
    /// Its timeout stopped it.
    TimedOut,
    /// It was killed.
    Killed,
}

/// How a transfer ended: `"done"`, `"replaced"` or `{"failed":"<reason>"}` on
/// disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferResult {
    /// The file is at its new place; nothing was there before.
    Done,
    /// The file has replaced the one that was there.
    Replaced,
    /// The file did not arrive.
    Failed(Failure),
}

/// Hashes one output stream as it arrives and keeps at most
/// [`AUDIT_OUTPUT_CAP`] bytes of its start.
#[derive(Default)]
pub struct OutputDigest {
    hash: Sha256,
    kept: Vec<u8>,
    truncated: bool,
}

impl OutputDigest {
    /// An empty stream.
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes the next bytes of the stream.
    pub fn update(&mut self, bytes: &[u8]) {
        self.hash.update(bytes);
        let room = AUDIT_OUTPUT_CAP.saturating_sub(self.kept.len());
        self.truncated |= bytes.len() > room;
        self.kept
            .extend_from_slice(bytes.get(..room).unwrap_or(bytes));
    }

    /// Hex hash of the whole stream, base64 of the kept start, and whether
    /// anything was left out.
    pub fn finish(self) -> (String, String, bool) {
        (
            HEXLOWER.encode(&self.hash.finalize()),
            BASE64.encode(&self.kept),
            self.truncated,
        )
    }
}

/// The bytes of a record's `stdout` or `stderr`, as [`OutputDigest`] kept them.
/// None if `kept` is no base64, by the decoder that [`compare`](crate::compare())
/// uses, or is more than [`AUDIT_OUTPUT_CAP`] bytes. What is too long by its letters
/// is not decoded.
pub fn kept_output(kept: &str) -> Option<Vec<u8>> {
    // Only memory would show this check missing, so no test sees it: the one below
    // gives the same answer.
    if kept.len() > BASE64.encode_len(AUDIT_OUTPUT_CAP) {
        return None;
    }
    let bytes = BASE64.decode(kept.as_bytes()).ok()?;
    (bytes.len() <= AUDIT_OUTPUT_CAP).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_output_gives_what_the_digest_kept() {
        let long = vec![b'x'; AUDIT_OUTPUT_CAP + 1];
        for bytes in [&b""[..], b"a", b"\xff\x00\n", &long[1..], &long] {
            let mut digest = OutputDigest::new();
            digest.update(bytes);
            let (_, kept, _) = digest.finish();
            let whole = &bytes[..bytes.len().min(AUDIT_OUTPUT_CAP)];
            assert!(kept_output(&kept).is_some_and(|bytes| bytes == whole));
        }
        for text in ["%%%", "eA", "eA=", "eB==", "eA==\n"] {
            assert_eq!(kept_output(text), None, "{text}");
        }
        // The digest writes padding only at the end. The decoder takes it after any
        // four letters, and `compare` reads a log with the same one.
        let apart = "eA==eA==";
        assert_eq!(kept_output(apart).as_deref(), Some(&b"xx"[..]));
        assert_eq!(kept_output(apart), BASE64.decode(apart.as_bytes()).ok());
        // One byte more than is kept has as many letters, and a block more has more.
        for more in [1, 3] {
            let text = BASE64.encode(&vec![b'x'; AUDIT_OUTPUT_CAP + more]);
            assert_eq!(kept_output(&text), None, "{more}");
        }
    }
}
