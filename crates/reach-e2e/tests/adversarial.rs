//! A hostile peer in each position: a lying relay, a stranger, a thief of the
//! invite, a second helper, a connection cut at every step, hostile input and
//! hostile output.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use data_encoding::BASE64;
use futures_util::StreamExt;
use reach_client::ipc::LocalSockets;
use reach_client::ipc::frame::{Reply, Request, State};
use reach_client::{ConnectError, DaemonArgs, ExecError, Exit, open};
use reach_e2e::{
    AuthReply, Direction, Family, LABEL, Leg, Mitm, PATIENCE, RawSsh, Rig, SshMessage, Wire, exec,
    native, process, within,
};
use reach_host::{Decision, EndReason, HostEvent, SpendReason};
use reach_proto::code::VerificationCode;
use reach_proto::limits::{
    HELPER_SEND_TIMEOUT, KEEPALIVE_INTERVAL, KEEPALIVE_MAX, MAX_AUTH_FAILURES, MAX_COMMAND_LEN,
    MAX_EXEC_HEADER_LEN,
};
use reach_tunnel::{TunnelError, TunnelStream};
use russh::keys::key::safe_rng;
use russh::keys::{Algorithm, PrivateKey};
use russh::server::{self, Auth};
use tokio::sync::oneshot;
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

#[tokio::test]
async fn leaked_invite_attacker_needs_the_pick() {
    // What the host person can be made to choose without the attacker's code:
    // one of the decoys, or the code the real helper does not have.
    for told_a_decoy in [true, false] {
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

        let candidates = rig.approval_request().await;
        assert_eq!(
            candidates.iter().filter(|c| **c == attacker.code()).count(),
            1
        );
        let pick = if told_a_decoy {
            candidates
                .into_iter()
                .find(|candidate| *candidate != attacker.code())
                .unwrap()
        } else {
            (0..)
                .map(|n| format!("{n:06}").parse::<VerificationCode>().unwrap())
                .find(|other| !candidates.contains(other))
                .unwrap()
        };
        rig.handle.decide(Decision::Pick(pick)).await;

        // The end follows, and the invite is gone: nothing else first.
        loop {
            match rig.event().await {
                HostEvent::InviteSpent { reason } => {
                    assert_eq!(reason, SpendReason::WrongCode);
                    break;
                }
                HostEvent::SessionEnded { .. } => {}
                other => panic!("the wrong pick was followed by {other:?}"),
            }
        }
        let refused = within("the refusal", attacker.approved(&rig.helper_logs()))
            .await
            .err();
        assert!(refused.is_some(), "the attacker got a session");
        assert_eq!(rig.no_stream().await, TunnelError::NoHost);
    }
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
    rig.handle.decide(Decision::Pick(code())).await;
    assert!(matches!(rig.event().await, HostEvent::SessionActive));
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
    let mut said = Vec::new();
    within("the processes", async {
        while process::named(&said).len() < process::FAMILY {
            match raw.message().await {
                SshMessage::Data(_, bytes) => said.extend(bytes),
                SshMessage::Gone => panic!("the host ended the connection"),
                _ => {}
            }
        }
    })
    .await;
    let pids = process::named(&said);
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

/// A window adjustment that adds nothing is no sign that the helper takes
/// anything, so it must not keep a session with a stuck helper open.
#[tokio::test]
async fn window_adjustments_that_add_nothing_are_no_progress() {
    /// What [`RawSsh::open_session`] advertises.
    const WINDOW: usize = 1 << 20;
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
        while received < WINDOW {
            match raw.message().await {
                SshMessage::Data(_, bytes) => received += bytes.len(),
                SshMessage::Gone => panic!("the host ended the connection"),
                _ => {}
            }
        }
    })
    .await;

    let step = HELPER_SEND_TIMEOUT / 3;
    let mut gone = false;
    // Far more than the limit: what was still on its way when the window ran
    // out, and the bytes of the keepalives now and then, start it once more.
    for _ in 0..15 {
        tokio::time::pause();
        tokio::time::advance(step).await;
        tokio::time::resume();
        // Either may fail once the host has ended the connection.
        let _ = raw.adjust_window(theirs, 0).await;
        let _ = raw.ping().await;
        gone = within("an answer", async {
            loop {
                match raw.message().await {
                    SshMessage::Pong => return false,
                    SshMessage::Gone => return true,
                    _ => {}
                }
            }
        })
        .await;
        if gone {
            break;
        }
    }
    assert!(gone, "adjustments that add nothing kept the session open");
    let (_, ended, _) = rig.spent().await;
    assert_eq!(ended, Some(EndReason::HelperStalled));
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
    let sockets = LocalSockets::at(&rig.dir.path().join("run"));
    let daemon = LocalSockets::at(&rig.dir.path().join("run"));
    let args = DaemonArgs {
        name: "hostile".to_owned(),
        label: LABEL.to_owned(),
        audit_dir: rig.helper_logs(),
    };
    let invite = reach_proto::invite::Invite::decode(&rig.invite_text).unwrap();
    let key = rig.key("device_key");
    let stream = rig.tunnel().await;
    let (told, hears) = oneshot::channel();
    tokio::spawn(async move {
        daemon
            .serve(args, invite, key, async { Ok(stream) }, |ready| {
                let _ = told.send(ready.map_err(|error| error.to_string()));
            })
            .await
    });
    let verification = within("the code", hears).await.unwrap().unwrap();
    rig.approve(verification).await;

    let ask = async |request: Request| {
        let replies = within("the session process", sockets.request("hostile", request))
            .await
            .unwrap();
        within("the replies", replies.collect::<Vec<_>>()).await
    };
    let waited = ask(Request::Wait).await;
    assert!(
        matches!(waited.as_slice(), [Ok(Reply::Approved)]),
        "{waited:?}"
    );

    let (stdout, stderr) = (forged("out"), forged("err"));
    let replies = ask(Request::Exec {
        shell: None,
        text: emit(&stdout, &stderr),
        timeout_secs: 30,
    })
    .await;
    let (mut got_stdout, mut got_stderr) = (Vec::new(), Vec::new());
    let (last, output) = replies.split_last().expect("replies");
    for reply in output {
        match reply {
            Ok(Reply::Out { stderr, data }) => {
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
            Ok(Reply::Exit {
                exit: Exit::Code(7)
            })
        ),
        "{last:?}"
    );
    assert_eq!(got_stdout, stdout);
    assert_eq!(got_stderr, stderr);

    // Nothing of it was taken for a word of the session process or the host.
    let status = ask(Request::Status).await;
    assert!(
        matches!(
            status.as_slice(),
            [Ok(Reply::Status {
                state: State::Active,
                ..
            })]
        ),
        "{status:?}"
    );
    let done = ask(Request::Disconnect).await;
    assert!(matches!(done.as_slice(), [Ok(Reply::Done)]), "{done:?}");
}
