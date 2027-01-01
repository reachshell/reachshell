//! The security invariants of `docs/architecture/threat-model.md`, each through
//! the full stack: relay, host core and helper.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use data_encoding::BASE64URL_NOPAD;
#[cfg(windows)]
use futures_util::StreamExt;
use reach_audit::Record;
#[cfg(windows)]
use reach_client::ipc::LocalSockets;
#[cfg(windows)]
use reach_client::ipc::frame::Request;
use reach_client::{ConnectError, ExecError, Exit, TransferError, open};
use reach_e2e::{
    AuthReply, Direction, Family, Found, LABEL, Mitm, PATIENCE, RawSsh, Rig, Secret, SshMessage,
    Terminal, beside_files, content, everything_in, exec, find_private_key, logs, native, only_log,
    process, push_header, read_all, spellings, start_relay, whole, with_hostile_host, within,
};
use reach_host::{Decision, Host, HostConfig, HostEvent, SpendReason};
use reach_proto::code::VerificationCode;
use reach_proto::ids::{AccessToken, HostKeyFingerprint, RelayUrl};
use reach_proto::invite::Invite;
use reach_proto::limits::{MAX_TRANSFER_SIZE, TRANSFER_BLOCK, TRANSFER_HASH_LEN};
use reach_proto::relay::Role;
use reach_proto::transfer::{ACK, Failure, REPLACED_LINE};
use reach_term::require_interactive;
use russh::keys::key::safe_rng;
use russh::keys::ssh_key::private::KeypairData;
use russh::keys::{Algorithm, PrivateKey, PublicKeyOrCertificate};
use russh::{Preferred, client, kex, server};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, mpsc};

const LIMIT: Duration = Duration::from_secs(30);

fn code() -> VerificationCode {
    "483921".parse().unwrap()
}

/// A command that leaves a file behind.
fn leave(marker: &Path) -> String {
    let path = marker.display();
    native(
        format!("echo ran > '{path}'"),
        format!("Set-Content -LiteralPath '{path}' ran"),
    )
}

fn header(seq: u64) -> Vec<u8> {
    format!(r#"{{"seq":{seq},"shell":null,"timeout_secs":30}}"#).into_bytes()
}

/// A raw client that has signed in with the invite; the session is pending.
async fn pending_raw(rig: &Rig) -> RawSsh<reach_tunnel::TunnelStream> {
    let mut raw = rig.raw().await;
    let proved = within("the key", raw.prove_key(LABEL)).await.unwrap();
    assert_eq!(
        proved,
        AuthReply::Failure {
            partial_success: true
        }
    );
    let password = rig.password(code());
    let admitted = within("the secret", raw.password(LABEL, &password))
        .await
        .unwrap();
    assert_eq!(admitted, AuthReply::Success);
    raw
}

/// Everything the host says before it has handled all that was sent.
async fn until_pong(raw: &mut RawSsh<reach_tunnel::TunnelStream>) -> Vec<SshMessage> {
    let mut said = Vec::new();
    // Twice: an answer that the host queued while handling the first may
    // follow its pong.
    for _ in 0..2 {
        raw.ping().await.expect("the connection is open");
        loop {
            match within("an answer", raw.message()).await {
                SshMessage::Pong => break,
                SshMessage::Gone => panic!("the host ended the connection"),
                message => said.push(message),
            }
        }
    }
    said
}

/// Reads up to the close of a channel.
async fn until_closed(raw: &mut RawSsh<reach_tunnel::TunnelStream>) -> Vec<SshMessage> {
    let mut said = Vec::new();
    loop {
        match within("the channel to close", raw.message()).await {
            SshMessage::Close(_) => return said,
            SshMessage::Gone => panic!("the host ended the connection"),
            message => said.push(message),
        }
    }
}

#[tokio::test]
async fn invariant_1_no_channel_before_approval() {
    let mut rig = Rig::start().await;
    let mut raw = pending_raw(&rig).await;
    raw.open_session(0).await.unwrap();
    rig.approval_request().await;
    let said = until_pong(&mut raw).await;
    assert_eq!(said, [], "a channel was answered before approval");

    rig.handle.decide(Decision::Deny).await;
    let refused = within("the end", async {
        let mut said = Vec::new();
        loop {
            match raw.message().await {
                SshMessage::Gone => return said,
                message => said.push(message),
            }
        }
    })
    .await;
    assert!(
        !refused
            .iter()
            .any(|message| matches!(message, SshMessage::Opened { .. })),
        "the held channel was opened after a refusal: {refused:?}"
    );
    let (events, _, spent) = rig.spent().await;
    assert_eq!(spent, SpendReason::Denied);
    assert!(events.is_empty(), "{events:?}");
    let logged = std::fs::read_dir(rig.host_logs()).unwrap().count();
    assert_eq!(logged, 0, "no session, so no log");
}

/// The SSH library drops requests for a channel it has not confirmed. This
/// pins that, and that the host would not run them either.
#[tokio::test]
async fn invariant_1_exec_for_an_unconfirmed_channel_runs_nothing() {
    let mut rig = Rig::start().await;
    let marker = rig.dir.path().join("marker");
    let mut raw = pending_raw(&rig).await;
    raw.open_session(0).await.unwrap();
    rig.approval_request().await;
    // The number of the held channel is not known yet: every likely one.
    for guess in 0..=16 {
        raw.request_exec(guess, &header(u64::from(guess) + 1))
            .await
            .unwrap();
        raw.command_text(guess, leave(&marker).as_bytes())
            .await
            .unwrap();
    }
    assert_eq!(until_pong(&mut raw).await, [], "the host answered a guess");

    // The host is still there, and the same packets work once approved.
    rig.handle.decide(Decision::Code(code())).await;
    assert!(matches!(rig.event().await, HostEvent::SessionActive { .. }));
    let theirs = match within("the channel", raw.message()).await {
        SshMessage::Opened { channel: 0, theirs } => theirs,
        other => panic!("expected the held channel, got {other:?}"),
    };
    assert!(theirs <= 16, "the guesses missed channel {theirs}");
    let control = rig.dir.path().join("control");
    raw.request_exec(theirs, &header(100)).await.unwrap();
    raw.command_text(theirs, leave(&control).as_bytes())
        .await
        .unwrap();
    let said = until_closed(&mut raw).await;
    assert!(said.contains(&SshMessage::ExitStatus(0, 0)), "{said:?}");
    assert!(control.exists(), "the approved command runs");
    assert!(
        !marker.exists(),
        "a command ran that was sent while pending"
    );

    drop(raw);
    let (events, _, _) = rig.spent().await;
    let started = events
        .iter()
        .filter(|event| matches!(event, HostEvent::CommandStarted { .. }))
        .count();
    assert_eq!(started, 1, "{events:?}");
}

/// The key exchange names of the first packet of one direction.
fn offered(recorded: &[Vec<u8>]) -> Vec<String> {
    let bytes = recorded.concat();
    let after_identification = bytes.iter().position(|byte| *byte == b'\n').unwrap() + 1;
    let packet = &bytes[after_identification..];
    // Packet length, padding length, message number, cookie.
    let list = &packet[4 + 1 + 1 + 16..];
    assert_eq!(packet[5], 20, "not a key exchange offer");
    let length = u32::from_be_bytes(list[..4].try_into().unwrap()) as usize;
    String::from_utf8(list[4..4 + length].to_vec())
        .unwrap()
        .split(',')
        .map(str::to_owned)
        // Not key exchanges: extension negotiation and strict key exchange.
        .filter(|name| !name.starts_with("ext-info") && !name.starts_with("kex-strict"))
        .collect()
}

/// All the name lists of the first packet of one direction, in their order.
fn name_lists(recorded: &[Vec<u8>]) -> Vec<Vec<String>> {
    let bytes = recorded.concat();
    let after_identification = bytes.iter().position(|byte| *byte == b'\n').unwrap() + 1;
    // Packet length, padding length, message number, cookie.
    let mut rest = &bytes[after_identification + 4 + 1 + 1 + 16..];
    (0..8)
        .map(|_| {
            let length = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
            let list = String::from_utf8(rest[4..4 + length].to_vec()).unwrap();
            rest = &rest[4 + length..];
            list.split(',').map(str::to_owned).collect()
        })
        .collect()
}

/// Each role has its own copy of the algorithm lists. What they put on the wire
/// is the one allowed set, the same from both.
#[tokio::test]
async fn invariant_2_both_roles_offer_the_one_allowed_algorithm_set() {
    let mut mitm = Mitm::start().await;
    let mut rig = Rig::at(&mitm.url, None).await;
    let (wire, pending) = tokio::join!(mitm.wire(), rig.helper());
    let [mut helper, mut host] = [Direction::ToHost, Direction::ToHelper]
        .map(|direction| name_lists(&wire.recorded(direction)));
    rig.approval_request().await;
    drop((pending, wire));

    // In the key exchange list each side also names the extensions it has, by
    // its role; `invariant_2_only_mlkem768x25519_from_both_roles` has the rest.
    helper.remove(0);
    host.remove(0);
    assert_eq!(helper, host, "the roles differ");
    // Host key, then cipher, MAC and compression for each direction. A MAC
    // list is sent although the one cipher authenticates by itself.
    for (at, allowed) in [
        (0, "ssh-ed25519"),
        (1, "chacha20-poly1305@openssh.com"),
        (2, "chacha20-poly1305@openssh.com"),
        (5, "none"),
        (6, "none"),
    ] {
        assert_eq!(helper[at], [allowed], "list {}", at + 1);
    }
}

fn classical() -> Preferred {
    Preferred {
        kex: Cow::Borrowed(&[
            kex::CURVE25519,
            kex::CURVE25519_PRE_RFC_8731,
            kex::EXTENSION_SUPPORT_AS_CLIENT,
            kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
            kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
        ]),
        ..Preferred::DEFAULT
    }
}

struct AnyKey;

impl client::Handler for AnyKey {
    type Error = russh::Error;

    async fn check_server_key(&mut self, _: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

struct Silent;

impl server::Handler for Silent {
    type Error = russh::Error;
}

#[tokio::test]
async fn invariant_2_only_mlkem768x25519_from_both_roles() {
    let mut mitm = Mitm::start().await;
    let mut rig = Rig::at(&mitm.url, None).await;

    // What both roles put on the wire.
    let (wire, pending) = tokio::join!(mitm.wire(), rig.helper());
    for direction in [Direction::ToHost, Direction::ToHelper] {
        assert_eq!(
            offered(&wire.recorded(direction)),
            ["mlkem768x25519-sha256"],
            "offered {direction:?}"
        );
    }
    rig.approval_request().await;
    drop((pending, wire));

    // The host against a helper that only knows classical exchanges.
    let mut mitm = Mitm::start().await;
    let mut rig = Rig::at(&mitm.url, None).await;
    let (wire, stream) = tokio::join!(mitm.wire(), rig.tunnel());
    let mut config = client::Config::default();
    config.preferred = classical();
    let refused = within(
        "the key exchange",
        client::connect_stream(Arc::new(config), stream, AnyKey),
    )
    .await
    .err();
    assert!(
        matches!(refused, Some(russh::Error::NoCommonAlgo { .. })),
        "the host went along: {refused:?}"
    );
    drop(wire);
    let (wire, session) = tokio::join!(mitm.wire(), rig.session());
    drop((wire, session));

    // The helper against a host that only knows classical exchanges.
    let mut mitm = Mitm::start().await;
    let rig = Rig::at(&mitm.url, None).await;
    let server = async {
        let leg = mitm.helper().await;
        leg.pair().await;
        let mut config = server::Config::default();
        config.keys = vec![PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap()];
        config.preferred = classical();
        if let Ok(session) = server::run_stream(Arc::new(config), leg.into_stream(), Silent).await {
            let _ = session.await;
        }
    };
    let key = rig.key("device_key");
    let helper = async {
        let stream = rig.tunnel().await;
        open(stream, &rig.invite, &key, LABEL).await.err()
    };
    let (failed, ()) = within("the refusal", async { tokio::join!(helper, server) }).await;
    assert!(
        matches!(failed, Some(ConnectError::KeyExchangeRefused)),
        "the helper went along: {failed:?}"
    );
}

#[tokio::test]
async fn invariant_3_helper_refuses_unpinned_host_key() {
    let mut rig = Rig::start().await;
    let mut fingerprint = rig.invite.host_key.0;
    fingerprint[31] ^= 1;
    let altered = Invite {
        host_key: HostKeyFingerprint(fingerprint),
        ..Invite::decode(&rig.invite_text).unwrap()
    };
    let stream = rig.tunnel().await;
    let failed = within(
        "the sign-in",
        open(stream, &altered, &rig.key("device_key"), LABEL),
    )
    .await
    .err();
    assert!(
        matches!(failed, Some(ConnectError::HostKeyMismatch)),
        "a key the invite does not name was accepted: {failed:?}"
    );
    // The refusal cost nothing: the true invite still works, and its request
    // for approval is the first thing the host has to say.
    let _session = rig.session().await;
}

#[tokio::test]
async fn invariant_4_invite_admits_one_session() {
    let mut rig = Rig::start().await;
    let session = rig.session().await;
    within("disconnect", session.disconnect()).await;
    // Until the host says that the invite is gone, and once after: whoever
    // gets through to it is turned away.
    let key = rig.key("device_key");
    let mut spent = None;
    within("the end of the invite", async {
        loop {
            while let Ok(event) = rig.events.try_recv() {
                if let HostEvent::InviteSpent { reason } = event {
                    spent = Some(reason);
                }
            }
            if let Ok(stream) = rig.tunnel_once().await {
                let second = open(stream, &rig.invite, &key, LABEL).await;
                assert!(second.is_err(), "the invite admitted a second session");
            }
            if spent.is_some() {
                break;
            }
        }
    })
    .await;
    assert_eq!(spent, Some(SpendReason::SessionEnded));
    assert_eq!(rig.no_stream().await, reach_tunnel::TunnelError::NoHost);
}

/// The executable's refusal to start without a terminal is tested on the real
/// binary (`invariant_5_host_no_gui_with_piped_stdio_refuses` in `reachshell`).
/// Here: the rule it applies, and that a host behind the terminal front end
/// does not outlive the person's means to see and stop it.
#[test]
fn invariant_5_host_requires_visible_terminal() {
    for (input, output) in [(false, true), (true, false), (false, false)] {
        assert!(
            require_interactive(input, output).is_err(),
            "terminal mode starts with input {input}, output {output}"
        );
    }
    assert!(require_interactive(true, true).is_ok());

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let rig = Rig::start().await;
        let (mut terminal, session) = Terminal::session(rig).await;
        let session = Arc::new(session);
        let family = Family::start(&session, Duration::from_secs(300)).await;
        terminal.shows("pid:").await;
        // Nobody can type "stop" any more.
        terminal.keyboard = None;
        terminal.finished().await.unwrap();
        process::assert_gone(&family.pids).await;
    });
}

/// What can end a session, or a command within one.
#[derive(Clone, Copy, Debug)]
enum Ending {
    HostDisconnects,
    HelperDisconnects,
    CommandTimesOut,
    HostIsInterrupted,
    ConnectionIsLost,
}

async fn ends_everything(ending: Ending) {
    let mut mitm = Mitm::start().await;
    let rig = Rig::at(&mitm.url, None).await;
    let limit = match ending {
        // Long enough for the processes to start, on a slow system too.
        Ending::CommandTimesOut => Duration::from_secs(native(8, 30)),
        _ => Duration::from_secs(300),
    };
    if let Ending::HostIsInterrupted = ending {
        let (wire, (mut terminal, session)) = tokio::join!(mitm.wire(), Terminal::session(rig));
        let family = Family::start(&Arc::new(session), limit).await;
        terminal.interrupt.take().unwrap().send(()).unwrap();
        process::assert_gone(&family.pids).await;
        terminal.finished().await.unwrap();
        drop(wire);
        return;
    }
    let mut rig = rig;
    let (wire, session) = tokio::join!(mitm.wire(), rig.session());
    let session = Arc::new(session);
    let family = Family::start(&session, limit).await;
    match ending {
        Ending::HostDisconnects => rig.handle.disconnect().await,
        Ending::HelperDisconnects => within("disconnect", session.disconnect()).await,
        Ending::CommandTimesOut => {
            let ended = within("the timeout", family.command).await.unwrap();
            assert_eq!(ended, Ok(Exit::TimedOut), "{ending:?}");
            process::assert_gone(&family.pids).await;
            return;
        }
        Ending::ConnectionIsLost => wire.cut(),
        Ending::HostIsInterrupted => unreachable!(),
    }
    process::assert_gone(&family.pids).await;
    let ended = within("the command", family.command).await.unwrap();
    assert!(
        matches!(ended, Ok(Exit::Killed) | Err(ExecError::Lost)),
        "{ending:?}: {ended:?}"
    );
    rig.spent().await;
}

#[tokio::test]
async fn invariant_6_session_end_kills_all_processes() {
    for ending in [
        Ending::HostDisconnects,
        Ending::HelperDisconnects,
        Ending::CommandTimesOut,
        Ending::HostIsInterrupted,
        Ending::ConnectionIsLost,
    ] {
        eprintln!("ending: {ending:?}");
        // Twice the usual patience: the timeout case waits out a command
        // limit of 30 seconds on Windows, after PowerShell has started three
        // processes, which a loaded CI runner can take long over.
        tokio::time::timeout(PATIENCE * 2, ends_everything(ending))
            .await
            .unwrap_or_else(|_| panic!("{ending:?} did not end"));
    }
}

fn described(errors: &mut Vec<String>, error: impl std::fmt::Display + std::fmt::Debug) {
    errors.push(format!("{error} | {error:?}"));
}

#[tokio::test]
async fn invariant_7_no_secret_in_any_log() {
    const TOKEN: &str = "invariant-seven-access-token";
    logs::capture();
    let relay = start_relay(Some(TOKEN)).await;
    let mut rig = Rig::at(&relay, Some(TOKEN)).await;
    let mut errors: Vec<String> = Vec::new();

    // Failures on the way in.
    let url = RelayUrl::parse(&relay).unwrap();
    let wrong = AccessToken::parse("not-the-token").unwrap();
    let refused = reach_tunnel::connect(&url, Some(&wrong), &rig.invite.session_id, Role::Helper);
    described(&mut errors, within("the relay", refused).await.unwrap_err());
    let damaged = &rig.invite_text[..rig.invite_text.len() - 4];
    described(&mut errors, Invite::decode(damaged).err().unwrap());
    let key_path = rig.dir.path().join("device_key");
    let key = rig.key("device_key");
    let other_fingerprint = Invite {
        host_key: HostKeyFingerprint([9; 32]),
        ..Invite::decode(&rig.invite_text).unwrap()
    };
    let stream = rig.tunnel().await;
    let failed = within("sign-in", open(stream, &other_fingerprint, &key, LABEL)).await;
    described(&mut errors, failed.err().unwrap());
    let mut wrong_secret = Invite::decode(&rig.invite_text).unwrap();
    wrong_secret.secret = reach_proto::ids::OneTimeSecret::from_bytes([3; 32]);
    let stream = rig.tunnel().await;
    let failed = within("sign-in", open(stream, &wrong_secret, &key, LABEL)).await;
    described(&mut errors, failed.err().unwrap());

    // A whole session.
    let pending = rig.helper().await;
    let verification = pending.code();
    rig.approve(verification).await;
    let session = within("approval", pending.approved(&rig.helper_logs()))
        .await
        .unwrap();
    let said = exec(
        &session,
        native("echo marker-in-output", "'marker-in-output'"),
        LIMIT,
    )
    .await;
    assert_eq!(said.ended, Ok(Exit::Code(0)));
    // Files both ways, and one that is not there. Their paths and content have the
    // marker that the diagnostic log must not have.
    let place = |name: &str| rig.dir.path().join(name);
    let (local, there) = (place("marker-in-local-path"), place("marker-in-path"));
    std::fs::write(&local, "marker-in-content").unwrap();
    let on_host = there.to_str().unwrap();
    let sent = within("the push", session.push(&local, on_host, false)).await;
    assert_eq!(sent.unwrap().size, 17);
    let back = place("marker-in-fetched-path");
    let fetched = within("the pull", session.pull(on_host, &back, false)).await;
    assert_eq!(fetched.unwrap().size, 17);
    let (missing, nothing) = (place("marker-in-missing-path"), place("nothing"));
    let failed = session.pull(missing.to_str().unwrap(), &nothing, false);
    let failed = within("the pull", failed).await.unwrap_err();
    assert_eq!(failed, TransferError::Remote(Failure::NotFound));
    described(&mut errors, failed);
    let refused = exec(&session, "a\0b", LIMIT).await;
    errors.push(format!("{refused:?}"));
    errors.push(String::from_utf8_lossy(&refused.stderr).into_owned());
    let too_long = exec(&session, "x", Duration::ZERO).await;
    described(&mut errors, too_long.ended.unwrap_err());
    within("disconnect", session.disconnect()).await;
    let gone = exec(&session, "true", LIMIT).await;
    described(&mut errors, gone.ended.unwrap_err());
    rig.spent().await;
    described(&mut errors, rig.no_stream().await);
    // A host that will not start.
    let config = HostConfig {
        relay: url,
        access_token: Some(AccessToken::parse(TOKEN).unwrap()),
        audit_dir: key_path.clone(),
        command_files: Some(key_path.with_file_name("command_files")),
    };
    described(&mut errors, Host::start(config).await.err().unwrap());
    errors.append(&mut rig.seen);

    // The secrets of this session.
    let stored = std::fs::read_to_string(&key_path).unwrap();
    let parsed = PrivateKey::from_openssh(&stored).unwrap();
    let KeypairData::Ed25519(pair) = parsed.key_data() else {
        panic!("the device key is Ed25519");
    };
    let seed: [u8; 32] = pair.private.to_bytes();
    let secret = rig.secret();
    let encoded_secret = BASE64URL_NOPAD.encode(&secret);
    let password = format!(
        "{encoded_secret}.{:06}",
        verification.to_string().replace(' ', "")
    );
    let mut key_spellings = spellings(&seed);
    // Any line of the stored file that holds key material.
    key_spellings.extend(
        stored
            .lines()
            .filter(|line| !line.starts_with('-'))
            .skip(1)
            .map(str::to_owned),
    );
    let never = [
        Secret {
            name: "the one-time secret",
            spellings: {
                let mut all = spellings(&secret);
                all.extend(spellings(password.as_bytes()));
                all.extend(spellings(encoded_secret.as_bytes()));
                all
            },
        },
        Secret {
            name: "the device's private key",
            spellings: key_spellings,
        },
        Secret {
            name: "the invite",
            spellings: spellings(rig.invite_text.trim_start_matches("rs1.").as_bytes()),
        },
    ];
    let token = Secret {
        name: "the access token",
        spellings: spellings(TOKEN.as_bytes()),
    };

    let lines = logs::lines();
    // The capture hears this workspace and the libraries, down to trace.
    for wanted in ["helper authenticated", "session approved", "session ended"] {
        assert!(
            lines
                .iter()
                .any(|line| line.is_ours() && line.text.contains(wanted)),
            "{wanted:?} was not captured"
        );
    }
    // The transfers are in it, by number and kind of failure.
    for wanted in ["transfer seq=2", "transfer failed seq=4 failure=NotFound"] {
        let wanted: Vec<_> = wanted.split(' ').collect();
        assert!(
            lines
                .iter()
                .any(|line| line.is_ours() && wanted.iter().all(|word| line.text.contains(word))),
            "{wanted:?} was not captured"
        );
    }
    for library in ["russh", "tungstenite"] {
        assert!(
            lines
                .iter()
                .any(|line| line.target.starts_with(library) && line.text.starts_with("TRACE")),
            "no trace line of {library} was captured"
        );
    }

    // No message from here on shows the text that was searched: it would put
    // what was found into the log of the test run.

    // Our diagnostic log, every level: no secret, no token, no code, nothing
    // of a command or its output.
    for line in lines.iter().filter(|line| line.is_ours()) {
        for entry in never.iter().chain([&token]) {
            assert!(
                !entry.found_in(&line.text),
                "{} is in the log, in a line of {}",
                entry.name,
                line.target
            );
        }
        for (name, data) in [
            ("a command or its output", "marker-in"),
            (
                "the verification code",
                &verification.to_string().replace(' ', ""),
            ),
        ] {
            assert!(
                !line.text.contains(data),
                "{name} is in the log, in a line of {}",
                line.target
            );
        }
    }
    // Error messages, as a person or an agent would see them.
    for (n, error) in errors.iter().enumerate() {
        for entry in never.iter().chain([&token]) {
            assert!(!entry.found_in(error), "{} is in error {n}", entry.name);
        }
    }
    // Both audit logs: the code and the commands belong there, secrets not.
    let mut audit = read_all(&rig.host_logs());
    audit.append(&mut read_all(&rig.helper_logs()));
    assert_eq!(audit.len(), 2);
    for log in &audit {
        assert!(log.contains(&verification.to_string()), "no code");
        assert!(log.contains("marker-in-output"), "no output");
        assert!(log.contains("marker-in-path"), "no path");
        assert!(!log.contains("marker-in-content"), "content of a file");
        for entry in never.iter().chain([&token]) {
            assert!(!entry.found_in(log), "{} is in an audit log", entry.name);
        }
    }
    // The libraries' lines, which no executable role writes anywhere: the host
    // and the helper install no logger, the relay's hears only its own events
    // (tested on the executable). Even so the secrets of invariant 7 are in
    // none of them. The access token is in exactly one kind: tungstenite writes
    // the request it sends, headers and all, at trace level (threat 25).
    for line in lines.iter().filter(|line| !line.is_ours()) {
        for entry in &never {
            assert!(
                !entry.found_in(&line.text),
                "{} is in a library's log, in a line of {}",
                entry.name,
                line.target
            );
        }
        let the_request = line.target == "tungstenite::handshake::client"
            && line.level == "TRACE"
            && line.text.starts_with("TRACE Request: ");
        assert!(
            the_request || !token.found_in(&line.text),
            "the access token is in a library's log, in a line of {}",
            line.target
        );
    }

    // The host's private key, in any line of anyone, any error and any log.
    let everything = lines
        .iter()
        .map(|line| line.text.as_str())
        .chain(errors.iter().map(String::as_str))
        .chain(audit.iter().map(String::as_str));
    assert!(
        find_private_key(everything, &rig.invite.host_key).is_none(),
        "the host's private key is in a log or an error"
    );
}

/// The names of everything `reach-relay` ships with.
fn relay_tree() -> HashSet<String> {
    let output = std::process::Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let text = |value: &serde_json::Value| value.as_str().unwrap().to_owned();
    let names: HashMap<String, String> = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|package| (text(&package["id"]), text(&package["name"])))
        .collect();
    let nodes: HashMap<String, &serde_json::Value> = metadata["resolve"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| (text(&node["id"]), node))
        .collect();
    let root = names
        .iter()
        .find(|(_, name)| *name == "reach-relay")
        .unwrap()
        .0;
    let mut seen = HashSet::new();
    let mut todo = vec![root.clone()];
    while let Some(id) = todo.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        for dependency in nodes[&id]["deps"].as_array().unwrap() {
            let shipped = dependency["dep_kinds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|kind| kind["kind"].as_str() != Some("dev"));
            if shipped {
                todo.push(text(&dependency["pkg"]));
            }
        }
    }
    seen.iter().map(|id| names[id].clone()).collect()
}

#[test]
fn invariant_8_relay_has_no_ssh_dependency() {
    let tree = relay_tree();
    assert!(tree.contains("reach-proto") && tree.contains("tokio-tungstenite"));
    for name in &tree {
        assert!(
            !name.starts_with("russh") && !name.starts_with("ssh-"),
            "reach-relay depends on {name}"
        );
        assert!(
            !name.starts_with("reach") || matches!(name.as_str(), "reach-relay" | "reach-proto"),
            "reach-relay depends on {name}"
        );
    }

    // It carries what is not SSH, or anything else it could know, unchanged.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let relay = RelayUrl::parse(&start_relay(None).await).unwrap();
        let session = "000102030405060708090a0b0c0d0eff".parse().unwrap();
        let bytes: Vec<u8> = (0..200_000_u32).map(|i| (i * 31 % 251) as u8).collect();
        let (host, helper) = within("pairing", async {
            tokio::join!(
                reach_tunnel::connect(&relay, None, &session, Role::Host),
                reach_tunnel::connect(&relay, None, &session, Role::Helper),
            )
        })
        .await;
        let (mut host, mut helper) = (host.unwrap(), helper.unwrap());
        let mut arrived = vec![0; bytes.len()];
        let (sent, received) = tokio::time::timeout(PATIENCE, async {
            tokio::join!(
                async {
                    helper.write_all(&bytes).await?;
                    helper.flush().await
                },
                host.read_exact(&mut arrived),
            )
        })
        .await
        .unwrap();
        sent.unwrap();
        received.unwrap();
        assert!(arrived == bytes, "the relay changed the bytes");
    });
}

const BEFORE: &[u8] = b"what was there before";

/// More than a block, and not whole blocks.
const SIZE: usize = 2 * TRANSFER_BLOCK + 9;

/// What can be wrong with the stream of a file of which the sender says that it
/// is [`content`] of [`SIZE`]: each with a name.
fn wrong_streams() -> Vec<(&'static str, Vec<u8>)> {
    let right = content(SIZE);
    let size = right.len();
    let mut altered = whole(&right);
    altered[TRANSFER_BLOCK + 1] ^= 1;
    let mut wrong_hash = whole(&right);
    wrong_hash[size] ^= 1;
    vec![
        ("nothing", Vec::new()),
        ("cut short", right[..size - 9].to_vec()),
        ("cut short, with its hash", whole(&right[..size - 9])),
        ("no hash", right.clone()),
        (
            "half a hash",
            whole(&right)[..size + TRANSFER_HASH_LEN / 2].to_vec(),
        ),
        ("one byte altered", altered),
        ("longer, with its hash", whole(&[&right[..], b"!"].concat())),
        ("one byte behind", [&whole(&right)[..], b"!"].concat()),
        ("another hash", wrong_hash),
    ]
}

/// A directory with a target, and things around it that no transfer to that
/// target may touch.
struct Place {
    dir: tempfile::TempDir,
    target: PathBuf,
}

impl Place {
    /// With something at the target, or nothing.
    fn new(occupied: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("inside").join("target");
        for directory in ["inside", "elsewhere"] {
            std::fs::create_dir(dir.path().join(directory)).unwrap();
        }
        for file in ["neighbour", "inside/neighbour", "elsewhere/pointee"] {
            std::fs::write(dir.path().join(file), file).unwrap();
        }
        if occupied {
            std::fs::write(&target, BEFORE).unwrap();
        }
        Self { dir, target }
    }

    fn everything(&self) -> BTreeMap<PathBuf, Found> {
        everything_in(self.dir.path())
    }

    /// The same as `before`, with `content` in a file at the target.
    fn has_only_gained(&self, mut before: BTreeMap<PathBuf, Found>, content: &[u8]) {
        before.insert(self.target.clone(), Found::File(content.to_vec()));
        assert!(self.everything() == before, "{:?}", self.everything());
    }

    /// A transfer has written something and has not ended.
    fn is_under_way(&self) {
        assert_eq!(beside_files(&self.dir.path().join("inside")).len(), 1);
    }

    /// Puts a link at the target, to a file beside the directory. False if this
    /// account cannot make one.
    fn plant(&self) -> bool {
        link(&self.dir.path().join("elsewhere/pointee"), &self.target)
    }
}

#[cfg(unix)]
fn link(to: &Path, at: &Path) -> bool {
    std::os::unix::fs::symlink(to, at).unwrap();
    true
}

/// Windows lets only some accounts make symbolic links. Where this one may not,
/// the test says that it did not run that case.
#[cfg(windows)]
fn link(to: &Path, at: &Path) -> bool {
    let made = std::os::windows::fs::symlink_file(to, at).is_ok();
    if !made {
        reach_e2e::skipped_in_part("this account cannot make a symbolic link");
    }
    made
}

/// A helper that breaks the rules of a push, against the host.
async fn a_push_that_is_not_whole() {
    let mut rig = Rig::start().await;
    let mut raw = rig.raw_session().await;
    let mut seq = 0;
    for (wrong, stream) in wrong_streams() {
        for occupied in [false, true] {
            eprintln!("to the host: {wrong}, over a file: {occupied}");
            seq += 1;
            let place = Place::new(occupied);
            let before = place.everything();
            raw.request(seq, &push_header(seq, &place.target, SIZE, occupied))
                .await;
            raw.data(seq, &stream).await;
            raw.eof(seq).await;
            let said = raw.end(seq).await;
            assert_eq!(said.exit, Some(1), "{said:?}");
            let line = format!("{}\n", Failure::Mismatch.line());
            assert_eq!(said.stderr, line.as_bytes());
            assert_eq!(place.everything(), before);
        }
    }
    // And the one that is right, which makes the others mean something.
    let place = Place::new(true);
    let before = place.everything();
    raw.request(100, &push_header(100, &place.target, SIZE, true))
        .await;
    raw.data(100, &whole(&content(SIZE))).await;
    raw.eof(100).await;
    assert_eq!(raw.end(100).await.exit, Some(0));
    place.has_only_gained(before, &content(SIZE));
}

/// A link appears at the target of a push once its first block is on the disk.
async fn a_link_planted_during_a_push() {
    let mut rig = Rig::start().await;
    let mut raw = rig.raw_session().await;
    for (seq, force) in [(1, false), (2, true)] {
        let place = Place::new(false);
        let stream = whole(&content(SIZE));
        let (first, rest) = stream.split_at(TRANSFER_BLOCK);
        raw.request(seq, &push_header(seq, &place.target, SIZE, force))
            .await;
        raw.data(seq, first).await;
        raw.until(seq, |said| said.stdout == [ACK]).await;
        place.is_under_way();
        if !place.plant() {
            return;
        }
        let mut before = place.everything();
        before.retain(|path, _| !beside_files(path.parent().unwrap()).contains(path));
        raw.data(seq, rest).await;
        raw.eof(seq).await;
        let said = raw.end(seq).await;
        if force {
            assert_eq!(said.exit, Some(0), "{said:?}");
            let replaced = format!("{REPLACED_LINE}\n");
            assert!(said.stdout.ends_with(replaced.as_bytes()), "{said:?}");
            place.has_only_gained(before, &content(SIZE));
        } else {
            let line = format!("{}\n", Failure::Exists.line());
            assert_eq!((said.exit, said.stderr), (Some(1), line.into_bytes()));
            assert_eq!(place.everything(), before);
        }
    }
}

/// Which side ends the session in the middle of a transfer, and how.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Leaving {
    Host,
    Helper,
    HelperWithoutAWord,
}

async fn a_session_that_ends_in_a_push(leaving: Leaving, occupied: bool) {
    let mut rig = Rig::start().await;
    let mut raw = rig.raw_session().await;
    let place = Place::new(occupied);
    let before = place.everything();
    raw.request(1, &push_header(1, &place.target, SIZE, occupied))
        .await;
    raw.data(1, &content(SIZE)[..TRANSFER_BLOCK]).await;
    raw.until(1, |said| said.stdout == [ACK]).await;
    place.is_under_way();
    match leaving {
        Leaving::Host => within("disconnect", rig.handle.disconnect()).await,
        Leaving::Helper => raw.goodbye().await,
        Leaving::HelperWithoutAWord => drop(raw),
    }
    rig.spent().await;
    assert_eq!(place.everything(), before, "{leaving:?}");
}

/// What a hostile host says to a pull, and how the helper ends it.
struct Answer {
    name: &'static str,
    stream: Vec<u8>,
    complaint: &'static str,
    status: u32,
    ended: TransferError,
}

/// The size, and what follows it.
fn sized(size: u64, rest: &[u8]) -> Vec<u8> {
    [&size.to_be_bytes(), rest].concat()
}

fn hostile_answers() -> Vec<Answer> {
    const PATH: &str = "../elsewhere/pointee";
    let size = SIZE as u64;
    let right = sized(size, &whole(&content(SIZE)));
    let local = |name, stream, failure| Answer {
        name,
        stream,
        complaint: "",
        status: 0,
        ended: TransferError::Local(failure),
    };
    let mut answers: Vec<_> = wrong_streams()
        .into_iter()
        .map(|(name, stream)| local(name, sized(size, &stream), Failure::Mismatch))
        .collect();
    let named = [PATH.as_bytes(), b"\n", &right].concat();
    let behind = [&right[..], PATH.as_bytes()].concat();
    let over = sized(MAX_TRANSFER_SIZE + 1, &whole(&content(SIZE)));
    answers.extend([
        local("over the limit", over, Failure::TooLarge),
        // The first eight bytes are the size, whatever they are meant as.
        local("a name before the file", named, Failure::TooLarge),
        local("a name behind the file", behind, Failure::Mismatch),
        Answer {
            name: "a name as the reason",
            stream: right,
            complaint: PATH,
            status: 1,
            ended: TransferError::Remote(Failure::Io),
        },
    ]);
    answers
}

/// A host that breaks the rules of a pull, or names a file, against the helper.
async fn a_pull_that_is_not_whole_or_names_another_file() {
    let (session, _dir) = with_hostile_host(|asked| async move {
        // The path that is asked for says which answer it is.
        let wanted = asked.header["path"].as_str().unwrap();
        match hostile_answers().iter().find(|one| one.name == wanted) {
            Some(answer) => {
                asked.say(answer.stream.clone()).await;
                if !answer.complaint.is_empty() {
                    asked.complain(answer.complaint).await;
                }
                asked.end(answer.status).await;
            }
            None => {
                let size = SIZE as u64;
                asked.say(sized(size, &whole(&content(SIZE)))).await;
                asked.end(0).await;
            }
        }
    })
    .await;
    for answer in hostile_answers() {
        for occupied in [false, true] {
            eprintln!("from the host: {}, over a file: {occupied}", answer.name);
            let place = Place::new(occupied);
            let before = place.everything();
            let pull = session.pull(answer.name, &place.target, occupied);
            assert_eq!(within("the pull", pull).await, Err(answer.ended));
            assert_eq!(place.everything(), before);
        }
    }
    // One that is right arrives at the path the helper named for itself, and the
    // name it has on the host leads nowhere here.
    let place = Place::new(true);
    let before = place.everything();
    let pull = session.pull("../elsewhere/pointee", &place.target, true);
    assert!(within("the pull", pull).await.unwrap().replaced);
    place.has_only_gained(before, &content(SIZE));
}

/// A host that sends the first block of a file, says so on the channel, and goes
/// on when it is told to: with the rest, or by ending the session.
async fn halfway(
    host_leaves: bool,
) -> (
    Arc<reach_client::ActiveSession>,
    mpsc::Receiver<()>,
    Arc<Notify>,
    tempfile::TempDir,
) {
    let (reached, is_reached) = mpsc::channel(1);
    let go_on = Arc::new(Notify::new());
    let told = Arc::clone(&go_on);
    let (session, dir) = with_hostile_host(move |mut asked| {
        let (reached, told) = (reached.clone(), Arc::clone(&told));
        async move {
            let stream = sized(SIZE as u64, &whole(&content(SIZE)));
            let (first, rest) = stream.split_at(8 + TRANSFER_BLOCK);
            asked.say(first).await;
            // The block is on the disk.
            assert_eq!(asked.read(1).await, [ACK]);
            reached.send(()).await.unwrap();
            told.notified().await;
            if host_leaves {
                asked.disconnect().await;
            } else {
                asked.say(rest).await;
                asked.end(0).await;
            }
        }
    })
    .await;
    (Arc::new(session), is_reached, go_on, dir)
}

/// A link appears at the target of a pull once its first block is on the disk.
async fn a_link_planted_during_a_pull() {
    let (session, mut is_reached, go_on, _dir) = halfway(false).await;
    for force in [false, true] {
        let place = Place::new(false);
        let pull = session.pull("theirs", &place.target, force);
        let plant = async {
            within("a block", is_reached.recv()).await.unwrap();
            place.is_under_way();
            let planted = place.plant();
            let mut before = place.everything();
            before.retain(|path, _| !beside_files(path.parent().unwrap()).contains(path));
            go_on.notify_one();
            planted.then_some(before)
        };
        let (ended, before) = within("the pull", async { tokio::join!(pull, plant) }).await;
        let Some(before) = before else {
            return;
        };
        if force {
            assert!(ended.unwrap().replaced);
            place.has_only_gained(before, &content(SIZE));
        } else {
            assert_eq!(ended, Err(TransferError::Local(Failure::Exists)));
            assert_eq!(place.everything(), before);
        }
    }
}

async fn a_session_that_ends_in_a_pull(leaving: Leaving, occupied: bool) {
    let (session, mut is_reached, go_on, _dir) = halfway(leaving == Leaving::Host).await;
    let place = Place::new(occupied);
    let before = place.everything();
    let pull = session.pull("theirs", &place.target, occupied);
    let end = async {
        within("a block", is_reached.recv()).await.unwrap();
        place.is_under_way();
        match leaving {
            Leaving::Host => go_on.notify_one(),
            _ => within("disconnect", session.disconnect()).await,
        }
    };
    let (ended, ()) = within("the pull", async { tokio::join!(pull, end) }).await;
    assert_eq!(ended, Err(TransferError::Lost), "{leaving:?}");
    assert_eq!(place.everything(), before, "{leaving:?}");
}

/// What the host person reads in terminal mode is what both logs have, and has no
/// digit that could be typed as the code. Any key and the crafted ones are in the
/// tests of the same name in `reach-term` and `reach-gui`.
#[tokio::test]
async fn invariant_12_no_shown_fingerprint_has_a_digit() {
    let mut rig = Rig::start().await;
    let pending = rig.helper().await;
    let request = rig.event().await;
    let shown = reach_term::render(&request);
    let HostEvent::ApprovalRequested { device, .. } = request else {
        panic!("no request for approval");
    };
    rig.handle.decide(Decision::Code(pending.code())).await;
    let active = rig.event().await;
    assert!(matches!(active, HostEvent::SessionActive { .. }));
    let session = within("approval", pending.approved(&rig.helper_logs())).await;
    within("disconnect", session.unwrap().disconnect()).await;
    rig.spent().await;

    let mut read = String::new();
    for line in shown.lines() {
        if let Some(part) = line.strip_prefix("Device fingerprint:") {
            assert!(!part.contains(char::is_numeric), "{shown}");
            read.push_str(part.trim_start_matches([' ', '+']));
        }
    }
    assert_eq!(read.parse(), Ok(device));
    for logs in [rig.host_logs(), rig.helper_logs()] {
        let log = only_log(&logs);
        let Record::SessionOpened {
            host_key,
            device_key,
            ..
        } = &log.records[0].1
        else {
            panic!("a log starts with the opening");
        };
        assert_eq!(*device_key, read);
        assert_eq!(host_key.parse(), Ok(rig.invite.host_key));
    }
}

/// Nothing but the target is ever made, changed or removed, and that only when
/// the whole content is there: whatever the other side sends, whatever appears
/// at the target meanwhile and whoever leaves. A byte that is altered on the way
/// ends the SSH connection (`relay_that_flips_a_byte_…` in `adversarial.rs`), so
/// here the sender alters it.
#[tokio::test]
async fn invariant_9_a_transfer_writes_only_its_named_path_and_only_whole() {
    // Megabytes in the trace of the libraries, which invariant 7 searches.
    let _left_out = logs::leave_out();
    a_push_that_is_not_whole().await;
    a_link_planted_during_a_push().await;
    a_pull_that_is_not_whole_or_names_another_file().await;
    a_link_planted_during_a_pull().await;
    for occupied in [false, true] {
        for leaving in [Leaving::Host, Leaving::Helper, Leaving::HelperWithoutAWord] {
            a_session_that_ends_in_a_push(leaving, occupied).await;
        }
        for leaving in [Leaving::Host, Leaving::Helper] {
            a_session_that_ends_in_a_pull(leaving, occupied).await;
        }
    }
}

/// What [`a_local_client_in_a_process_of_its_own`] is told: where the local
/// sockets are, and the file its command would leave.
#[cfg(windows)]
const CLIENT_OF: &str = "REACH_E2E_CLIENT_OF";
#[cfg(windows)]
const CLIENT_LEAVES: &str = "REACH_E2E_CLIENT_LEAVES";
/// Starts the line in which that client says how it went.
#[cfg(windows)]
const WENT: &str = "the client says: ";

/// Not a test of its own: the other process of invariant 10.
#[cfg(windows)]
#[tokio::test]
#[ignore = "started by invariant_10_a_lower_integrity_client_cannot_open_the_session_pipe"]
async fn a_local_client_in_a_process_of_its_own() {
    let (Some(place), Some(marker)) =
        (std::env::var_os(CLIENT_OF), std::env::var_os(CLIENT_LEAVES))
    else {
        return;
    };
    let request = Request::Exec {
        text: leave(Path::new(&marker)),
        shell: None,
        timeout_secs: 30,
    };
    let sockets = LocalSockets::at(Path::new(&place));
    let went = match sockets.request("one", request).await {
        Ok(mut replies) => {
            let mut last = None;
            while let Some(reply) = replies.next().await {
                last = Some(reply);
            }
            format!("{last:?}")
        }
        Err(error) => error.to_string(),
    };
    println!("\n{WENT}{went}");
}

/// Runs that client from `program`, a copy of this test, and gives what it says.
#[cfg(windows)]
async fn client_from(program: &Path, place: &Path, marker: &Path) -> String {
    let running = tokio::process::Command::new(program)
        .args(["--exact", "a_local_client_in_a_process_of_its_own"])
        .args(["--ignored", "--nocapture"])
        .env(CLIENT_OF, place)
        .env(CLIENT_LEAVES, marker)
        .output();
    let output = within("the other process", running).await.unwrap();
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    said.lines()
        .find_map(|line| line.strip_prefix(WENT))
        .unwrap_or_else(|| panic!("the client did not run: {output:?}"))
        .to_owned()
}

/// Windows: a program of the same user with a lower integrity level than the
/// session process, as one that is not elevated beside one that is, runs nothing
/// on the host. The client is a process of its own, one level below this one: a new
/// process gets no higher level than the label of its program file says. Low would
/// prove nothing beside an elevated process, because Windows takes a pipe without
/// a label for Medium and keeps Low away from it anyway.
#[cfg(windows)]
#[tokio::test]
async fn invariant_10_a_lower_integrity_client_cannot_open_the_session_pipe() {
    let mut rig = Rig::start().await;
    let (process, code) = rig.session_process("one").await;
    rig.approve(code).await;

    let place = rig.dir.path().join("run");
    let marker = rig.dir.path().join("marker");
    let program = rig.dir.path().join("client.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
    let below = if reach_host::is_elevated() {
        "Medium"
    } else {
        "Low"
    };
    let label = tokio::process::Command::new("icacls")
        .arg(&program)
        .args(["/setintegritylevel", below])
        .output();
    let labelled = within("the label", label).await.unwrap();
    assert!(labelled.status.success(), "{labelled:?}");

    let refused = client_from(&program, &place, &marker).await;
    assert_eq!(
        refused,
        "session \"one\" runs elevated and this command does not; run it from an elevated \
         terminal. Nothing was sent."
    );
    assert!(!marker.exists());

    // The same client with the level of the session process is served.
    let own = std::env::current_exe().unwrap();
    let served = client_from(&own, &place, &marker).await;
    assert!(served.contains("Exit"), "{served}");
    assert!(marker.exists());
    // It was the first command the host heard of.
    assert!(matches!(
        rig.event().await,
        HostEvent::CommandStarted { seq: 1, .. }
    ));

    process.ask(Request::Disconnect).await;
    process.over().await;
}
