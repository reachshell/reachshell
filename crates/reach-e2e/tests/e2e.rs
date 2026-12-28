//! Relay, host and helper together over loopback: real tunnel, real SSH, real
//! child processes.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::time::Duration;

use reach_audit::{Note, Record, compare};
use reach_client::ipc::IpcError;
use reach_client::ipc::frame::{ErrorKind, Reply, Request, State};
use reach_client::{ExecError, Exit, TransferError, open};
use reach_e2e::{LABEL, Rig, beside_files, exec, native, only_log, start_relay, within};
use reach_host::{ConnectorError, EndReason, Host, HostConfig, HostEvent, SpendReason};
use reach_proto::ids::{AccessToken, RelayUrl};
use reach_proto::limits::TRANSFER_BLOCK;
use reach_proto::relay::Role;
use reach_proto::transfer::{Direction, Failure};
use reach_tunnel::TunnelError;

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
    assert_eq!(*verification_code, code.to_string());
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
    assert_eq!(found.differences, []);
    assert_eq!(found.notes, [Note::CutShort { seq: 5 }]);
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
        let content: Vec<u8> = (0..size)
            .map(|at| (at / TRANSFER_BLOCK + at * 7) as u8)
            .collect();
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
        assert_eq!(found.notes.first(), Some(&Note::CutShort { seq: 1 }));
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
