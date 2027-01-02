//! Every size, count and time limit of the protocol, in one place.
//!
//! Lengths read from outside are checked against these before anything is
//! sliced or allocated for them.

use std::time::Duration;

/// Bytes in a session ID.
pub const SESSION_ID_LEN: usize = 16;

/// Bytes in a one-time secret.
pub const SECRET_LEN: usize = 32;

/// Characters of a one-time secret in unpadded base64url.
pub const SECRET_B64_LEN: usize = (SECRET_LEN * 4).div_ceil(3);

/// Digits in a verification code.
pub const VERIFICATION_CODE_LEN: usize = 6;

/// Longest authentication password, in bytes: secret, dot, verification code.
pub const MAX_AUTH_PASSWORD_LEN: usize = SECRET_B64_LEN + 1 + VERIFICATION_CODE_LEN;

/// Longest path and query a relay connection may ask for, in bytes:
/// `/v1/session/<32 hex>?role=helper`.
pub const MAX_RELAY_PATH_LEN: usize = "/v1/session/?role=helper".len() + 2 * SESSION_ID_LEN;

/// Bytes in a key fingerprint (SHA-256).
pub const FINGERPRINT_LEN: usize = 32;

/// How long an unused invite stays valid.
pub const INVITE_TTL: Duration = Duration::from_secs(15 * 60);

/// Failed authentications after which an invite is spent.
pub const MAX_AUTH_FAILURES: u8 = 5;

/// How long a connection has to complete authentication on the host, from the
/// moment the host starts to serve it, which is when the relay has paired the
/// two sides. Until then nothing about the peer is known.
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(30);

/// Most characters of a helper's label that are kept.
pub const MAX_LABEL_CHARS: usize = 64;

/// How long the host person has to give approval.
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Run time allowed to a command that names no timeout.
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

/// Longest timeout a command may ask for.
pub const MAX_COMMAND_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

/// Longest command text, in bytes.
pub const MAX_COMMAND_LEN: usize = 1024 * 1024;

/// Longest payload of an `exec` request, the JSON command header, in bytes. A
/// longer one is refused before it is parsed.
pub const MAX_EXEC_HEADER_LEN: usize = 1024;

/// How long the helper has, after its `exec` request, to send the command text
/// and end it.
pub const COMMAND_TEXT_TIMEOUT: Duration = Duration::from_secs(30);

/// Most session channels of one session that are open at once, and so the most
/// commands that run concurrently.
pub const MAX_CONCURRENT_COMMANDS: usize = 8;

/// Longest invite, in characters, after removing what chat programs add.
pub const MAX_INVITE_LEN: usize = 2048;

/// Longest setup text, in characters, after removing what chat programs add.
pub const MAX_SETUP_TEXT_LEN: usize = 1024;

/// Longest relay URL, in bytes.
pub const MAX_RELAY_URL_LEN: usize = 512;

/// Longest relay access token, in bytes.
pub const MAX_ACCESS_TOKEN_LEN: usize = 128;

/// Largest WebSocket message, in bytes.
pub const MAX_WS_MESSAGE: usize = 64 * 1024;

/// Largest local IPC message, in bytes. A command of [`MAX_COMMAND_LEN`] can
/// take six times as much in JSON.
pub const MAX_IPC_MESSAGE: usize = 8 * 1024 * 1024;

/// Longest name a helper gives a session.
pub const MAX_SESSION_NAME_LEN: usize = 32;

/// Most local connections the session process serves at once. A further one
/// waits its turn. The last place is for `disconnect` alone.
pub const MAX_IPC_CONNECTIONS: usize = 32;

/// Longest path of an audit log that a session process tells a local client, in
/// bytes.
pub const MAX_LOG_PATH_LEN: usize = 4096;

/// How long a local client has to send its request, and how long it waits for
/// the answer to a question about the state.
pub const IPC_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the session process waits for a local client to take one message
/// before it drops the connection.
pub const IPC_WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a local client waits for the answer to `info`: the time the helper
/// gives the channel and the request ([`CONNECT_TIMEOUT`] each), the time the
/// host has to look for its shells and the time its answer has to arrive
/// ([`TRANSFER_IDLE_LIMIT`] each).
pub const IPC_INFO_TIMEOUT: Duration = Duration::from_secs(140);

/// How long `disconnect` waits for the session process to say that the session
/// is over. Longer than ending a session can take, which is
/// [`SESSION_STOP_LIMIT`] at most.
pub const IPC_DISCONNECT_TIMEOUT: Duration = Duration::from_secs(45);

/// Messages of one command's output that wait for a local client. Each holds
/// at most [`IPC_OUTPUT_CHUNK`] bytes of output.
pub const IPC_BACKLOG_MESSAGES: usize = 128;

/// Most output bytes in one local message.
pub const IPC_OUTPUT_CHUNK: usize = 32 * 1024;

/// How long a local client whose backlog is full may hold a command back
/// before it has taken [`IPC_STALL_BYTES`] more. A slower one is given up, so
/// that it never holds back the connection to the host. Well within
/// [`HELPER_SEND_TIMEOUT`].
pub const IPC_STALL_LIMIT: Duration = Duration::from_secs(10);

/// The output a slow local client has to take within [`IPC_STALL_LIMIT`] of
/// waiting.
pub const IPC_STALL_BYTES: usize = 256 * 1024;

/// Most output of one command that the audit log keeps, in bytes.
pub const AUDIT_OUTPUT_CAP: usize = 1024 * 1024;

/// How long opening a network connection may take.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a host may leave channel opens unanswered. The caller of one has
/// long been refused by then ([`CONNECT_TIMEOUT`]); once every place is held by
/// an open that has waited this long, the helper ends the session.
pub const OPEN_ANSWER_LIMIT: Duration = Duration::from_secs(60);

/// Time between keepalive messages.
pub const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

/// Unanswered keepalives after which the connection counts as lost.
pub const KEEPALIVE_MAX: usize = 3;

/// How long the host's SSH connection may go without any traffic or take to
/// accept a write. Longer than the keepalives need to give up
/// (`KEEPALIVE_MAX + 1` intervals), so that they do so first. While a write is
/// blocked they do not run, and this is what gives up a dead peer.
pub const INACTIVITY_TIMEOUT: Duration = Duration::from_secs(90);

/// How long a side waits for its peer to take its goodbye before it drops the
/// stream. For a helper that leaves, this includes reading until the peer closes.
pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the host core waits for its front end to take an event.
pub const EVENT_SEND_TIMEOUT: Duration = Duration::from_secs(5);

/// Most events that wait for the front end. What their command texts and output
/// may hold in bytes is bounded by the host core.
pub const EVENT_CHANNEL_CAPACITY: usize = 1024;

/// Places of the event channel that command output never takes, so that the
/// events that say what happens still fit while the front end lags.
pub const OUTPUT_EVENT_RESERVE: usize = 32;

/// How long the host keeps a send to the helper waiting while the connection
/// takes nothing at all. Any progress starts it again; once it has passed, the
/// session ends.
pub const HELPER_SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// Bytes of output the host may send on one channel before the helper has taken
/// them.
///
/// The host gives a helper up when nothing moves for [`HELPER_SEND_TIMEOUT`],
/// and while a whole window is on its way the only sign of life is the
/// adjustment, which russh sends once more than a sixteenth of the window has
/// been read. 16 KiB in 30 seconds is within reach of any usable link. A small
/// window also keeps the host from writing a backlog so long that it misses
/// keepalive answers, as russh's default of 2 MiB would.
pub const CHANNEL_WINDOW: u32 = 256 * 1024;

/// Most bytes of the SSH connection that the helper reads ahead while a write of
/// its own is held up. With this much waiting it reads no further.
pub const READ_AHEAD_LIMIT: usize = 4 * 1024 * 1024;

/// As [`HELPER_SEND_TIMEOUT`], for the message to a helper whose session is
/// ending because of a fault.
pub const HELPER_NOTICE_TIMEOUT: Duration = Duration::from_secs(2);

/// Longest line with which the host refuses a request, in bytes with its newline.
/// The longest there is has 135; the rest is room for hosts of later versions.
pub const MAX_REFUSAL_LEN: usize = 256;

/// Most commands of one session the host refuses; one more ends the session.
pub const MAX_REFUSED_COMMANDS: usize = 64;

/// How long the end of a session waits for its commands to be recorded as
/// finished before they are abandoned.
pub const SESSION_END_TIMEOUT: Duration = Duration::from_secs(15);

/// Most relay connections the host serves beside the one of its session, only
/// to refuse them. A further one is dropped.
pub const MAX_EXTRA_CONNECTIONS: usize = 4;

/// How often a host that has never had its place tries again after "another
/// holds this session ID" that followed a failed attempt: the holder may be
/// that attempt, whose connection the relay has not seen close. The pauses go
/// on growing from where the earlier failures left them, so from the first such
/// answer until the host gives up it is one to three minutes, and what the
/// answers take, at most [`CONNECT_TIMEOUT`] each.
pub const MAX_CONFLICTS_BEFORE_PLACE: usize = 6;

/// Pause before the first new attempt after the relay could not be used.
pub const RECONNECT_BACKOFF_INITIAL: Duration = Duration::from_millis(500);

/// Longest pause between two such attempts; the pause doubles up to this.
pub const RECONNECT_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// Extra time allowed around pairing at the relay.
pub const PAIRING_GRACE: Duration = Duration::from_secs(10);

/// How long the relay waits for one peer to take a message before it gives up
/// on the pair. A sender that leaves meanwhile cannot be heard, so this bounds
/// how long a peer that stops reading can hold a session.
pub const FORWARD_SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// How long after a command's own timeout the helper still waits for the host
/// without a limit on its silence. Covers sending the command text and the way
/// back of the result.
pub const COMMAND_END_GRACE: Duration = Duration::from_secs(30);

/// Once [`COMMAND_END_GRACE`] has passed, how long the channel of a command may
/// be silent before the helper gives the command up. Longer than the host waits
/// for a helper that takes nothing ([`HELPER_SEND_TIMEOUT`]).
pub const COMMAND_SILENCE_LIMIT: Duration = Duration::from_secs(60);

/// Most files a starting host removes from one run directory that an earlier
/// host left. A run directory holds one file for each command that was running,
/// so anything beyond this was put there, and is left and reported.
pub const MAX_LEFT_COMMAND_FILES: usize = 64;

/// The longest a starting host spends on clearing away what earlier hosts left.
/// What is left then is reported.
pub const CLEAN_UP_LIMIT: Duration = Duration::from_secs(2);

/// Exit code reported for a command that was stopped by its timeout.
pub const EXIT_TIMED_OUT: u8 = 124;

/// Exit code for a failure of reachshell itself, not of the command.
pub const EXIT_REACHSHELL_ERROR: u8 = 125;

/// How often a session process looks whether its local socket is still there.
pub const SESSION_SOCKET_CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// How long a session process that is ending takes at most to tell the host,
/// close its log and answer who waits, before it exits anyway.
pub const SESSION_STOP_LIMIT: Duration = Duration::from_secs(30);

/// Largest file a transfer carries, in bytes.
pub const MAX_TRANSFER_SIZE: u64 = 512 * 1024 * 1024;

/// Longest path a transfer may name, in bytes.
pub const MAX_TRANSFER_PATH_LEN: usize = 4096;

/// Longest header of a `push` or `pull`, in bytes. A command's header and that
/// of a request for information keep [`MAX_EXEC_HEADER_LEN`].
pub const MAX_TRANSFER_HEADER_LEN: usize = 32 * 1024;

/// Bytes of content that one acknowledgement stands for.
pub const TRANSFER_BLOCK: usize = 64 * 1024;

/// Most blocks of a transfer that are sent and not yet acknowledged.
pub const MAX_UNACKED_BLOCKS: usize = 16;

/// How long a transfer may make no progress before it fails.
pub const TRANSFER_IDLE_LIMIT: Duration = Duration::from_secs(60);

/// Bytes of the SHA-256 that follows the content of a transfer.
pub const TRANSFER_HASH_LEN: usize = 32;

/// How long the note that a session has ended is kept.
pub const ENDED_NOTE_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Longest file of the note of an ended session that is read.
pub const MAX_ENDED_NOTE_LEN: usize = 4096;

/// Exit status of a transfer that failed.
pub const EXIT_TRANSFER_FAILED: u8 = 1;

// JSON writes a control character of a path as six bytes, and the longest path
// has to fit its header together with the other fields.
const _: () = assert!(6 * MAX_TRANSFER_PATH_LEN + MAX_EXEC_HEADER_LEN <= MAX_TRANSFER_HEADER_LEN);

// Every window an honest host can fill fits, and as much again for the packets
// around the content.
const _: () = assert!(READ_AHEAD_LIMIT >= 2 * MAX_CONCURRENT_COMMANDS * CHANNEL_WINDOW as usize);
// One message of the tunnel fits whole, so that reading ahead never stops within
// the first one, with the rest of it, and what comes after, still to be taken.
const _: () = assert!(READ_AHEAD_LIMIT >= MAX_WS_MESSAGE);

// A host that is only slow must get further than the one caller it has kept
// waiting.
const _: () = assert!(OPEN_ANSWER_LIMIT.as_secs() > CONNECT_TIMEOUT.as_secs());

// `disconnect` must not give up on a session process that is still ending in
// order.
const _: () = assert!(IPC_DISCONNECT_TIMEOUT.as_secs() >= SESSION_STOP_LIMIT.as_secs() + 10);
const _: () = assert!(
    IPC_INFO_TIMEOUT.as_secs() == 2 * CONNECT_TIMEOUT.as_secs() + 2 * TRANSFER_IDLE_LIMIT.as_secs()
);

#[cfg(test)]
mod tests {
    use super::*;

    /// The bounds that the documentation states, or that decide what a hostile
    /// peer can make this program hold or how long a permission lasts. Raising
    /// or lowering one is a decision, not a side effect.
    #[test]
    fn the_security_bounds_are_the_documented_ones() {
        const KIB: usize = 1024;
        const MIB: usize = 1024 * KIB;
        let minutes = |n: u64| Duration::from_secs(n * 60);

        assert_eq!(INVITE_TTL, minutes(15));
        assert_eq!(APPROVAL_TIMEOUT, minutes(5));
        assert_eq!(MAX_COMMAND_TIMEOUT, minutes(24 * 60));
        assert_eq!(MAX_COMMAND_LEN, MIB);
        assert_eq!(MAX_SETUP_TEXT_LEN, KIB);
        assert_eq!(MAX_WS_MESSAGE, 64 * KIB);
        assert_eq!(CHANNEL_WINDOW, 256 * 1024);
        assert_eq!(READ_AHEAD_LIMIT, 4 * MIB);
        assert_eq!(MAX_IPC_MESSAGE, 8 * MIB);
        assert_eq!(AUDIT_OUTPUT_CAP, MIB);
        assert_eq!(TRANSFER_BLOCK, 64 * KIB);
        assert_eq!(ENDED_NOTE_MAX_AGE, minutes(24 * 60));
    }
}
