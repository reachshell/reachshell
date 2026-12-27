//! Relay, host and helper together over loopback: real tunnel, real SSH, real
//! child processes.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::time::Duration;

use reach_audit::{Record, Side, Verified};
use reach_client::{Exit, open};
use reach_e2e::{LABEL, Rig, exec, native, start_relay, within};
use reach_host::{ConnectorError, EndReason, Host, HostConfig, HostEvent, SpendReason};
use reach_proto::ids::{AccessToken, RelayUrl};
use reach_proto::relay::Role;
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

/// The one log in `dir`, its chain checked.
fn log(dir: &std::path::Path) -> Verified {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    reach_audit::verify(&files.pop().unwrap()).expect("the chain holds")
}

/// What the two logs have to agree on, per command.
fn commands(log: &Verified) -> Vec<(u64, String)> {
    let mut commands: Vec<(u64, String)> = log
        .records
        .iter()
        .filter_map(|(_, record)| match record {
            Record::CommandStarted {
                seq,
                text,
                text_sha256,
                ..
            } => Some((*seq, format!("started {text_sha256} {text}"))),
            Record::CommandFinished {
                seq,
                exit,
                stdout_sha256,
                stderr_sha256,
                ..
            } => Some((
                *seq,
                format!("finished {exit:?} {stdout_sha256} {stderr_sha256}"),
            )),
            _ => None,
        })
        .collect();
    commands.sort();
    commands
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

    let host = log(&rig.host_logs());
    let helper = log(&rig.helper_logs());
    assert!(host.closed && helper.closed);
    assert_eq!(commands(&host).len(), 6);
    assert_eq!(commands(&host), commands(&helper));
    let opened = |log: &Verified| match &log.records[0].1 {
        Record::SessionOpened {
            side,
            session_id,
            host_key,
            device_key,
            verification_code,
            ..
        } => (
            side.clone(),
            [session_id, host_key, device_key, verification_code].map(String::clone),
        ),
        other => panic!("a log starts with the opening, not {other:?}"),
    };
    let ((host_side, host_said), (helper_side, helper_said)) = (opened(&host), opened(&helper));
    assert_eq!((host_side, helper_side), (Side::Host, Side::Helper));
    assert_eq!(host_said, helper_said);
    assert_eq!(host_said[3], code.to_string());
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
