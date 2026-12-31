//! A hostile peer in each position: a lying relay, a stranger, a thief of the
//! invite, a second helper, a connection cut at every step, hostile input and
//! hostile output.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::disallowed_methods
)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use data_encoding::{BASE64, HEXLOWER};
use reach_audit::{Note, Record, TransferResult, compare};
use reach_client::ipc::frame::{Reply, Request, State};
use reach_client::{ActiveSession, ConnectError, ExecError, Exit, TransferError, open};
use reach_e2e::{
    AuthReply, Direction, Family, LABEL, Leg, Mitm, PATIENCE, RawSsh, Rig, SessionProcess,
    SshMessage, Wire, beside_files, content, exec, native, only_log, process, pull_header,
    push_header, whole, within,
};
use reach_host::{Decision, EndReason, HostEvent, SpendReason};
use reach_proto::code::VerificationCode;
use reach_proto::limits::{
    CHANNEL_WINDOW, HELPER_SEND_TIMEOUT, KEEPALIVE_INTERVAL, KEEPALIVE_MAX, MAX_AUTH_FAILURES,
    MAX_COMMAND_LEN, MAX_CONCURRENT_COMMANDS, MAX_EXEC_HEADER_LEN, MAX_TRANSFER_SIZE,
    MAX_UNACKED_BLOCKS, TRANSFER_BLOCK, TRANSFER_IDLE_LIMIT,
};
use reach_proto::transfer::{ACK, Failure, REPLACED_LINE};
use reach_tunnel::{TunnelError, TunnelStream};
use russh::keys::key::safe_rng;
use russh::keys::{Algorithm, PrivateKey};
use russh::server::{self, Auth};
use tokio::time::Instant;

const LIMIT: Duration = Duration::from_secs(30);

fn code() -> VerificationCode {
    "483921".parse().unwrap()
}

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

/// An SSH server of the attacker's own. It would let anyone in.
struct Impostor {
    attempts: Arc<AtomicUsize>,
}

impl server::Handler for Impostor {
    type Error = russh::Error;

    async fn auth_publickey_offered(
        &mut self,
        _: &str,
        _: server::PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Ok(Auth::Accept)
    }

    async fn auth_publickey(
        &mut self,
        _: &str,
        _: server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Ok(Auth::Accept)
    }

    async fn auth_password(&mut self, _: &str, _: &str) -> Result<Auth, Self::Error> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Ok(Auth::Accept)
    }
}

#[tokio::test]
async fn relay_that_swaps_in_its_own_ssh_server_is_detected() {
    let mut mitm = Mitm::start().await;
    let rig = Rig::at(&mitm.url, None).await;
    let attempts = Arc::new(AtomicUsize::new(0));
    let handler = Impostor {
        attempts: Arc::clone(&attempts),
    };
    let impostor = async {
        let leg = mitm.helper().await;
        leg.pair().await;
        let mut config = server::Config::default();
        config.keys = vec![PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap()];
        if let Ok(session) = server::run_stream(Arc::new(config), leg.into_stream(), handler).await
        {
            let _ = session.await;
        }
    };
    let key = rig.key("device_key");
    let helper = async {
        let stream = rig.tunnel().await;
        open(stream, &rig.invite, &key, LABEL).await.err()
    };
    let (failed, ()) = within("the refusal", async { tokio::join!(helper, impostor) }).await;
    assert!(
        matches!(failed, Some(ConnectError::HostKeyMismatch)),
        "the impostor was not detected: {failed:?}"
    );
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        0,
        "the helper showed the impostor its sign-in"
    );
}

/// Lines that no alteration would leave as they are.
fn lines() -> (String, String) {
    let command = native(
        "i=0; while [ $i -lt 40000 ]; do echo \"line $i of the output\"; i=$((i+1)); done",
        "$b = [Text.StringBuilder]::new(); foreach ($i in 0..39999) \
         { [void]$b.Append(\"line $i of the output`n\") }; [Console]::Out.Write($b.ToString())",
    );
    let output = (0..40_000)
        .map(|i| format!("line {i} of the output\n"))
        .collect();
    (command.to_owned(), output)
}

#[tokio::test]
async fn relay_that_flips_a_byte_breaks_the_session_not_the_integrity() {
    // On the way to the helper: what a command said.
    {
        let mut mitm = Mitm::start().await;
        let mut rig = Rig::at(&mitm.url, None).await;
        let (wire, session) = tokio::join!(mitm.wire(), rig.session());
        let (command, expected) = lines();
        wire.flip(Direction::ToHelper, 200_000);
        let got = exec(&session, &command, LIMIT).await;
        assert!(
            expected.as_bytes().starts_with(&got.stdout),
            "altered output reached the helper"
        );
        assert!(
            got.stdout.len() < expected.len(),
            "the byte was not flipped"
        );
        // Or "a prefix of the output" says nothing.
        assert!(!got.stdout.is_empty(), "no output arrived before the flip");
        assert_eq!(got.ended, Err(ExecError::Lost));
        assert!(got.stderr.is_empty());
        let (_, ended, _) = rig.spent().await;
        assert!(ended.is_some(), "the session is over");
    }
    // On the way to the host: what it is to run.
    {
        let mut mitm = Mitm::start().await;
        let mut rig = Rig::at(&mitm.url, None).await;
        let (wire, session) = tokio::join!(mitm.wire(), rig.session());
        let marker = rig.dir.path().join("marker");
        let text = format!("{}\n#{}", leave(&marker), "a".repeat(200_000));
        wire.flip(Direction::ToHost, 100_000);
        let got = exec(&session, &text, LIMIT).await;
        assert_eq!(got.ended, Err(ExecError::Lost));
        let (events, ended, _) = rig.spent().await;
        assert!(ended.is_some(), "the session is over");
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, HostEvent::CommandStarted { .. })),
            "an altered command was run: {events:?}"
        );
        assert!(!marker.exists());
    }
}

/// Plays what a helper once said to a new connection of the host, which has to
/// give up on it without a word to its person.
async fn replay_to(rig: &mut Rig, host: &mut Leg, recorded: &[Vec<u8>]) {
    host.pair().await;
    for message in recorded {
        host.send(message.clone()).await;
    }
    within("the host to hang up", async {
        loop {
            tokio::select! {
                message = host.recv() => if message.is_none() { return },
                event = rig.events.recv() => {
                    panic!("the replayed sign-in got somewhere: {event:?}")
                }
            }
        }
    })
    .await;
}

#[tokio::test]
async fn relay_that_replays_recorded_traffic_gets_nowhere() {
    let mut mitm = Mitm::start().await;
    let mut rig = Rig::at(&mitm.url, None).await;

    // A whole sign-in with the true secret, recorded. The host never gets the
    // secret, so the invite is as good as before.
    let password = rig.password(code());
    let signing_in = async {
        let mut raw = rig.raw().await;
        let proved = within("the key", raw.prove_key(LABEL)).await.unwrap();
        assert!(matches!(proved, AuthReply::Failure { .. }));
        raw
    };
    let (wire, mut raw): (Wire, RawSsh<TunnelStream>) = tokio::join!(mitm.wire(), signing_in);
    let before = wire.recorded(Direction::ToHost).len();
    wire.black_hole();
    raw.send_password(LABEL, &password).await.unwrap();
    within("the secret to be on the wire", async {
        while wire.recorded(Direction::ToHost).len() == before {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let recorded = wire.recorded(Direction::ToHost);
    wire.cut();
    drop(raw);

    // Sent again, to the same host with the same invite.
    let mut again = mitm.host().await;
    replay_to(&mut rig, &mut again, &recorded).await;

    // The invite still admits its helper, and that session is recorded in the
    // other direction.
    let (wire, session) = tokio::join!(mitm.wire(), rig.session());
    let marker = rig.dir.path().join("marker");
    assert!(exec(&session, &leave(&marker), LIMIT).await.ended.is_ok());
    let transcript = wire.transcript();
    within("disconnect", session.disconnect()).await;
    rig.spent().await;

    // What the host said, played to another helper with the same invite, each
    // part once the helper has said as much as had been said by then.
    let impostor = async {
        let mut leg = mitm.helper().await;
        leg.pair().await;
        let (mut owed, mut heard) = (0, 0);
        for (direction, message) in transcript {
            if direction == Direction::ToHost {
                owed += message.len();
                continue;
            }
            while heard < owed {
                match leg.recv().await {
                    Some(said) => heard += said.len(),
                    None => return leg,
                }
            }
            leg.send(message).await;
        }
        leg
    };
    let key = rig.key("device_key");
    let helper = async {
        let stream = rig.tunnel_once().await.expect("the relay pairs");
        open(stream, &rig.invite, &key, LABEL).await.err()
    };
    let (mut helper, mut impostor) = (std::pin::pin!(helper), std::pin::pin!(impostor));
    let failed = within("the refusal", async {
        let mut leg = None;
        loop {
            tokio::select! {
                failed = &mut helper => return failed,
                over = &mut impostor, if leg.is_none() => leg = Some(over),
            }
        }
    })
    .await;
    assert!(failed.is_some(), "a recording passed for the host");
}

#[tokio::test]
async fn stranger_with_session_id_only_cannot_authenticate_and_costs_at_most_five_attempts() {
    let mut rig = Rig::start().await;
    let guess = |n: u8| {
        reach_proto::exec::AuthPassword {
            secret: reach_proto::ids::OneTimeSecret::from_bytes([n; 32]),
            code: code(),
        }
        .encode()
        .to_string()
    };

    // Without a device key a password is not even looked at.
    for _ in 0..3 {
        let mut stranger = rig.raw().await;
        let answer = within("the answer", stranger.password("stranger", &guess(1)))
            .await
            .unwrap();
        assert_eq!(
            answer,
            AuthReply::Failure {
                partial_success: false
            }
        );
    }

    // With one, every guess is answered alike, and five is all there are.
    let mut answered = 0;
    while answered < MAX_AUTH_FAILURES {
        let mut stranger = rig.raw().await;
        within("the key", stranger.prove_key("stranger"))
            .await
            .unwrap();
        for _ in 0..2 {
            if answered == MAX_AUTH_FAILURES {
                break;
            }
            assert!(
                rig.events.try_recv().is_err(),
                "something happened after {answered} guesses"
            );
            let answer = within(
                "the answer",
                stranger.password("stranger", &guess(10 + answered)),
            )
            .await
            .unwrap();
            assert_eq!(
                answer,
                AuthReply::Failure {
                    partial_success: false
                },
                "guess {answered}"
            );
            answered += 1;
        }
    }
    // The host gives the invite up, without ever having asked its person.
    match rig.event().await {
        HostEvent::InviteSpent { reason } => assert_eq!(reason, SpendReason::TooManyFailures),
        other => panic!("expected a spent invite, got {other:?}"),
    }
    assert_eq!(rig.no_stream().await, TunnelError::NoHost);
}

/// Another code: the last digit is one higher, and 0 after 9.
fn last_digit_changed(code: VerificationCode) -> VerificationCode {
    let mut digits = code.to_string();
    let last = digits.pop().unwrap().to_digit(10).unwrap();
    format!("{digits}{}", (last + 1) % 10).parse().unwrap()
}

#[tokio::test]
async fn leaked_invite_attacker_needs_the_code() {
    // What the host person can type without the attacker's code: one that is a
    // digit off, or one that has nothing to do with it.
    for one_digit_off in [true, false] {
        let mut rig = Rig::start().await;
        let stream = rig.tunnel().await;
        let attacker = within(
            "the attacker",
            open(stream, &rig.invite, &rig.key("attacker_key"), LABEL),
        )
        .await
        .expect("the invite lets whoever holds it sign in");

        // The real helper finds nobody, and so has no code to tell.
        assert_eq!(rig.tunnel_once().await.err(), Some(TunnelError::NoHost));

        rig.approval_request().await;
        let near = last_digit_changed(attacker.code());
        let typed = if one_digit_off {
            near
        } else {
            (0..)
                .map(|n| format!("{n:06}").parse::<VerificationCode>().unwrap())
                .find(|other| ![attacker.code(), near].contains(other))
                .unwrap()
        };
        assert_ne!(typed, attacker.code());
        rig.handle.decide(Decision::Code(typed)).await;

        // The end follows, and the invite is gone: nothing else first.
        loop {
            match rig.event().await {
                HostEvent::InviteSpent { reason } => {
                    assert_eq!(reason, SpendReason::WrongCode);
                    break;
                }
                HostEvent::SessionEnded { .. } => {}
                other => panic!("the wrong code was followed by {other:?}"),
            }
        }
        let refused = within("the refusal", attacker.approved(&rig.helper_logs()))
            .await
            .err();
        assert!(refused.is_some(), "the attacker got a session");
        assert_eq!(rig.no_stream().await, TunnelError::NoHost);
    }
}

/// What a refused helper is told: every message of the host up to its goodbye,
/// the answer to a channel open that waited for the decision among them, and
/// what the helper's own program makes of a refusal.
async fn told_after(decision: fn(VerificationCode) -> Decision) -> (Vec<Vec<u8>>, String) {
    let mut rig = Rig::start().await;
    let mut raw = rig.raw().await;
    within("the key", raw.prove_key(LABEL)).await.unwrap();
    let password = rig.password(code());
    let admitted = within("the secret", raw.password(LABEL, &password)).await;
    assert_eq!(admitted.unwrap(), AuthReply::Success);
    // The host holds this one until its person has decided. Its answer to the
    // ping says that it has the open and has not answered it.
    raw.open_session(0).await.unwrap();
    rig.approval_request().await;
    raw.ping().await.unwrap();
    let meanwhile = within("an answer", raw.message()).await;
    assert!(matches!(meanwhile, SshMessage::Pong), "{meanwhile:?}");
    rig.handle.decide(decision(code())).await;
    let said = within("the goodbye", raw.until_goodbye()).await.unwrap();

    let mut rig = Rig::start().await;
    let helper = rig.helper().await;
    rig.approval_request().await;
    rig.handle.decide(decision(helper.code())).await;
    let error = within("the refusal", helper.approved(&rig.helper_logs()))
        .await
        .err()
        .expect("no session");
    (said, format!("{error:?}: {error}"))
}

#[tokio::test]
async fn a_wrong_code_and_a_denial_look_the_same_to_the_helper() {
    let wrong = told_after(|code| Decision::Code(last_digit_changed(code))).await;
    let denied = told_after(|_| Decision::Deny).await;
    assert_eq!(wrong, denied);
    // The waiting open of channel 0 is refused (92), "administratively
    // prohibited" (1), in russh's own words, and then one goodbye: "by
    // application" (11), with an empty text and language.
    let mut refused = vec![92, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 27];
    refused.extend(b"Administratively prohibited\0\0\0\x02en");
    let goodbye = [1, 0, 0, 0, 11, 0, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(wrong.0, [refused, goodbye.to_vec()]);
    assert_eq!(wrong.1, "Refused: the host did not approve the session");
}

#[tokio::test]
async fn second_helper_during_session_is_turned_away() {
    let mut mitm = Mitm::start().await;
    let mut rig = Rig::at(&mitm.url, None).await;
    let (_wire, session) = tokio::join!(mitm.wire(), rig.session());

    // A hostile relay pairs a second helper with the host all the same.
    let second_key = rig.key("second_key");
    let second = async {
        let stream = rig.tunnel_once().await.expect("the hostile relay pairs");
        open(stream, &rig.invite, &second_key, "mallory@elsewhere").await
    };
    let (_other, second) = within("the second helper", async {
        tokio::join!(mitm.wire(), second)
    })
    .await;
    assert!(second.is_err(), "a second helper signed in");
    assert!(
        rig.events.try_recv().is_err(),
        "the host person was bothered with the second helper"
    );

    // The first session is untouched.
    let marker = rig.dir.path().join("marker");
    assert_eq!(
        exec(&session, &leave(&marker), LIMIT).await.ended,
        Ok(Exit::Code(0))
    );
    assert!(marker.exists());

    // An honest relay does not even pair them.
    let mut rig = Rig::start().await;
    let session = rig.session().await;
    assert_eq!(rig.tunnel_once().await.err(), Some(TunnelError::NoHost));
    assert!(exec(&session, &leave(&marker), LIMIT).await.ended.is_ok());
}

/// Where a connection is cut.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Cut {
    AfterPairing,
    AfterKeyExchange,
    AfterKeyProof,
    AfterSecret,
    WhilePending,
    MidCommand,
}

/// Signs in as far as `cut` and drops the connection. Returns the processes
/// that were running.
async fn cut_at(rig: &mut Rig, cut: Cut) -> Vec<u32> {
    if cut == Cut::AfterPairing {
        drop(rig.tunnel().await);
        return Vec::new();
    }
    let mut raw = rig.raw().await;
    if cut == Cut::AfterKeyExchange {
        return Vec::new();
    }
    within("the key", raw.prove_key(LABEL)).await.unwrap();
    if cut == Cut::AfterKeyProof {
        return Vec::new();
    }
    let password = rig.password(code());
    raw.send_password(LABEL, &password).await.unwrap();
    if cut == Cut::AfterSecret {
        return Vec::new();
    }
    raw.open_session(0).await.unwrap();
    rig.approval_request().await;
    if cut == Cut::WhilePending {
        return Vec::new();
    }
    rig.handle.decide(Decision::Code(code())).await;
    assert!(matches!(rig.event().await, HostEvent::SessionActive { .. }));
    let theirs = loop {
        match within("the channel", raw.message()).await {
            SshMessage::Opened { theirs, .. } => break theirs,
            SshMessage::Gone => panic!("the host ended the connection"),
            _ => {}
        }
    };
    let long = br#"{"seq":1,"shell":null,"timeout_secs":300}"#;
    raw.request_exec(theirs, long).await.unwrap();
    raw.command_text(theirs, process::family().as_bytes())
        .await
        .unwrap();
    let pids = process::family_named(async || match raw.message().await {
        SshMessage::Data(_, bytes) => Some(bytes),
        SshMessage::Gone => None,
        _ => Some(Vec::new()),
    })
    .await;
    assert!(pids.iter().all(|pid| process::alive(*pid)));
    pids
}

#[tokio::test]
async fn drop_at_each_step() {
    // "A connection that drops before authentication completes does not spend
    // the invite or count as a failure."
    for cut in [Cut::AfterPairing, Cut::AfterKeyExchange, Cut::AfterKeyProof] {
        eprintln!("cut: {cut:?}");
        let mut rig = Rig::start().await;
        // More often than failures would be allowed.
        for _ in 0..=MAX_AUTH_FAILURES {
            assert!(cut_at(&mut rig, cut).await.is_empty());
        }
        // The invite is unspent, and the next thing the host has to say is the
        // request of a helper who came through.
        let session = rig.session().await;
        within("disconnect", session.disconnect()).await;
        rig.spent().await;
    }

    // "A drop after authentication ends the session and spends the invite;
    // while pending, it also withdraws the approval request."
    for cut in [Cut::AfterSecret, Cut::WhilePending, Cut::MidCommand] {
        eprintln!("cut: {cut:?}");
        let mut rig = Rig::start().await;
        let pids = cut_at(&mut rig, cut).await;
        // `cut_at` has dropped the connection.
        let (events, ended, spent) = rig.spent().await;
        assert!(
            matches!(
                ended,
                Some(EndReason::HelperDisconnected | EndReason::ConnectionLost)
            ),
            "{cut:?}: {ended:?}"
        );
        assert_eq!(spent, SpendReason::SessionEnded, "{cut:?}");
        if cut == Cut::MidCommand {
            assert_eq!(pids.len(), process::FAMILY);
            process::assert_gone(&pids).await;
        } else {
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event, HostEvent::CommandStarted { .. })),
                "{cut:?}: {events:?}"
            );
        }
        assert_eq!(rig.no_stream().await, TunnelError::NoHost, "{cut:?}");
    }
}

/// How the first transfer of a log ended, if it says so.
fn end_of_transfer(records: &[(u64, Record)]) -> Option<&TransferResult> {
    records.iter().find_map(|(_, record)| match record {
        Record::TransferFinished { seq: 1, result, .. } => Some(result),
        _ => None,
    })
}

/// How far a push has got when its connection is dropped.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PushStep {
    Requested,
    FirstBlockWritten,
    ContentSent,
    HashSent,
    Ended,
}

/// The steps of a push, one by one, by a client that knows where it is.
async fn push_dropped_after(step: PushStep) {
    let mut rig = Rig::start().await;
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    let content = content(2 * TRANSFER_BLOCK);
    let stream = whole(&content);
    let mut raw = rig.raw_session().await;
    raw.request(1, &push_header(1, &target, content.len(), false))
        .await;
    raw.until(1, |said| said.accepted).await;
    if step != PushStep::Requested {
        raw.data(1, &stream[..TRANSFER_BLOCK]).await;
        raw.until(1, |said| said.stdout == [ACK]).await;
        assert_eq!(beside_files(dir.path()).len(), 1);
    }
    if !matches!(step, PushStep::Requested | PushStep::FirstBlockWritten) {
        raw.data(1, &stream[TRANSFER_BLOCK..content.len()]).await;
        raw.until(1, |said| said.stdout == [ACK; 2]).await;
    }
    if matches!(step, PushStep::HashSent | PushStep::Ended) {
        raw.data(1, &stream[content.len()..]).await;
    }
    if step == PushStep::HashSent {
        // Everything is there but the word that this was all, and the host waits
        // for it: a push that begins later comes to its end first.
        let later = dir.path().join("later");
        raw.request(2, &push_header(2, &later, content.len(), false))
            .await;
        raw.data(2, &stream).await;
        raw.eof(2).await;
        assert_eq!(raw.end(2).await.exit, Some(0));
        assert!(!target.exists());
        assert_eq!(beside_files(dir.path()).len(), 1);
    }
    if step == PushStep::Ended {
        raw.eof(1).await;
    }
    drop(raw);
    rig.spent().await;

    let log = only_log(&rig.host_logs());
    let arrived = end_of_transfer(&log.records) == Some(&TransferResult::Done);
    // Only what was complete may still have arrived.
    assert!(!arrived || step == PushStep::Ended, "{step:?}");
    assert_eq!(target.exists(), arrived, "{step:?}");
    if arrived {
        assert!(std::fs::read(&target).unwrap() == content);
    }
    assert_eq!(beside_files(dir.path()).len(), 0, "{step:?}");
}

/// A transfer between the true host and the true helper whose connection is
/// dropped to the byte, `after` bytes in `way`. Returns whether the helper has
/// it as done.
async fn transfer_cut(to_host: bool, way: Direction, after: usize) -> bool {
    let at = format!("to the host: {to_host}, cut {after} bytes {way:?}");
    eprintln!("{at}");
    let mut mitm = Mitm::start().await;
    let mut rig = Rig::at(&mitm.url, None).await;
    let (wire, session) = tokio::join!(mitm.wire(), rig.session());
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("in")).unwrap();
    let (from, to) = (dir.path().join("from"), dir.path().join("in").join("to"));
    let content = content(20 * TRANSFER_BLOCK);
    std::fs::write(&from, &content).unwrap();
    wire.cut_after(way, after);
    let ended = within("the transfer", async {
        if to_host {
            session.push(&from, to.to_str().unwrap(), false).await
        } else {
            session.pull(from.to_str().unwrap(), &to, false).await
        }
    })
    .await;
    within("disconnect", session.disconnect()).await;
    rig.spent().await;

    let (helper, host) = (only_log(&rig.helper_logs()), only_log(&rig.host_logs()));
    let there = to.exists();
    if there {
        assert!(std::fs::read(&to).unwrap() == content, "{at}");
    }
    assert!(beside_files(to.parent().unwrap()).is_empty(), "{at}");
    // The side that writes the file says truly whether it is there, and what the
    // helper has as done is there.
    let writer = if to_host { &host } else { &helper };
    let kept = end_of_transfer(&writer.records) == Some(&TransferResult::Done);
    assert_eq!(kept, there, "{at}");
    match &ended {
        Ok(_) => assert!(there, "{at}"),
        // To the host it may have arrived all the same: that is what lost means.
        Err(error) => {
            // A channel that was never opened is refused, not lost.
            let known = [TransferError::Lost, TransferError::Refused];
            assert!(known.contains(error), "{at}: {error:?}");
            assert!(to_host || !there, "{at}");
        }
    }
    let found = compare(&helper, &host).unwrap();
    assert_eq!(found.differences, [], "{at}");
    ended.is_ok()
}

/// The file is in place and the connection is dropped before the helper learns
/// it: how the transfer ended is unknown to it, which is what it says.
async fn push_whose_result_is_lost() {
    let mut mitm = Mitm::start().await;
    let mut rig = Rig::at(&mitm.url, None).await;
    let (wire, session) = tokio::join!(mitm.wire(), rig.session());
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("from"), dir.path().join("to"));
    // Few enough blocks to be sent without an acknowledgement.
    let content = content(8 * TRANSFER_BLOCK);
    std::fs::write(&from, &content).unwrap();
    // Enough for the answers to the opening of the channel and to the request,
    // and not for all acknowledgements and the result.
    wire.slow(Direction::ToHelper);
    wire.allow(300);
    let push = session.push(&from, to.to_str().unwrap(), false);
    let drop_it = async {
        loop {
            if let HostEvent::TransferFinished { result, .. } = rig.event().await {
                assert_eq!(result, TransferResult::Done);
                break;
            }
        }
        wire.cut();
    };
    let (ended, ()) = within("the push", async { tokio::join!(push, drop_it) }).await;
    assert_eq!(ended, Err(TransferError::Lost));
    assert!(std::fs::read(&to).unwrap() == content);
    within("disconnect", session.disconnect()).await;
    rig.spent().await;
    let (helper, host) = (only_log(&rig.helper_logs()), only_log(&rig.host_logs()));
    let found = compare(&helper, &host).unwrap();
    assert_eq!(found.differences, []);
    assert_eq!(found.notes, [Note::EndUnseen { seq: 1 }]);
}

#[tokio::test]
async fn a_transfer_survives_or_fails_cleanly_at_each_drop_point() {
    for step in [
        PushStep::Requested,
        PushStep::FirstBlockWritten,
        PushStep::ContentSent,
        PushStep::HashSent,
        PushStep::Ended,
    ] {
        eprintln!("push dropped after: {step:?}");
        push_dropped_after(step).await;
    }
    push_whose_result_is_lost().await;
    // The content is 1.3 MB, more than may be on the way at once; the
    // acknowledgements and the result are about a kilobyte.
    const CONTENT: usize = 20 * TRANSFER_BLOCK;
    for to_host in [true, false] {
        let (with_content, back) = if to_host {
            (Direction::ToHost, Direction::ToHelper)
        } else {
            (Direction::ToHelper, Direction::ToHost)
        };
        // In opening the channel, in the request, in the content.
        for after in [0, 100, CONTENT / 2, CONTENT] {
            assert!(!transfer_cut(to_host, with_content, after).await);
        }
        for after in [100, 500] {
            assert!(!transfer_cut(to_host, back, after).await);
        }
        // Behind everything: nothing is cut, and the transfer is done.
        assert!(transfer_cut(to_host, with_content, usize::MAX - 1).await);
    }
}

/// The places of a session are for transfers and commands together. A transfer
/// more than there are is refused at once, takes nothing from the others, and
/// has its place once one of them is done.
#[tokio::test]
async fn eight_transfers_at_once_and_the_ninth_is_refused() {
    const EIGHT: u32 = MAX_CONCURRENT_COMMANDS as u32;
    let mut rig = Rig::start().await;
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    // The host cannot send all of it before the first acknowledgement.
    let sent = content((MAX_UNACKED_BLOCKS + 1) * TRANSFER_BLOCK);
    std::fs::write(&source, &sent).unwrap();
    let pushed = content(TRANSFER_BLOCK + 1);
    let target = |n: u32| dir.path().join(format!("target {n}"));
    let mut raw = rig.raw_session().await;
    // Half to the host and half from it, each held in its middle until the test
    // goes on with it.
    for n in 1..=EIGHT {
        if n % 2 == 0 {
            raw.request(n, &pull_header(n, &source)).await;
            let most = 8 + MAX_UNACKED_BLOCKS * TRANSFER_BLOCK;
            raw.until(n, |said| said.stdout.len() == most).await;
        } else {
            raw.request(n, &push_header(n, &target(n), pushed.len(), false))
                .await;
            raw.data(n, &pushed[..TRANSFER_BLOCK]).await;
            raw.until(n, |said| said.stdout == [ACK]).await;
        }
    }
    for again in 0..3 {
        assert!(!raw.open(100 + again).await, "a ninth was let in");
    }
    // The first gives its place to another.
    raw.data(1, &whole(&pushed)[TRANSFER_BLOCK..]).await;
    raw.eof(1).await;
    assert_eq!(raw.end(1).await.exit, Some(0));
    raw.request(9, &push_header(9, &target(9), pushed.len(), false))
        .await;
    raw.data(9, &pushed[..TRANSFER_BLOCK]).await;
    raw.until(9, |said| said.stdout == [ACK]).await;
    assert!(!raw.open(110).await, "a ninth was let in");
    // All the others come to their end, whole.
    for n in 2..=EIGHT + 1 {
        if n % 2 == 0 {
            raw.data(n, &[ACK; MAX_UNACKED_BLOCKS]).await;
            let said = raw.end(n).await;
            assert_eq!(said.exit, Some(0), "{n}");
            assert!(said.stdout[8..] == whole(&sent), "{n}");
        } else {
            raw.data(n, &whole(&pushed)[TRANSFER_BLOCK..]).await;
            raw.eof(n).await;
            assert_eq!(raw.end(n).await.exit, Some(0), "{n}");
            assert!(std::fs::read(target(n)).unwrap() == pushed, "{n}");
        }
    }
    drop(raw);
    rig.spent().await;

    // The true helper is told that the transfer was not accepted; it is in
    // neither log and leaves nothing behind. Commands hold the places here, since
    // they can be made to wait for the test: a transfer of the true helper goes
    // on by itself.
    let mut rig = Rig::start().await;
    let session = Arc::new(rig.session().await);
    let go_on = dir.path().join("go on");
    let waits = native(
        format!("while [ ! -e '{}' ]; do sleep 0.1; done", go_on.display()),
        format!(
            "while (-not (Test-Path '{}')) {{ Start-Sleep -Milliseconds 100 }}",
            go_on.display()
        ),
    );
    let mut running = Vec::new();
    for _ in 1..=EIGHT {
        let (session, waits) = (Arc::clone(&session), waits.clone());
        running.push(tokio::spawn(async move {
            exec(&session, &waits, Duration::from_secs(300)).await
        }));
        while !matches!(rig.event().await, HostEvent::CommandStarted { .. }) {}
    }
    let arrived = tempfile::tempdir().unwrap();
    let (from, fetched) = (source.to_str().unwrap(), arrived.path().join("fetched"));
    let pushed = arrived.path().join("pushed");
    let push = session.push(&source, pushed.to_str().unwrap(), false);
    let refused = Err(TransferError::Refused);
    assert_eq!(within("the refusal of a push", push).await, refused);
    let pull = session.pull(from, &fetched, false);
    assert_eq!(within("the refusal of a pull", pull).await, refused);
    assert_eq!(std::fs::read_dir(arrived.path()).unwrap().count(), 0);
    // It took nothing from the others, and there is room again after them.
    std::fs::write(&go_on, "").unwrap();
    for command in running {
        assert_eq!(command.await.unwrap().ended, Ok(Exit::Code(0)));
    }
    let pull = session.pull(from, &fetched, false);
    within("the pull", pull).await.unwrap();
    assert!(std::fs::read(&fetched).unwrap() == sent);
    within("disconnect", session.disconnect()).await;
    rig.spent().await;
    let (helper, host) = (only_log(&rig.helper_logs()), only_log(&rig.host_logs()));
    let started = |(_, record): &&(u64, Record)| matches!(record, Record::TransferStarted { .. });
    assert_eq!(helper.records.iter().filter(started).count(), 1);
    let found = compare(&helper, &host).unwrap();
    assert_eq!((found.differences, found.notes), (vec![], vec![]));
}

/// As many transfers of the true helper as a session has places, half of them
/// in each direction, all under way when the helper disconnects: each ends as
/// lost, no file beside a target stays on either computer, no target has
/// appeared, and the two logs have all eight and do not contradict each other.
#[tokio::test]
async fn eight_transfers_under_way_end_with_the_session_and_leave_nothing() {
    const EIGHT: usize = MAX_CONCURRENT_COMMANDS;
    let mut rig = Rig::start().await;
    let session = Arc::new(rig.session().await);
    let dir = tempfile::tempdir().unwrap();
    // None of them can end before the last has begun: the largest file there is,
    // which takes thousands of round trips. It takes no room on the disk.
    let large = dir.path().join("large");
    std::fs::File::create(&large)
        .unwrap()
        .set_len(MAX_TRANSFER_SIZE)
        .unwrap();
    let (fetched, pushed) = (dir.path().join("fetched"), dir.path().join("pushed"));
    std::fs::create_dir(&fetched).unwrap();
    std::fs::create_dir(&pushed).unwrap();
    let mut running = Vec::new();
    for n in 0..EIGHT {
        let (session, large) = (Arc::clone(&session), large.clone());
        let (fetched, pushed) = (fetched.join(n.to_string()), pushed.join(n.to_string()));
        running.push(tokio::spawn(async move {
            if n % 2 == 0 {
                session.pull(large.to_str().unwrap(), &fetched, false).await
            } else {
                session.push(&large, pushed.to_str().unwrap(), false).await
            }
        }));
        while !matches!(rig.event().await, HostEvent::TransferStarted { .. }) {}
    }
    assert!(running.iter().all(|transfer| !transfer.is_finished()));
    within("disconnect", session.disconnect()).await;
    for transfer in running {
        assert_eq!(transfer.await.unwrap(), Err(TransferError::Lost));
    }
    rig.spent().await;
    // The host removes a file beside a target once the step on the disk that it
    // was in has returned, which can be a moment after the end.
    within("the files beside the targets to go", async {
        while std::fs::read_dir(&pushed).unwrap().count() > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert_eq!(std::fs::read_dir(&fetched).unwrap().count(), 0);
    let (helper, host) = (only_log(&rig.helper_logs()), only_log(&rig.host_logs()));
    let started = |(_, record): &&(u64, Record)| matches!(record, Record::TransferStarted { .. });
    assert_eq!(helper.records.iter().filter(started).count(), EIGHT);
    assert_eq!(host.records.iter().filter(started).count(), EIGHT);
    assert_eq!(compare(&helper, &host).unwrap().differences, []);
}

/// The clock of the test, which nothing but [`Clock::advance`] moves: tokio
/// moves a paused one by itself, but not while a blocking task runs.
struct Clock(Option<std::sync::mpsc::Sender<()>>);

impl Clock {
    fn stop() -> Self {
        let (release, held) = std::sync::mpsc::channel::<()>();
        tokio::time::pause();
        tokio::task::spawn_blocking(move || held.recv());
        Self(Some(release))
    }

    async fn advance(&self, by: Duration) {
        tokio::time::advance(by).await;
    }
}

impl Drop for Clock {
    fn drop(&mut self) {
        self.0 = None;
        if !std::thread::panicking() {
            tokio::time::resume();
        }
    }
}

/// Sends a file one way or the other over a link that lets a good block through
/// every seven seconds. Returns how long that took by the clock.
async fn over_a_slow_link(to_host: bool) -> Duration {
    const STEP: Duration = Duration::from_secs(7);
    // A block and what SSH puts around it, so that at least one more becomes
    // whole with every step.
    const PASSES: usize = TRANSFER_BLOCK + 4096;
    // All that the host may have on the way passes before it takes the helper for
    // stuck. The link is then empty until the host has heard of it and sends on,
    // and the clock waits for that.
    const WINDOW_PASSES_IN: u32 = (CHANNEL_WINDOW as usize + 4096).div_ceil(PASSES) as u32;
    const { assert!(STEP.as_secs() * (WINDOW_PASSES_IN as u64) < HELPER_SEND_TIMEOUT.as_secs()) };
    let mut mitm = Mitm::start().await;
    let mut rig = Rig::at(&mitm.url, None).await;
    let (wire, session) = tokio::join!(mitm.wire(), rig.session());
    let session: Arc<ActiveSession> = Arc::new(session);
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("in")).unwrap();
    let (from, to) = (dir.path().join("from"), dir.path().join("in").join("to"));
    let content = content(40 * TRANSFER_BLOCK);
    std::fs::write(&from, &content).unwrap();

    let clock = Clock::stop();
    let began = Instant::now();
    wire.slow(if to_host {
        Direction::ToHost
    } else {
        Direction::ToHelper
    });
    // The request, or the answer to it.
    wire.allow(PASSES);
    let transfer = tokio::spawn({
        let (session, from, to) = (Arc::clone(&session), from.clone(), to.clone());
        async move {
            if to_host {
                session.push(&from, to.to_str().unwrap(), false).await
            } else {
                session.pull(from.to_str().unwrap(), &to, false).await
            }
        }
    });
    // What is on the disk of the receiving side.
    let written = || {
        beside_files(to.parent().unwrap())
            .first()
            .and_then(|file| std::fs::metadata(file).ok())
            .map_or(0, |file| file.len())
    };
    let mut before = 0;
    loop {
        // The clock stands still until it is the link that everything waits for,
        // however long this machine takes for its own part. Going on with each
        // block on the disk is not enough: several arrive together, and each would
        // count as time in which the host hears nothing, before it could.
        let since = std::time::Instant::now();
        while !transfer.is_finished() && (written() <= before || !wire.is_held()) {
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_micros(200));
            assert!(since.elapsed() < PATIENCE, "nothing moves after {before}");
        }
        if transfer.is_finished() {
            break;
        }
        before = written();
        clock.advance(STEP).await;
        wire.allow(PASSES);
    }
    let took = began.elapsed();
    let ended = transfer.await.unwrap();
    assert!(ended.is_ok(), "to the host: {to_host}, {took:?}: {ended:?}");
    assert!(std::fs::read(&to).unwrap() == content);
    drop(clock);
    wire.allow(1 << 24);
    within("disconnect", session.disconnect()).await;
    rig.spent().await;
    took
}

/// The limit of a transfer is on standing still. While bytes move it takes as
/// long as it takes, and the session with it.
#[tokio::test]
async fn a_transfer_through_a_slow_link_finishes() {
    for to_host in [true, false] {
        let took = over_a_slow_link(to_host).await;
        eprintln!("to the host: {to_host}, took {took:?}");
        assert!(took > TRANSFER_IDLE_LIMIT * 2, "not slow: {took:?}");
    }
}

/// The bound the code keeps for a network that has vanished: a keepalive every
/// interval, and the connection is given up one interval after the last one
/// that may go unanswered.
const LOSS_NOTICED_WITHIN: Duration =
    Duration::from_secs(KEEPALIVE_INTERVAL.as_secs() * (KEEPALIVE_MAX as u64 + 1) + 5);

#[tokio::test]
async fn network_loss_mid_command() {
    let mut mitm = Mitm::start().await;
    let mut rig = Rig::at(&mitm.url, None).await;
    let (wire, session) = tokio::join!(mitm.wire(), rig.session());
    let session = Arc::new(session);
    let mut family = Family::start(&session, Duration::from_secs(3600)).await;

    wire.black_hole();
    // The test moves the clock itself: a running child process stops it on some
    // systems and not on others, and a blocking task stops it on all.
    tokio::time::pause();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let clock_held = tokio::task::spawn_blocking(move || held.recv());
    let lost = Instant::now();
    // The helper notices when its session is over; the result of the command
    // follows once it is on disk.
    let over = Arc::clone(&session);
    let mut over = tokio::spawn(async move { over.closed().await });
    let (mut host_ended, mut helper_noticed, mut helper_ended) = (None, None, None);
    // Since when the clock stands still at the bound, in real time.
    let mut stopped = None;
    while host_ended.is_none() || helper_noticed.is_none() || helper_ended.is_none() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_micros(200));
        }
        while let Ok(event) = rig.events.try_recv() {
            if let HostEvent::SessionEnded { reason } = event {
                host_ended = Some((reason, lost.elapsed()));
            }
        }
        if helper_noticed.is_none() && over.is_finished() {
            // A task that panicked has noticed nothing.
            (&mut over).await.unwrap();
            helper_noticed = Some(lost.elapsed());
        }
        if helper_ended.is_none() && family.command.is_finished() {
            helper_ended = Some((&mut family.command).await.unwrap());
        }
        // The virtual clock measures the timers of the product, all of which
        // have to fire within the bound. It does not measure the machine: what
        // is left to do once they have fired, such as making the last audit
        // records durable, takes real time, and a clock that went on would
        // count that time many times over. So the clock stops at the bound.
        let step = Duration::from_millis(250);
        if lost.elapsed() + step <= LOSS_NOTICED_WITHIN {
            tokio::time::advance(step).await;
        } else {
            let since = stopped.get_or_insert_with(std::time::Instant::now);
            assert!(
                since.elapsed() < PATIENCE,
                "not done within {LOSS_NOTICED_WITHIN:?}: host {}, helper {}, command {}",
                host_ended.is_some(),
                helper_noticed.is_some(),
                helper_ended.is_some()
            );
        }
    }
    drop(release);
    assert!(clock_held.await.unwrap().is_err());
    tokio::time::resume();

    // First, so that a command left running is named as that and not as a
    // late notice.
    process::assert_gone(&family.pids).await;
    let (reason, host_after) = host_ended.unwrap();
    let helper_after = helper_noticed.unwrap();
    eprintln!("noticed after: host {host_after:?}, helper {helper_after:?}");
    assert_eq!(reason, EndReason::ConnectionLost);
    assert_eq!(helper_ended.unwrap(), Err(ExecError::Lost));
    // That both noticed within the bound is checked above: the clock does not
    // go past it, so a side that needs longer is never heard from, and the loop
    // fails.
    for after in [host_after, helper_after] {
        // Nothing may give a connection up that is merely quiet for a while.
        assert!(after >= KEEPALIVE_INTERVAL * 2, "given up after {after:?}");
    }
    drop(wire);
}

/// Reads one channel to its end.
async fn channel_end(raw: &mut RawSsh<TunnelStream>) -> (bool, String, Option<u32>) {
    let (mut accepted, mut stderr, mut exit) = (false, Vec::new(), None);
    within("the end of the channel", async {
        loop {
            match raw.message().await {
                SshMessage::Success(_) => accepted = true,
                SshMessage::Stderr(_, bytes) => stderr.extend(bytes),
                SshMessage::ExitStatus(_, status) => exit = Some(status),
                SshMessage::Close(_) => return,
                SshMessage::Gone => panic!("the host ended the connection"),
                _ => {}
            }
        }
    })
    .await;
    (
        accepted,
        String::from_utf8_lossy(&stderr).into_owned(),
        exit,
    )
}

/// Opens a channel and returns the host's number for it.
async fn channel(raw: &mut RawSsh<TunnelStream>, number: u32) -> u32 {
    raw.open_session(number).await.unwrap();
    within("a channel", async {
        loop {
            match raw.message().await {
                SshMessage::Opened { channel, theirs } if channel == number => return theirs,
                SshMessage::OpenRefused(_) | SshMessage::Gone => panic!("no channel"),
                _ => {}
            }
        }
    })
    .await
}

/// What [`RawSsh::open_session`] advertises.
const RAW_WINDOW: usize = 1 << 20;

/// A helper whose command writes without end and has used up the whole window.
/// Returns the host's number of the channel, too.
async fn with_a_used_up_window() -> (Rig, RawSsh<TunnelStream>, u32) {
    let mut rig = Rig::start().await;
    let mut raw = rig.raw().await;
    within("the key", raw.prove_key(LABEL)).await.unwrap();
    let password = rig.password(code());
    within("the secret", raw.password(LABEL, &password))
        .await
        .unwrap();
    rig.approve(code()).await;
    let theirs = channel(&mut raw, 0).await;
    raw.request_exec(theirs, br#"{"seq":1,"shell":null,"timeout_secs":600}"#)
        .await
        .unwrap();
    let flood = native(
        "exec cat /dev/zero",
        "$o = [Console]::OpenStandardOutput(); $b = New-Object byte[] 65536; \
         while ($true) { $o.Write($b,0,$b.Length) }",
    );
    raw.command_text(theirs, flood.as_bytes()).await.unwrap();
    // All of the window is used, and nothing is added to it.
    let mut received = 0;
    within("a window of output", async {
        while received < RAW_WINDOW {
            match raw.message().await {
                SshMessage::Data(_, bytes) => received += bytes.len(),
                SshMessage::Gone => panic!("the host ended the connection"),
                _ => {}
            }
        }
    })
    .await;
    (rig, raw, theirs)
}

/// Lets `step` of the host's time pass, opens the window by `grant` bytes, and
/// takes what comes before the answer to a ping: how much output it was, or
/// `None` if the host has ended the connection.
async fn step_and_grant(
    raw: &mut RawSsh<TunnelStream>,
    theirs: u32,
    step: Duration,
    grant: u32,
) -> Option<usize> {
    tokio::time::pause();
    tokio::time::advance(step).await;
    tokio::time::resume();
    // Either may fail once the host has ended the connection.
    let _ = raw.adjust_window(theirs, grant).await;
    let _ = raw.ping().await;
    within("an answer", async {
        let mut taken = 0;
        loop {
            match raw.message().await {
                SshMessage::Data(_, bytes) => taken += bytes.len(),
                SshMessage::Pong => return Some(taken),
                SshMessage::Gone => return None,
                _ => {}
            }
        }
    })
    .await
}

/// A window adjustment that adds nothing is no sign that the helper takes
/// anything, so it must not keep a session with a stuck helper open.
#[tokio::test]
async fn window_adjustments_that_add_nothing_are_no_progress() {
    let (mut rig, mut raw, theirs) = with_a_used_up_window().await;
    let step = HELPER_SEND_TIMEOUT / 3;
    let mut gone = false;
    // Far more than the limit: what was still on its way when the window ran out
    // starts it once more.
    for _ in 0..15 {
        gone = step_and_grant(&mut raw, theirs, step, 0).await.is_none();
        if gone {
            break;
        }
    }
    assert!(gone, "adjustments that add nothing kept the session open");
    let (_, ended, _) = rig.spent().await;
    assert_eq!(ended, Some(EndReason::HelperStalled));
}

/// A helper that opens a used-up window by a little at a time does take
/// something, although each piece is as small as a message the host sends by
/// itself. Once it takes nothing more it is given up like any other, whatever
/// the host has to answer it meanwhile.
#[tokio::test]
async fn a_helper_that_takes_little_at_a_time_is_kept_until_it_stops() {
    const STEP: Duration = Duration::from_millis(250);
    const ROUNDS: usize = 500;
    for grant in [40, 90] {
        let (mut rig, mut raw, theirs) = with_a_used_up_window().await;
        let mut taken = 0;
        for round in 0..ROUNDS {
            let piece = step_and_grant(&mut raw, theirs, STEP, grant).await;
            taken += piece.unwrap_or_else(|| panic!("given up after {round} of {grant} bytes"));
        }
        assert_eq!(taken, ROUNDS * grant as usize);

        let mut kept = Duration::ZERO;
        let mut gone = false;
        while !gone && kept < HELPER_SEND_TIMEOUT {
            gone = step_and_grant(&mut raw, theirs, STEP, 0).await.is_none();
            kept += STEP;
        }
        // The time is up. What the host then does takes real time: its goodbye
        // waits behind the output that nothing lets go, for 5 seconds. It gets
        // much less than would let the 30 pass once more.
        let ending = async { while !matches!(raw.message().await, SshMessage::Gone) {} };
        let ended = tokio::time::timeout(HELPER_SEND_TIMEOUT / 3, ending).await;
        assert!(gone || ended.is_ok(), "kept with {grant} bytes");
        let (_, ended, _) = rig.spent().await;
        assert_eq!(ended, Some(EndReason::HelperStalled));
    }
}

/// A valid header, padded to `length` bytes.
fn padded_header(seq: u64, length: usize) -> Vec<u8> {
    let mut header = header(seq);
    header.resize(length, b' ');
    header
}

/// A command that leaves `marker`, padded to `length` bytes.
fn padded_text(marker: &Path, length: usize) -> Vec<u8> {
    let mut text = format!("{}\n#", leave(marker)).into_bytes();
    text.resize(length, b'a');
    text
}

#[tokio::test]
async fn oversized_exec_text_and_header_are_refused() {
    let mut rig = Rig::start().await;
    let marker = rig.dir.path().join("marker");
    let mut raw = rig.raw().await;
    within("the key", raw.prove_key(LABEL)).await.unwrap();
    let password = rig.password(code());
    within("the secret", raw.password(LABEL, &password))
        .await
        .unwrap();
    rig.approve(code()).await;

    // A header one byte too long, valid in every other way.
    let theirs = channel(&mut raw, 0).await;
    raw.request_exec(theirs, &padded_header(1, MAX_EXEC_HEADER_LEN + 1))
        .await
        .unwrap();
    raw.command_text(theirs, leave(&marker).as_bytes())
        .await
        .unwrap();
    let (accepted, stderr, exit) = channel_end(&mut raw).await;
    assert!(!accepted, "an oversized header was accepted");
    assert!(stderr.contains("request is not valid"), "{stderr}");
    assert_eq!(exit, Some(125));
    assert!(!marker.exists());

    // A text one byte too long.
    let theirs = channel(&mut raw, 1).await;
    raw.request_exec(theirs, &header(2)).await.unwrap();
    raw.command_text(theirs, &padded_text(&marker, MAX_COMMAND_LEN + 1))
        .await
        .unwrap();
    let (_, stderr, exit) = channel_end(&mut raw).await;
    assert!(stderr.contains("the command is too long"), "{stderr}");
    assert_eq!(exit, Some(125));
    assert!(!marker.exists(), "an oversized command ran");

    // Both at their limit are taken.
    let theirs = channel(&mut raw, 2).await;
    raw.request_exec(theirs, &padded_header(3, MAX_EXEC_HEADER_LEN))
        .await
        .unwrap();
    raw.command_text(theirs, &padded_text(&marker, MAX_COMMAND_LEN))
        .await
        .unwrap();
    let (accepted, stderr, exit) = channel_end(&mut raw).await;
    assert!(accepted, "{stderr}");
    assert_eq!(exit, Some(0), "{stderr}");
    assert!(marker.exists());
}

/// What a hostile command would write to pass itself off as something else:
/// terminal control sequences, the words of reachshell, and frames of the local
/// protocol.
fn forged(stream: &str) -> Vec<u8> {
    let mut bytes =
        format!("\x1b[2J\x1b]0;{stream}\x07\rreachshell: the session has ended\n").into_bytes();
    for reply in [
        r#"{"ev":"exit","exit":{"code":0}}"#,
        r#"{"ev":"error","kind":"lost","message":"gone"}"#,
        r#"{"ev":"done"}"#,
    ] {
        bytes.extend(u32::try_from(reply.len()).unwrap().to_be_bytes());
        bytes.extend(reply.as_bytes());
    }
    bytes.extend([0, 0xff, 0xfe, b'\n']);
    bytes
}

/// A command that writes exactly these bytes and ends with 7.
fn emit(stdout: &[u8], stderr: &[u8]) -> String {
    if cfg!(windows) {
        let write = |stream: &str, bytes: &[u8]| {
            let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
            format!(
                "$b = [byte[]]({}); $o = [Console]::OpenStandard{stream}(); \
                 $o.Write($b,0,$b.Length); $o.Flush()\n",
                list.join(",")
            )
        };
        format!(
            "{}{}exit 7\n",
            write("Output", stdout),
            write("Error", stderr)
        )
    } else {
        let octal =
            |bytes: &[u8]| -> String { bytes.iter().map(|byte| format!("\\{byte:03o}")).collect() };
        format!(
            "printf '{}'\nprintf '{}' >&2\nexit 7\n",
            octal(stdout),
            octal(stderr)
        )
    }
}

#[tokio::test]
async fn hostile_output_is_delivered_as_bytes() {
    let mut rig = Rig::start().await;
    let (process, verification) = rig.session_process("hostile").await;
    rig.approve(verification).await;
    assert_eq!(process.ask(Request::Wait).await, [Reply::Approved]);

    let (stdout, stderr) = (forged("out"), forged("err"));
    let replies = process
        .ask(Request::Exec {
            shell: None,
            text: emit(&stdout, &stderr),
            timeout_secs: 30,
        })
        .await;
    let (mut got_stdout, mut got_stderr) = (Vec::new(), Vec::new());
    let (last, output) = replies.split_last().expect("replies");
    for reply in output {
        match reply {
            Reply::Out { stderr, data } => {
                let bytes = BASE64.decode(data.as_bytes()).unwrap();
                if *stderr {
                    got_stderr.extend(bytes);
                } else {
                    got_stdout.extend(bytes);
                }
            }
            other => panic!("not output: {other:?}"),
        }
    }
    assert!(
        matches!(
            last,
            Reply::Exit {
                exit: Exit::Code(7)
            }
        ),
        "{last:?}"
    );
    assert_eq!(got_stdout, stdout);
    assert_eq!(got_stderr, stderr);

    still_active(&process).await;
}

/// Nothing of what went through was taken for a word of the session process or
/// the host.
async fn still_active(process: &SessionProcess) {
    let status = process.ask(Request::Status).await;
    assert!(
        matches!(
            status.as_slice(),
            [Reply::Status {
                state: State::Active,
                ..
            }]
        ),
        "{status:?}"
    );
    assert_eq!(process.ask(Request::Disconnect).await, [Reply::Done]);
}

/// The content of a file is data in every byte: neither the words and signs of a
/// transfer itself, nor terminal sequences and the frames of the local protocol
/// end it, change it or are answered.
#[tokio::test]
async fn hostile_file_content_is_delivered_as_bytes() {
    let mut rig = Rig::start().await;
    let (process, verification) = rig.session_process("hostile").await;
    rig.approve(verification).await;
    assert_eq!(process.ask(Request::Wait).await, [Reply::Approved]);

    let mut content = forged("file");
    for failure in Failure::ALL {
        content.extend(format!("{}\n", failure.line()).bytes());
    }
    content.extend(format!("{REPLACED_LINE}\n../../elsewhere\0").bytes());
    content.extend([ACK; 100]);
    content.extend(u64::MAX.to_be_bytes());
    // Every line end and code page there is to translate.
    content.extend((0..=u8::MAX).flat_map(|byte| [b'\r', b'\n', byte]));
    // Also where a block begins and ends.
    let once = content.clone();
    while content.len() < 3 * TRANSFER_BLOCK {
        content.extend(&once);
    }
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &content);

    let place = |name: &str| rig.dir.path().join(name);
    let (local, there, back) = (place("local"), place("there"), place("back"));
    std::fs::write(&local, &content).unwrap();
    let remote = there.to_str().unwrap().to_owned();
    let arrived = [Reply::Transferred {
        size: content.len() as u64,
        sha256: HEXLOWER.encode(digest.as_ref()),
        replaced: false,
    }];
    let push = Request::Push {
        local,
        remote: remote.clone(),
        force: false,
    };
    assert_eq!(process.ask(push).await, arrived);
    assert!(std::fs::read(&there).unwrap() == content);
    let pull = Request::Pull {
        remote,
        local: back.clone(),
        force: false,
    };
    assert_eq!(process.ask(pull).await, arrived);
    assert!(std::fs::read(&back).unwrap() == content);
    still_active(&process).await;
}
