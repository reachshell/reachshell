//! Relay, host and helper together over loopback: real tunnel, real SSH, real
//! child processes.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use reach_audit::{Note, Record, compare};
use reach_client::ipc::IpcError;
use reach_client::ipc::frame::{ErrorKind, Reply, Request, State};
use reach_client::{ExecError, Exit, TransferError, open};
use reach_e2e::{
    LABEL, Rig, Terminal, beside_files, content, exec, native, only_log, skipped_in_part,
    start_relay, start_relay_to_kill, within,
};
use reach_host::{ConnectorError, EndReason, Host, HostConfig, HostEvent, SpendReason};
use reach_proto::ids::{AccessToken, RelayUrl};
use reach_proto::limits::TRANSFER_BLOCK;
use reach_proto::relay::Role;
use reach_proto::transfer::{Direction, Failure};
use reach_tunnel::TunnelError;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};

const LIMIT: Duration = Duration::from_secs(30);

fn hello() -> &'static str {
    native("echo hello", "[Console]::Out.Write(\"hello`n\")")
}

fn both_streams() -> &'static str {
    native(
        "printf out; printf err >&2; exit 3",
        "[Console]::Out.Write('out'); [Console]::Error.Write('err'); exit 3",
    )
}

fn nothing() -> &'static str {
    native("true", "exit 0")
}

#[tokio::test]
async fn happy_path_three_commands_then_disconnect() {
    let mut rig = Rig::start().await;
    let session = rig.session().await;

    let first = exec(&session, hello(), LIMIT).await;
    assert_eq!(first.ended, Ok(Exit::Code(0)));
    assert_eq!(first.stdout, b"hello\n");
    let second = exec(&session, both_streams(), LIMIT).await;
    assert_eq!(second.ended, Ok(Exit::Code(3)));
    assert_eq!(second.stdout, b"out");
    assert_eq!(second.stderr, b"err");
    let third = exec(&session, nothing(), LIMIT).await;
    assert_eq!(third.ended, Ok(Exit::Code(0)));
    assert!(third.stdout.is_empty() && third.stderr.is_empty());

    within("disconnect", session.disconnect()).await;
    let (events, ended, spent) = rig.spent().await;
    assert_eq!(ended, Some(EndReason::HelperDisconnected));
    assert_eq!(spent, SpendReason::SessionEnded);
    let started: Vec<u64> = events
        .iter()
        .filter_map(|event| match event {
            HostEvent::CommandStarted { seq, .. } => Some(*seq),
            _ => None,
        })
        .collect();
    assert_eq!(started, [1, 2, 3]);
    assert_eq!(rig.no_stream().await, TunnelError::NoHost);
}

#[tokio::test]
async fn both_audit_logs_verify_and_agree_per_command() {
    let mut rig = Rig::start().await;
    let pending = rig.helper().await;
    let code = pending.code();
    rig.approve(code).await;
    let session = within("approval", pending.approved(&rig.helper_logs()))
        .await
        .unwrap();
    for text in [hello(), both_streams(), nothing()] {
        exec(&session, text, LIMIT).await.ended.unwrap();
    }
    within("disconnect", session.disconnect()).await;
    rig.spent().await;

    let host = only_log(&rig.host_logs());
    let helper = only_log(&rig.helper_logs());
    // Three commands, the opening and the end.
    assert_eq!((host.records.len(), helper.records.len()), (8, 8));
    let Record::SessionOpened {
        verification_code, ..
    } = &host.records[0].1
    else {
        panic!("a log starts with the opening");
    };
    assert!(*verification_code == code.to_string(), "another code");
    let found = compare(&helper, &host).unwrap();
    assert_eq!((found.differences, found.notes), (vec![], vec![]));
}

/// A command, a transfer each way, a question and a push the host refuses.
#[tokio::test]
async fn the_logs_of_a_session_with_transfers_agree() {
    let mut rig = Rig::start().await;
    let session = rig.session().await;
    let place = |name: &str| rig.dir.path().join(name);
    let on_host = place("on-host").to_str().unwrap().to_owned();
    let (local, fetched) = (place("local"), place("fetched"));
    std::fs::write(&local, "content").unwrap();

    exec(&session, both_streams(), LIMIT).await.ended.unwrap();
    let push = || session.push(&local, &on_host, false);
    within("the push", push()).await.unwrap();
    // Replacing is known to the helper alone.
    std::fs::write(&fetched, "old").unwrap();
    let pull = session.pull(&on_host, &fetched, true);
    assert!(within("the pull", pull).await.unwrap().replaced);
    within("the question", session.info()).await.unwrap();
    assert_eq!(
        within("the refused push", push()).await,
        Err(TransferError::Remote(Failure::Exists))
    );
    within("disconnect", session.disconnect()).await;
    rig.spent().await;

    let found = compare(&only_log(&rig.helper_logs()), &only_log(&rig.host_logs())).unwrap();
    // Also of the refusal, since both have it with its reason.
    assert_eq!((found.differences, found.notes), (vec![], vec![]));
}

/// Of each size a push takes the content to the host and a pull brings it back:
/// nothing, less than a block, whole blocks, and more than may be on the way.
#[tokio::test]
async fn a_file_goes_to_the_host_and_comes_back_the_same() {
    let mut rig = Rig::start().await;
    let session = rig.session().await;
    let dir = tempfile::tempdir().unwrap();
    let mut wanted = Vec::new();
    for (n, size) in [0, 5, 2 * TRANSFER_BLOCK, 20 * TRANSFER_BLOCK + 7]
        .into_iter()
        .enumerate()
    {
        let content = content(size);
        let place = |what: &str| dir.path().join(format!("{what} {n} \u{fc}"));
        let (local, there, back) = (place("local"), place("there"), place("back"));
        std::fs::write(&local, &content).unwrap();
        let on_host = there.to_str().unwrap();

        let sent = within("the push", session.push(&local, on_host, false)).await;
        assert!(std::fs::read(&there).unwrap() == content, "{size}");
        let fetched = within("the pull", session.pull(on_host, &back, false)).await;
        assert!(std::fs::read(&back).unwrap() == content, "{size}");
        // The same size and hash, and neither replaced anything.
        let sent = sent.unwrap();
        assert_eq!((sent.size, sent.replaced), (size as u64, false));
        assert_eq!(fetched, Ok(sent));
        wanted.push((Direction::ToHost, on_host.to_owned()));
        wanted.push((Direction::FromHost, on_host.to_owned()));
    }
    assert_eq!(
        beside_files(dir.path()),
        [""; 0].map(std::path::PathBuf::from)
    );
    within("disconnect", session.disconnect()).await;
    let (events, _, _) = rig.spent().await;

    // The host person was shown each of them.
    let shown: Vec<_> = events
        .into_iter()
        .filter_map(|event| match event {
            HostEvent::TransferStarted {
                direction, path, ..
            } => Some((direction, path)),
            _ => None,
        })
        .collect();
    assert_eq!(shown, wanted);
    let found = compare(&only_log(&rig.helper_logs()), &only_log(&rig.host_logs())).unwrap();
    assert_eq!((found.differences, found.notes), (vec![], vec![]));
}

/// `dir` as a path relative to where commands start, which is the home
/// directory. Nothing if they are on two drives.
fn from_home(dir: &Path) -> Option<PathBuf> {
    let home = std::env::home_dir().unwrap().canonicalize().unwrap();
    let dir = dir.canonicalize().unwrap();
    let (mut home, mut dir) = (home.components(), dir.components());
    if cfg!(windows) && home.next() != dir.next() {
        return None;
    }
    assert_eq!(home.next(), dir.next(), "the root");
    Some(home.map(|_| "..").collect::<PathBuf>().join(dir))
}

/// The path of transfer `seq` as the host person sees it: the text of its block,
/// with the lines the program broke put together again.
fn path_on_screen(screen: &str, seq: u64) -> String {
    let (_, from) = screen.split_once(&format!("Transfer {seq}, ")).unwrap();
    let mut path = String::new();
    for line in from.lines().skip(1) {
        let Some((marker, text)) = line
            .split_at_checked(2)
            .filter(|(m, _)| *m == "> " || *m == ">+")
        else {
            break;
        };
        if marker == "> " && !path.is_empty() {
            path.push('\n');
        }
        path.extend(text.chars().filter(|c| !"\u{2068}\u{2069}".contains(*c)));
    }
    path
}

/// A path reaches the file system of the host exactly as the helper named it,
/// whatever a terminal makes of it, and what the host person sees leaves a sign
/// for what cannot be shown.
#[tokio::test]
async fn an_awkward_path_names_that_file_and_is_shown_clean() {
    let (mut terminal, session) = Terminal::session(Rig::start().await).await;
    let dir = tempfile::tempdir().unwrap();
    let there = dir.path().join("there");
    std::fs::create_dir(&there).unwrap();
    let local = dir.path().join("local");
    std::fs::write(&local, b"content").unwrap();
    let absolute = |name: &str| there.join(name).to_str().unwrap().to_owned();

    // The name, and how it looks. Windows allows no control character in one.
    let mut names = vec![(
        "\u{5e9}\u{5dc}\u{5d5}\u{5dd} abc",
        "\u{5e9}\u{5dc}\u{5d5}\u{5dd} abc",
    )];
    let control = [
        ("a\tb", "a\u{fffd}b"),
        ("a\nb", "a\u{fffd}\nb"),
        ("a\u{1b}[2Jb", "a\u{fffd}[2Jb"),
    ];
    if cfg!(unix) {
        names.extend(control);
    }
    let mut paths: Vec<_> = names
        .iter()
        .map(|&(name, look)| (absolute(name), absolute(look), name))
        .collect();
    if cfg!(windows) {
        // A drive and backslashes, as a person there writes it.
        let written = absolute("back slash").replace('/', "\\");
        assert_eq!(&written[1..3], ":\\");
        paths.push((written.clone(), written, "back slash"));
    }
    match from_home(&there) {
        Some(relative) => {
            let relative = relative.join("relative").to_str().unwrap().to_owned();
            assert!(Path::new(&relative).is_relative());
            paths.push((relative.clone(), relative, "relative"));
        }
        None => skipped_in_part("home and temporary directory are on two drives"),
    }

    let mut seq = 0;
    let mut wanted = Vec::new();
    for (path, look, name) in &paths {
        let sent = within("the push", session.push(&local, path, false)).await;
        assert!(sent.is_ok(), "{path:?}: {sent:?}");
        wanted.push((*name).to_owned());
        wanted.sort();
        // Exactly that name, and no other.
        let mut found: Vec<_> = std::fs::read_dir(&there)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        found.sort();
        assert_eq!(found, wanted);
        // Another content, so that it is this file that comes back.
        std::fs::write(there.join(name), name).unwrap();
        let back = dir.path().join("back");
        let fetched = within("the pull", session.pull(path, &back, true)).await;
        assert!(fetched.is_ok(), "{path:?}: {fetched:?}");
        assert_eq!(std::fs::read(&back).unwrap(), name.as_bytes());

        for (end, direction) in [("written", "to"), ("sent", "from")] {
            seq += 1;
            terminal
                .shows(&format!("Transfer {seq}, {direction} this computer"))
                .await;
            terminal
                .shows(&format!("(transfer {seq} finished: {end}"))
                .await;
            assert_eq!(&path_on_screen(&terminal.text(), seq), look);
        }
    }
    let screen = terminal.text();
    assert!(!screen.contains(['\t', '\u{1b}']), "{screen:?}");

    // Paths that name no file: refused with the reason that is documented.
    let directory = there.to_str().unwrap().to_owned();
    let mut refused = vec![(directory, Failure::IsADirectory, Failure::NotAFile)];
    if cfg!(windows) {
        for (name, _) in control {
            refused.push((absolute(name), Failure::Io, Failure::Io));
        }
    }
    // Two pushes and a pull of each.
    let last = seq + 3 * refused.len() as u64;
    for (path, push, pull) in refused {
        for force in [false, true] {
            let sent = within("the push", session.push(&local, &path, force)).await;
            assert_eq!(sent, Err(TransferError::Remote(push)), "{path:?}");
        }
        let nothing = dir.path().join("nothing");
        let fetched = within("the pull", session.pull(&path, &nothing, false)).await;
        assert_eq!(fetched, Err(TransferError::Remote(pull)), "{path:?}");
        assert!(!nothing.exists());
    }
    assert_eq!(std::fs::read_dir(&there).unwrap().count(), paths.len());

    within("disconnect", session.disconnect()).await;
    terminal.finished().await.unwrap();
    let logs = |side| only_log(&terminal.dir.path().join(side));
    let (helper, host) = (logs("helper"), logs("host"));
    // The log has the path as it was sent.
    for (path, ..) in &paths {
        let has = |(_, record): &(u64, Record)| matches!(record, Record::TransferStarted { path: logged, .. } if logged == path);
        assert_eq!(host.records.iter().filter(|record| has(record)).count(), 2);
    }
    let found = compare(&helper, &host).unwrap();
    assert_eq!(found.differences, []);
    // None for what both have as refused, which are the first three, of the
    // directory. The others, on Windows, both have as failed with an error.
    let failed: Vec<_> = (seq + 4..=last).map(|seq| Note::CutShort { seq }).collect();
    assert_eq!(found.notes, failed);
}

/// What `info` and `sessions` ask, from the local socket to the host core. The
/// two commands themselves are tested on the executable.
#[tokio::test]
async fn info_and_sessions_through_all_three_roles() {
    let mut rig = Rig::start().await;
    let (process, code) = rig.session_process("one").await;
    let status = |state| {
        let code = code.to_string();
        let host_label = String::new();
        vec![Reply::Status {
            state,
            code,
            host_label,
        }]
    };
    assert_eq!(process.sockets.list_sessions().unwrap(), ["one"]);
    assert_eq!(process.ask(Request::Status).await, status(State::Pending));
    // Nothing is asked of a host that has not approved.
    let early = process.ask(Request::Info).await;
    assert!(
        matches!(
            early.as_slice(),
            [Reply::Error {
                kind: ErrorKind::NotActive,
                ..
            }]
        ),
        "{early:?}"
    );

    rig.approve(code).await;
    assert_eq!(process.ask(Request::Wait).await, [Reply::Approved]);
    assert_eq!(process.ask(Request::Status).await, status(State::Active));
    let answer = process.ask(Request::Info).await;
    let [Reply::Info { info }] = answer.as_slice() else {
        panic!("no information: {answer:?}");
    };
    // The host is this computer.
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(info.os, std::env::consts::OS);
    assert_eq!(info.arch, std::env::consts::ARCH);
    assert!(info.shells.contains(&info.default_shell), "{info:?}");
    assert!(matches!(rig.event().await, HostEvent::InfoSent { seq: 1 }));

    // The host ends it, and the list has nothing but the reason.
    within("disconnect", rig.handle.disconnect()).await;
    rig.spent().await;
    let sockets = process.sockets.clone();
    process.over().await;
    assert_eq!(sockets.list_sessions().unwrap(), [""; 0]);
    let asked = within("no session", sockets.request("one", Request::Status)).await;
    assert!(matches!(asked.err(), Some(IpcError::NoSession)));
    let ended = "the host ended the session".to_owned();
    assert_eq!(
        sockets.notes(),
        [("one".to_owned(), ErrorKind::NotActive, ended)]
    );
    let found = compare(&only_log(&rig.helper_logs()), &only_log(&rig.host_logs())).unwrap();
    assert_eq!((found.differences, found.notes), (vec![], vec![]));
}

/// The session ends under a transfer, wherever that has got to, and the host
/// refuses one. The two sides count what they moved for themselves.
#[tokio::test]
async fn the_logs_of_a_session_that_ends_under_a_transfer_agree() {
    for to_host in [true, false] {
        let mut rig = Rig::start().await;
        let session = rig.session().await;
        let place = |name: &str| rig.dir.path().join(name);
        let (from, to) = (place("from"), place("to"));
        let missing = place("missing").to_str().unwrap().to_owned();
        let refused = within("the refusal", session.pull(&missing, &to, false)).await;
        assert_eq!(refused, Err(TransferError::Remote(Failure::NotFound)));

        std::fs::write(&from, vec![7; 64 * 1024 * 1024]).unwrap();
        let (from_text, to_text) = (from.to_str().unwrap(), to.to_str().unwrap());
        let running = async {
            if to_host {
                session.push(&from, to_text, false).await
            } else {
                session.pull(from_text, &to, false).await
            }
        };
        let end = async {
            while !matches!(rig.event().await, HostEvent::TransferStarted { seq: 2, .. }) {}
            within("disconnect", session.disconnect()).await;
        };
        // Usually lost; done if the end came too late.
        let (_, ()) = tokio::join!(running, end);
        rig.spent().await;

        let found = compare(&only_log(&rig.helper_logs()), &only_log(&rig.host_logs())).unwrap();
        assert_eq!(found.differences, [], "to the host: {to_host}");
        // Both have the refusal with its reason: only the other can be open.
        let open = |note: &Note| {
            matches!(
                note,
                Note::CutShort { seq } | Note::NotKept { seq } | Note::EndUnseen { seq } if *seq == 2
            )
        };
        assert!(found.notes.iter().all(open), "{:?}", found.notes);
    }
}

/// Passes bytes on until either end is gone, `slowly` or as fast as it can.
async fn pass(mut from: impl AsyncRead + Unpin, mut to: impl AsyncWrite + Unpin, slowly: bool) {
    let mut buffer = [0; 16 * 1024];
    // A connection that was reset is over, as at any box on the way.
    while let Ok(read @ 1..) = from.read(&mut buffer).await {
        if to.write_all(&buffer[..read]).await.is_err() {
            break;
        }
        if slowly {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
    let _ = to.shutdown().await;
}

/// A way to the relay that holds little and takes slowly what the helper sends.
async fn narrow_way(relay: &str) -> String {
    const LITTLE: u32 = 32 * 1024;
    let relay = relay.strip_prefix("ws://").unwrap().to_owned();
    let socket = TcpSocket::new_v4().unwrap();
    // The connections inherit these.
    socket.set_recv_buffer_size(LITTLE).unwrap();
    socket.set_send_buffer_size(LITTLE).unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = socket.listen(8).unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        // The first is the host's, and the second the helper's.
        let mut count = 0;
        while let Ok((near, _)) = listener.accept().await {
            count += 1;
            let far = TcpStream::connect(relay.as_str()).await.unwrap();
            let (from_near, to_near) = near.into_split();
            let (from_far, to_far) = far.into_split();
            tokio::spawn(pass(from_near, to_far, count == 2));
            tokio::spawn(pass(from_far, to_near, false));
        }
    });
    url
}

/// The helper disconnects while much is on its way in both directions. A system
/// resets a connection that is closed before all that came was read, and drops
/// what it had still to send, the goodbye at the end of it. The host person is to
/// see, and both logs to have, that it was the helper who ended the session.
#[tokio::test]
async fn a_helper_that_leaves_under_load_is_not_a_lost_connection() {
    // How much is under way in the moment of the end is chance.
    for _ in 0..5 {
        a_helper_leaves_under_load().await;
    }
}

async fn a_helper_leaves_under_load() {
    let relay = start_relay(None).await;
    let mut rig = Rig::at(&narrow_way(&relay).await, None).await;
    let session = rig.session().await;
    let place = |name: String| rig.dir.path().join(name).to_str().unwrap().to_owned();
    let source = place("source".to_owned());
    let file = std::fs::File::create(&source).unwrap();
    file.set_len(256 * 1024 * 1024).unwrap();
    let targets = [0, 1, 2, 3].map(|n| place(format!("target {n}")));
    let transfers =
        futures_util::future::join_all(targets.iter().enumerate().map(async |(n, target)| {
            if n % 2 == 0 {
                session.pull(&source, Path::new(target), false).await
            } else {
                session.push(Path::new(&source), target, false).await
            }
        }));
    let ending = async {
        for _ in &targets {
            while !matches!(rig.event().await, HostEvent::TransferStarted { .. }) {}
        }
        within("disconnect", session.disconnect()).await;
        rig.spent().await.1
    };
    let (moved, ended) = tokio::join!(transfers, ending);
    assert!(
        moved.iter().all(|moved| *moved == Err(TransferError::Lost)),
        "{moved:?}"
    );
    assert_eq!(ended, Some(EndReason::HelperDisconnected));
    for logs in [rig.host_logs(), rig.helper_logs()] {
        let log = only_log(&logs);
        let Some((_, Record::SessionClosed { reason })) = log.records.last() else {
            panic!("{:?}", log.records.last());
        };
        assert_eq!(reason, "helper disconnected", "{}", logs.display());
    }
}

/// The relay dies under a session. Neither side said goodbye, and neither is
/// told that the other did: to both the connection was lost, on the screen and
/// in the log.
#[tokio::test]
async fn a_relay_that_dies_is_a_lost_connection_and_nobodys_goodbye() {
    let (url, relay) = start_relay_to_kill(None).await;
    let mut rig = Rig::at(&url, None).await;
    let session = rig.session().await;
    let ran = exec(&session, hello(), LIMIT).await;
    assert_eq!(ran.ended, Ok(Exit::Code(0)));

    relay.abort();
    let (_, ended, _) = rig.spent().await;
    assert_eq!(ended, Some(EndReason::ConnectionLost));
    within("the helper to notice", session.closed()).await;
    within("disconnect", session.disconnect()).await;
    for logs in [rig.host_logs(), rig.helper_logs()] {
        let log = only_log(&logs);
        let Some((_, Record::SessionClosed { reason })) = log.records.last() else {
            panic!("{:?}", log.records.last());
        };
        assert_eq!(reason, "connection lost", "{}", logs.display());
    }
}

/// The session ends under a command: the host kills it, the helper loses it.
#[tokio::test]
async fn the_logs_of_a_session_that_ends_under_a_command_agree() {
    let mut rig = Rig::start().await;
    let session = rig.session().await;
    let slow = native("echo begun; sleep 600", "'begun'; Start-Sleep 600");
    let running = exec(&session, slow, Duration::from_secs(900));
    let end = async {
        while !matches!(rig.event().await, HostEvent::CommandOutput { .. }) {}
        within("disconnect", session.disconnect()).await;
    };
    let (ran, ()) = tokio::join!(running, end);
    assert_eq!(ran.ended, Err(ExecError::Lost));
    rig.spent().await;

    let found = compare(&only_log(&rig.helper_logs()), &only_log(&rig.host_logs())).unwrap();
    assert_eq!(found.differences, []);
    assert_eq!(found.notes, [Note::CutShort { seq: 1 }]);
}

#[tokio::test]
async fn relay_with_access_token_end_to_end() {
    const TOKEN: &str = "e2e-access-token";
    let relay = start_relay(Some(TOKEN)).await;
    let mut rig = Rig::at(&relay, Some(TOKEN)).await;
    assert_eq!(
        rig.invite.access_token.as_ref().map(AccessToken::expose),
        Some(TOKEN),
        "the invite carries the token"
    );

    // Neither side gets past the relay without it.
    let url = RelayUrl::parse(&relay).unwrap();
    for token in [None, Some(AccessToken::parse("e2e-access-tokem").unwrap())] {
        let refused = within(
            "the relay",
            reach_tunnel::connect(&url, token.as_ref(), &rig.invite.session_id, Role::Helper),
        )
        .await
        .err();
        assert_eq!(refused, Some(TunnelError::Unauthorized));
    }
    let config = HostConfig {
        relay: url,
        access_token: None,
        audit_dir: rig.dir.path().join("other-host"),
        command_files: Some(rig.dir.path().join("command_files")),
    };
    let (_handle, mut events) = Host::start(config).await.unwrap();
    assert!(matches!(
        within("the relay's name", events.recv()).await,
        Some(HostEvent::RelayConnecting { .. })
    ));
    // Refused: no invite.
    assert!(matches!(
        within("the refusal", events.recv()).await,
        Some(HostEvent::RelayFailed {
            error: ConnectorError::Unauthorized
        })
    ));

    let stream = rig.tunnel().await;
    let pending = within(
        "the sign-in",
        open(stream, &rig.invite, &rig.key("device_key"), LABEL),
    )
    .await
    .unwrap();
    rig.approve(pending.code()).await;
    let session = within("approval", pending.approved(&rig.helper_logs()))
        .await
        .unwrap();
    let said = exec(&session, hello(), LIMIT).await;
    assert_eq!(said.ended, Ok(Exit::Code(0)));
    assert_eq!(said.stdout, b"hello\n");
}

/// The host fails under a command and a transfer. What its log has of them fits
/// what an honest helper's has.
#[cfg(debug_assertions)] // A panic can be planted in no other build.
#[tokio::test]
async fn the_logs_of_a_session_in_which_the_host_failed_agree() {
    for what in ["command", "push", "pull"] {
        let mut rig = Rig::start().await;
        let session = rig.session().await;
        let (here, there) = (rig.dir.path().join("here"), rig.dir.path().join("there"));
        std::fs::write(&here, vec![7; 3 * TRANSFER_BLOCK]).unwrap();
        let (from, to) = (here.to_str().unwrap(), there.to_str().unwrap());
        rig.handle.plant_a_panic(reach_host::PanicAt::Work);
        match what {
            "command" => {
                let slow = native("echo begun; sleep 600", "'begun'; Start-Sleep 600");
                let ran = exec(&session, slow, Duration::from_secs(900)).await;
                assert!(
                    matches!(ran.ended, Ok(Exit::Killed) | Err(ExecError::Lost)),
                    "{ran:?}"
                );
            }
            "push" => drop(
                within("a push", session.push(&here, to, false))
                    .await
                    .unwrap_err(),
            ),
            _ => drop(
                within("a pull", session.pull(from, &there, false))
                    .await
                    .unwrap_err(),
            ),
        }
        let (_, ended, _) = rig.spent().await;
        assert_eq!(ended, Some(EndReason::HostFailed), "{what}");
        within("disconnect", session.disconnect()).await;
        assert!(!there.exists(), "{what}");

        let found = compare(&only_log(&rig.helper_logs()), &only_log(&rig.host_logs())).unwrap();
        assert_eq!(found.differences, [], "{what}");
        assert_eq!(found.notes, [Note::CutShort { seq: 1 }], "{what}");
    }
}
