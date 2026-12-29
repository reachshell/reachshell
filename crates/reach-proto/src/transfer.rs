//! What the header of a channel asks for: a command, a transfer of one file or
//! information about the host. Also what the two sides of a transfer say when
//! it fails, and what the host answers about itself.

use serde::{Deserialize, Serialize};
use serde_json::error::Category;

use crate::exec::{ExecHeader, Shell};
use crate::limits::{
    MAX_COMMAND_TIMEOUT, MAX_EXEC_HEADER_LEN, MAX_TRANSFER_HEADER_LEN, MAX_TRANSFER_PATH_LEN,
    MAX_TRANSFER_SIZE,
};

/// The byte a receiver sends for one block of content that is on disk.
pub const ACK: u8 = 0x06;

/// The line the host writes to the output of a push, before its exit status 0,
/// when the file replaced one that was there. Without a line end here.
pub const REPLACED_LINE: &str = "replaced";

/// Which way a transfer goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// From the helper's computer to the host.
    ToHost,
    /// From the host to the helper's computer.
    FromHost,
}

/// Declares [`Failure`] with each variant's line, so that no variant can be
/// missing from the list that [`Failure::from_line`] reads.
macro_rules! failures {
    ($($(#[$doc:meta])+ $name:ident => $line:literal,)+) => {
        /// Why a transfer failed. The set is closed: the other side learns one of
        /// these lines and never a path or a text of the operating system.
        /// Audit logs name it in `snake_case`.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Failure {
            $($(#[$doc])+ $name,)+
        }

        impl Failure {
            /// Every one there is.
            pub const ALL: &[Self] = &[$(Self::$name),+];

            /// The line that says this to the other side, without a line end.
            pub fn line(self) -> &'static str {
                match self {
                    $(Self::$name => $line,)+
                }
            }

            /// The failure that [`line`](Self::line) writes as exactly this.
            pub fn from_line(line: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|failure| failure.line() == line)
            }
        }
    };
}

failures! {
    /// Something is at the target and replacing was not asked for.
    Exists => "a file is already there",
    /// There is nothing at the path.
    NotFound => "no such file",
    /// What is at the path is no regular file.
    NotAFile => "not a regular file",
    /// A directory is where the file should go.
    IsADirectory => "a directory is there",
    /// The file is over [`MAX_TRANSFER_SIZE`].
    TooLarge => "the file is larger than 512 MiB",
    /// The directory the file should go into does not exist.
    NoParent => "the directory above does not exist",
    /// The operating system does not allow it.
    Denied => "no permission",
    /// The disk is full.
    NoSpace => "no space left",
    /// Size or hash of what arrived is not what was said.
    Mismatch => "the content is not what was announced",
    /// More was sent than may be on the way.
    Overrun => "more was sent than was acknowledged",
    /// Nothing moved for too long.
    Stalled => "nothing moved for 60 seconds",
    /// Any other failure to read or write.
    Io => "the file could not be read or written",
}

/// The header of a `push`: one file to the host.
///
/// Like the other headers of this module it has no `Deserialize`:
/// [`parse_request`] is the only reader, and it checks every range.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PushHeader {
    /// Number of the transfer within its session.
    pub seq: u64,
    /// Where the file goes on the host.
    pub path: String,
    /// Bytes of content that follow.
    pub size: u64,
    /// Whether a file that is there is replaced.
    pub force: bool,
}

/// The header of a `pull`: one file from the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PullHeader {
    /// Number of the transfer within its session.
    pub seq: u64,
    /// The file on the host.
    pub path: String,
}

/// The header of a request for information about the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InfoHeader {
    /// Number of the request within its session.
    pub seq: u64,
}

/// What the payload of an `exec` request asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Run a command. Its text follows on the channel.
    Command(ExecHeader),
    /// Receive a file.
    Push(PushHeader),
    /// Send a file.
    Pull(PullHeader),
    /// Say what the host is.
    Info(InfoHeader),
}

/// Why a header is not accepted. Never quotes the header.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HeaderError {
    /// Longer than its kind of header may be.
    #[error("the header is too long")]
    TooLong,
    /// Not one JSON object and nothing else.
    #[error("the header is not a JSON object")]
    NotJson,
    /// An `op` this version does not know.
    #[error("the header names an unknown operation")]
    UnknownOp,
    /// A field is missing, unknown, repeated or of the wrong type.
    #[error("the header does not have the expected fields")]
    Malformed,
    /// The number is 0.
    #[error("the number must be 1 or more")]
    BadSeq,
    /// The timeout of a command is out of range.
    #[error("the timeout is out of range")]
    BadTimeout,
    /// The path is empty, too long or has a NUL byte.
    #[error("the path is not valid")]
    BadPath,
    /// The stated size is over [`MAX_TRANSFER_SIZE`].
    #[error("the file is too large")]
    TooLarge,
}

/// What the host says about itself. What a helper reads here comes from the
/// host and is data, never instructions.
///
/// A field that is not one of these is left out when the answer is read, and
/// not refused: a later host may say more, and a helper of today still has to
/// read the rest. So nothing but these fields is ever passed on or printed.
/// The fields themselves are read strictly.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInfo {
    /// Version of reachshell on the host.
    pub version: String,
    /// The operating system.
    pub os: String,
    /// The processor architecture.
    pub arch: String,
    /// The release of the operating system, if the host knows it. The field
    /// itself is required.
    #[serde(deserialize_with = "Option::deserialize")]
    pub release: Option<String>,
    /// The user the host program runs as.
    pub user: String,
    /// Whether it runs with administrator or root rights.
    pub elevated: bool,
    /// The shell of a command that names none.
    pub default_shell: Shell,
    /// The shells a command can name.
    pub shells: Vec<Shell>,
}

const PUSH: &str = "push";
const PULL: &str = "pull";
const INFO: &str = "info";

/// The `op` of a header. A command has none.
#[derive(Clone, Copy)]
enum Op {
    Push,
    Pull,
    Info,
}

/// The first reading of a header, for its `op` alone; the reading that follows
/// checks everything else.
#[derive(Deserialize)]
struct Probe {
    /// A `null` reads as no `op`, and the reading as a command then refuses the
    /// field.
    op: Option<String>,
}

// The headers as they are on the wire: the public ones with their `op`. serde
// cannot refuse unknown fields around a flattened struct, so the fields are
// written out again.

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PushWire {
    op: String,
    seq: u64,
    path: String,
    size: u64,
    force: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PullWire {
    op: String,
    seq: u64,
    path: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InfoWire {
    op: String,
    seq: u64,
}

fn read<'a, T: Deserialize<'a>>(payload: &'a [u8]) -> Result<T, HeaderError> {
    serde_json::from_slice(payload).map_err(|error| match error.classify() {
        Category::Data => HeaderError::Malformed,
        Category::Syntax | Category::Eof | Category::Io => HeaderError::NotJson,
    })
}

fn operation(payload: &[u8]) -> Result<Option<Op>, HeaderError> {
    // serde would also take the fields as a JSON array.
    if payload.first() != Some(&b'{') {
        return Err(HeaderError::NotJson);
    }
    match read::<Probe>(payload)?.op.as_deref() {
        None => Ok(None),
        Some(PUSH) => Ok(Some(Op::Push)),
        Some(PULL) => Ok(Some(Op::Pull)),
        Some(INFO) => Ok(Some(Op::Info)),
        Some(_) => Err(HeaderError::UnknownOp),
    }
}

fn numbered(seq: u64) -> Result<u64, HeaderError> {
    if seq == 0 {
        return Err(HeaderError::BadSeq);
    }
    Ok(seq)
}

fn named(path: String) -> Result<String, HeaderError> {
    if path.is_empty() || path.len() > MAX_TRANSFER_PATH_LEN || path.contains('\0') {
        return Err(HeaderError::BadPath);
    }
    Ok(path)
}

/// Reads the payload of an `exec` request: exactly one of the headers as a JSON
/// object, with every value within its range.
///
/// A header without `op` is that of a command. Only a `push` or a `pull` may be
/// longer than [`MAX_EXEC_HEADER_LEN`]; a longer payload that is neither is
/// [`HeaderError::TooLong`], whatever else is wrong with it.
pub fn parse_request(payload: &[u8]) -> Result<Request, HeaderError> {
    // The length first: nothing longer is looked at.
    if payload.len() > MAX_TRANSFER_HEADER_LEN {
        return Err(HeaderError::TooLong);
    }
    let op = operation(payload);
    let has_path = matches!(op, Ok(Some(Op::Push | Op::Pull)));
    if payload.len() > MAX_EXEC_HEADER_LEN && !has_path {
        return Err(HeaderError::TooLong);
    }
    match op? {
        None => {
            let header: ExecHeader = read(payload)?;
            numbered(header.seq)?;
            let longest = MAX_COMMAND_TIMEOUT.as_secs();
            if header.timeout_secs == 0 || u64::from(header.timeout_secs) > longest {
                return Err(HeaderError::BadTimeout);
            }
            Ok(Request::Command(header))
        }
        Some(Op::Push) => {
            let wire: PushWire = read(payload)?;
            let header = PushHeader {
                seq: numbered(wire.seq)?,
                path: named(wire.path)?,
                size: wire.size,
                force: wire.force,
            };
            if header.size > MAX_TRANSFER_SIZE {
                return Err(HeaderError::TooLarge);
            }
            Ok(Request::Push(header))
        }
        Some(Op::Pull) => {
            let wire: PullWire = read(payload)?;
            Ok(Request::Pull(PullHeader {
                seq: numbered(wire.seq)?,
                path: named(wire.path)?,
            }))
        }
        Some(Op::Info) => {
            let wire: InfoWire = read(payload)?;
            Ok(Request::Info(InfoHeader {
                seq: numbered(wire.seq)?,
            }))
        }
    }
}

/// The payload of the `exec` request that asks for `request`, as
/// [`parse_request`] reads it. It checks nothing: a value out of range is
/// refused by the reader.
pub fn encode_request(request: &Request) -> Vec<u8> {
    let encoded = match request {
        Request::Command(header) => serde_json::to_vec(header),
        Request::Push(header) => serde_json::to_vec(&PushWire {
            op: PUSH.to_owned(),
            seq: header.seq,
            path: header.path.clone(),
            size: header.size,
            force: header.force,
        }),
        Request::Pull(header) => serde_json::to_vec(&PullWire {
            op: PULL.to_owned(),
            seq: header.seq,
            path: header.path.clone(),
        }),
        Request::Info(header) => serde_json::to_vec(&InfoWire {
            op: INFO.to_owned(),
            seq: header.seq,
        }),
    };
    // Strings, numbers and flags cannot fail to serialise. An empty payload
    // would be refused by the reader.
    encoded.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::limits::TRANSFER_IDLE_LIMIT;

    const COMMAND: &str = r#"{"seq":1,"shell":"bash","timeout_secs":5}"#;
    const PUSH_HEADER: &str = r#"{"op":"push","seq":2,"path":"a b/c","size":3,"force":true}"#;
    const PULL_HEADER: &str = r#"{"op":"pull","seq":3,"path":"C:\\x"}"#;
    const INFO_HEADER: &str = r#"{"op":"info","seq":4}"#;

    fn parse(text: &str) -> Result<Request, HeaderError> {
        parse_request(text.as_bytes())
    }

    /// `text` followed by spaces, which JSON allows, up to `length` bytes.
    fn padded(text: &str, length: usize) -> String {
        format!("{text:<length$}")
    }

    /// Both transfer headers with `path`, escaped as JSON.
    fn with_path(path: &str) -> [String; 2] {
        let path = serde_json::to_string(path).unwrap();
        [
            format!(r#"{{"op":"push","seq":1,"path":{path},"size":0,"force":false}}"#),
            format!(r#"{{"op":"pull","seq":1,"path":{path}}}"#),
        ]
    }

    fn path_of(request: Request) -> String {
        match request {
            Request::Push(header) => header.path,
            Request::Pull(header) => header.path,
            other => panic!("no path: {other:?}"),
        }
    }

    #[test]
    fn a_header_without_op_is_a_command() {
        assert_eq!(
            parse(COMMAND),
            Ok(Request::Command(ExecHeader {
                seq: 1,
                shell: Some(Shell::Bash),
                timeout_secs: 5,
            }))
        );
        let default_shell = r#"{"seq":18446744073709551615,"shell":null,"timeout_secs":86400}"#;
        assert_eq!(
            parse(default_shell),
            Ok(Request::Command(ExecHeader {
                seq: u64::MAX,
                shell: None,
                timeout_secs: 86_400,
            }))
        );
    }

    #[test]
    fn each_op_parses_to_its_request() {
        assert_eq!(
            parse(PUSH_HEADER),
            Ok(Request::Push(PushHeader {
                seq: 2,
                path: "a b/c".into(),
                size: 3,
                force: true,
            }))
        );
        assert_eq!(
            parse(PULL_HEADER),
            Ok(Request::Pull(PullHeader {
                seq: 3,
                path: r"C:\x".into(),
            }))
        );
        assert_eq!(parse(INFO_HEADER), Ok(Request::Info(InfoHeader { seq: 4 })));
    }

    #[test]
    fn an_unknown_op_is_refused() {
        for op in ["", "command", "exec", "Push", "push ", "sftp"] {
            let text = format!(r#"{{"op":"{op}","seq":1}}"#);
            assert_eq!(parse(&text), Err(HeaderError::UnknownOp), "{op:?}");
        }
        for text in [
            r#"{"op":null,"seq":1,"shell":null,"timeout_secs":5}"#,
            r#"{"op":1,"seq":1}"#,
            r#"{"op":["info"],"seq":1}"#,
            r#"{"op":"info","op":"info","seq":1}"#,
            r#"{"op":"pull","op":"info","seq":1}"#,
        ] {
            assert_eq!(parse(text), Err(HeaderError::Malformed), "{text}");
        }
    }

    #[test]
    fn an_unknown_field_is_refused_for_every_op() {
        for good in [COMMAND, PUSH_HEADER, PULL_HEADER, INFO_HEADER] {
            let text = good.replacen('{', r#"{"cwd":"/","#, 1);
            assert_eq!(parse(&text), Err(HeaderError::Malformed), "{text}");
        }
        // Fields of another operation are unknown ones too.
        for text in [
            r#"{"op":"pull","seq":1,"path":"a","size":1}"#,
            r#"{"op":"info","seq":1,"path":"a"}"#,
            r#"{"seq":1,"shell":null,"timeout_secs":5,"path":"a"}"#,
        ] {
            assert_eq!(parse(text), Err(HeaderError::Malformed), "{text}");
        }
    }

    #[test]
    fn a_missing_or_repeated_field_is_refused() {
        for text in [
            "{}",
            r#"{"seq":1,"timeout_secs":5}"#,
            r#"{"op":"push","seq":1,"path":"a","size":1}"#,
            r#"{"op":"push","seq":1,"path":"a","force":false}"#,
            r#"{"op":"pull","seq":1}"#,
            r#"{"op":"info"}"#,
            r#"{"op":"info","seq":1,"seq":2}"#,
            r#"{"op":"pull","seq":1,"path":"a","path":"b"}"#,
            r#"{"op":"push","seq":1,"path":"a","size":-1,"force":false}"#,
        ] {
            assert_eq!(parse(text), Err(HeaderError::Malformed), "{text}");
        }
    }

    #[test]
    fn only_one_json_object_is_read() {
        let trailing = format!("{INFO_HEADER} x");
        let led = format!(" {INFO_HEADER}");
        for payload in [
            &b""[..],
            b"id",
            b"{",
            b"[1,null,5]",
            br#"["info"]"#,
            br#"["info",1]"#,
            led.as_bytes(),
            trailing.as_bytes(),
            b"{\"op\":\"pull\",\"seq\":1,\"path\":\"\xff\"}",
        ] {
            assert_eq!(
                parse_request(payload),
                Err(HeaderError::NotJson),
                "{:?}",
                String::from_utf8_lossy(payload)
            );
        }
    }

    #[test]
    fn a_command_header_keeps_its_limit_of_1024() {
        for good in [COMMAND, INFO_HEADER] {
            assert!(parse(&padded(good, MAX_EXEC_HEADER_LEN)).is_ok(), "{good}");
            assert_eq!(
                parse(&padded(good, MAX_EXEC_HEADER_LEN + 1)),
                Err(HeaderError::TooLong),
                "{good}"
            );
        }
        // Longer than that, nothing but a transfer is told what else is wrong.
        for text in ["x", "{", r#"{"op":"exec"}"#, r#"{"op":null}"#] {
            assert_eq!(
                parse(&padded(text, MAX_EXEC_HEADER_LEN + 1)),
                Err(HeaderError::TooLong),
                "{text}"
            );
        }
    }

    #[test]
    fn a_path_header_may_be_long_but_not_longer_than_32_kib() {
        for good in [PUSH_HEADER, PULL_HEADER] {
            assert!(parse(&padded(good, MAX_EXEC_HEADER_LEN + 1)).is_ok());
            assert!(parse(&padded(good, MAX_TRANSFER_HEADER_LEN)).is_ok());
            assert_eq!(
                parse(&padded(good, MAX_TRANSFER_HEADER_LEN + 1)),
                Err(HeaderError::TooLong)
            );
        }
    }

    #[test]
    fn a_path_of_4096_bytes_of_control_characters_fits() {
        let path = "\u{1}".repeat(MAX_TRANSFER_PATH_LEN);
        for text in with_path(&path) {
            assert!(text.len() > 6 * MAX_TRANSFER_PATH_LEN);
            assert_eq!(parse(&text).map(path_of), Ok(path.clone()));
        }
    }

    #[test]
    fn a_path_with_nul_or_empty_or_4097_bytes_is_refused() {
        // Two bytes each: the limit counts bytes, not characters.
        let longest = "é".repeat(MAX_TRANSFER_PATH_LEN / 2);
        for text in with_path(&longest) {
            assert!(parse(&text).is_ok());
        }
        for path in [
            String::new(),
            "a\0b".to_owned(),
            "\0".to_owned(),
            "a".repeat(MAX_TRANSFER_PATH_LEN + 1),
            format!("{longest}a"),
        ] {
            for text in with_path(&path) {
                assert_eq!(parse(&text), Err(HeaderError::BadPath), "{}", path.len());
            }
        }
    }

    #[test]
    fn a_size_above_the_limit_is_refused() {
        let push = |size: u64| {
            format!(r#"{{"op":"push","seq":1,"path":"a","size":{size},"force":false}}"#)
        };
        assert!(parse(&push(0)).is_ok());
        assert!(parse(&push(MAX_TRANSFER_SIZE)).is_ok());
        for size in [MAX_TRANSFER_SIZE + 1, u64::MAX] {
            assert_eq!(parse(&push(size)), Err(HeaderError::TooLarge), "{size}");
        }
    }

    #[test]
    fn seq_zero_is_refused() {
        for good in [COMMAND, PUSH_HEADER, PULL_HEADER, INFO_HEADER] {
            let start = good.find(r#""seq":"#).unwrap() + r#""seq":"#.len();
            let text = format!("{}0{}", &good[..start], &good[start + 1..]);
            assert_eq!(parse(&text), Err(HeaderError::BadSeq), "{text}");
        }
    }

    #[test]
    fn a_timeout_outside_its_range_is_refused() {
        for timeout in [0, MAX_COMMAND_TIMEOUT.as_secs() + 1, u64::from(u32::MAX)] {
            let text = format!(r#"{{"seq":1,"shell":null,"timeout_secs":{timeout}}}"#);
            assert_eq!(parse(&text), Err(HeaderError::BadTimeout), "{timeout}");
        }
    }

    #[test]
    fn every_failure_has_a_line_and_reads_back() {
        let lines = [
            (Failure::Exists, "a file is already there"),
            (Failure::NotFound, "no such file"),
            (Failure::NotAFile, "not a regular file"),
            (Failure::IsADirectory, "a directory is there"),
            (Failure::TooLarge, "the file is larger than 512 MiB"),
            (Failure::NoParent, "the directory above does not exist"),
            (Failure::Denied, "no permission"),
            (Failure::NoSpace, "no space left"),
            (Failure::Mismatch, "the content is not what was announced"),
            (Failure::Overrun, "more was sent than was acknowledged"),
            (Failure::Stalled, "nothing moved for 60 seconds"),
            (Failure::Io, "the file could not be read or written"),
        ];
        for (failure, line) in lines {
            assert_eq!(failure.line(), line);
            assert_eq!(Failure::from_line(line), Some(failure));
        }
        // The limits the lines name are the ones that hold.
        let mib = MAX_TRANSFER_SIZE / (1024 * 1024);
        assert_eq!(
            Failure::TooLarge.line(),
            format!("the file is larger than {mib} MiB")
        );
        let seconds = TRANSFER_IDLE_LIMIT.as_secs();
        assert_eq!(
            Failure::Stalled.line(),
            format!("nothing moved for {seconds} seconds")
        );
        assert_eq!(lines.map(|(failure, _)| failure), Failure::ALL);
        for other in ["", "no such file\n", "No such file", "no such file."] {
            assert_eq!(Failure::from_line(other), None, "{other:?}");
        }
    }

    #[test]
    fn every_failure_has_a_name_in_a_record() {
        let names = [
            (Failure::Exists, "\"exists\""),
            (Failure::NotFound, "\"not_found\""),
            (Failure::NotAFile, "\"not_a_file\""),
            (Failure::IsADirectory, "\"is_a_directory\""),
            (Failure::TooLarge, "\"too_large\""),
            (Failure::NoParent, "\"no_parent\""),
            (Failure::Denied, "\"denied\""),
            (Failure::NoSpace, "\"no_space\""),
            (Failure::Mismatch, "\"mismatch\""),
            (Failure::Overrun, "\"overrun\""),
            (Failure::Stalled, "\"stalled\""),
            (Failure::Io, "\"io\""),
        ];
        assert_eq!(names.map(|(failure, _)| failure), Failure::ALL);
        for (failure, name) in names {
            assert_eq!(serde_json::to_string(&failure).unwrap(), name);
            assert_eq!(serde_json::from_str::<Failure>(name).unwrap(), failure);
        }
    }

    #[test]
    fn encode_then_parse_gives_the_same_request() {
        let requests = [
            (
                Request::Command(ExecHeader {
                    seq: 1,
                    shell: None,
                    timeout_secs: 5,
                }),
                r#"{"seq":1,"shell":null,"timeout_secs":5}"#,
            ),
            (
                Request::Push(PushHeader {
                    seq: 2,
                    path: "a".into(),
                    size: 3,
                    force: false,
                }),
                r#"{"op":"push","seq":2,"path":"a","size":3,"force":false}"#,
            ),
            (
                Request::Pull(PullHeader {
                    seq: 3,
                    path: "a".into(),
                }),
                r#"{"op":"pull","seq":3,"path":"a"}"#,
            ),
            (
                Request::Info(InfoHeader { seq: 4 }),
                r#"{"op":"info","seq":4}"#,
            ),
        ];
        for (request, wire) in requests {
            let encoded = encode_request(&request);
            assert_eq!(String::from_utf8_lossy(&encoded), wire);
            assert_eq!(parse_request(&encoded), Ok(request));
        }
    }

    #[test]
    fn a_direction_is_named_by_where_the_file_goes() {
        for (direction, name) in [
            (Direction::ToHost, "\"to_host\""),
            (Direction::FromHost, "\"from_host\""),
        ] {
            assert_eq!(serde_json::to_string(&direction).unwrap(), name);
            assert_eq!(serde_json::from_str::<Direction>(name).unwrap(), direction);
        }
    }

    /// A later host may say more about itself. A helper that does not know a
    /// field leaves it out; the ones it knows it takes as strictly as ever.
    #[test]
    fn host_information_needs_its_fields_and_leaves_out_others() {
        let info = HostInfo {
            version: "0.1.0".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            release: None,
            user: "ada".into(),
            elevated: false,
            default_shell: Shell::Bash,
            shells: vec![Shell::Sh, Shell::Bash],
        };
        let json = r#"{"version":"0.1.0","os":"linux","arch":"x86_64","release":null,"user":"ada","elevated":false,"default_shell":"bash","shells":["sh","bash"]}"#;
        assert_eq!(serde_json::to_string(&info).unwrap(), json);
        assert_eq!(serde_json::from_str::<HostInfo>(json).unwrap(), info);
        for more in [
            json.replacen('{', r#"{"host":"x","#, 1),
            json.replacen('}', r#","cores":8,"disks":[{"name":"a","free":null}]}"#, 1),
        ] {
            let read = serde_json::from_str::<HostInfo>(&more).unwrap();
            assert_eq!(read, info, "{more}");
            // What is passed on or printed is made of the fields that are known.
            assert_eq!(serde_json::to_string(&read).unwrap(), json);
        }
        for bad in [
            json.replacen(r#""release":null,"#, "", 1),
            json.replacen(r#""elevated":false"#, r#""elevated":"no""#, 1),
            json.replacen(
                r#""elevated":false"#,
                r#""elevated":false,"elevated":true"#,
                1,
            ),
            json.replacen(r#""shells":["sh","bash"]"#, r#""shells":["sh","fish"]"#, 1),
            json.replacen('{', r#"{"user":"eve","#, 1),
        ] {
            assert!(serde_json::from_str::<HostInfo>(&bad).is_err(), "{bad}");
        }
    }

    proptest! {
        #[test]
        fn parse_request_never_panics(payload in proptest::collection::vec(any::<u8>(), 0..2048)) {
            let _ = parse_request(&payload);
        }

        #[test]
        fn any_path_that_is_accepted_survives_the_wire(seq in 1u64.., path in "[^\0]{1,200}") {
            let request = Request::Pull(PullHeader { seq, path });
            prop_assert_eq!(parse_request(&encode_request(&request)), Ok(request));
        }
    }
}
