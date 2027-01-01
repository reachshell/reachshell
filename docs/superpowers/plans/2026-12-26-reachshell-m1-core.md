# reachshell Milestone 1 (Core) Implementation Plan

> **Note of 2027-01-01:** built and merged into `main` on 2026-12-27 (pull request #2). The boxes below were not kept: one without a tick does not mean open work.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A helper can run `reachshell connect`, `wait`, `exec` and `disconnect` against a host running `reachshell host --no-gui`, through a self-run `reachshell relay`, on Windows, macOS and Linux, with every security invariant enforced and tested.

**Architecture:** Host and helper each dial out to the relay over WebSocket; the relay pairs two sockets by session ID and copies bytes. Inside that byte stream runs one SSH connection (`russh`), server role embedded in the host, client role in a helper-side background session process that the CLI reaches over a local socket. The host core emits events; the terminal front end is one consumer.

**Tech Stack:** Rust 1.101.0 (edition 2024), `russh` 0.67.1, `tokio`, `tokio-tungstenite` (rustls, OS trust store), `interprocess`, `clap`, `serde`/`serde_json`, `thiserror`, `sha2`, `zeroize`, `subtle`, `getrandom`, `tracing`; tests with `proptest`, `cargo-fuzz`.

**Spec:** `docs/superpowers/specs/2026-12-26-reachshell-v1-design.md`. Also binding: `docs/architecture/overview.md`, `docs/architecture/threat-model.md`, `docs/engineering/rust-guidelines.md`, `docs/engineering/testing.md`, `GLOSSARY.md`, `docs/adr/`.

**Scope:** Milestone 1 only. Not in this plan: `sessions`, `info`, `push`/`pull`, `audit compare` (M2); GUI, German texts, relay-address prompt, Windows elevation button (M3); signing, release builds, built-in relay TLS (M4); MCP (M5).

## Global Constraints

- Toolchain `1.101.0` pinned in `rust-toolchain.toml`; edition 2024; `Cargo.lock` committed; every cargo command in CI uses `--locked`.
- `russh = "=0.67.1"`, `default-features = false`, features `aws-lc-rs` and `kex-mlkem` plus whatever Ed25519 host/device keys need. Task 7 confirms the minimal set compiles. (Amended during Task 6: rustls deprecates its `ring` provider, so TLS and SSH both use `aws-lc-rs`; one crypto backend in the tree.)
- Key exchange list on both roles, exactly: `MLKEM768X25519_SHA256`, `EXTENSION_SUPPORT_AS_CLIENT`, `EXTENSION_SUPPORT_AS_SERVER`, `EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT`, `EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER` (all in `russh::kex`). Dropping the strict names silently disables strict key exchange.
- `#![forbid(unsafe_code)]` in every crate. Workspace lints deny `clippy::unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `todo`, `unimplemented` outside tests.
- Crate dependency direction as in `overview.md`. `reach-relay` depends on `reach-proto` and no SSH crate. `reach-proto` has no I/O, no async, no clock.
- Names in code follow `GLOSSARY.md`: host, helper, relay, invite, device key, verification code, approval, session (pending/active), command, live view, audit log.
- Secrets (`OneTimeSecret`, private keys, access token) live in zeroizing types without `Debug`/`Display`, compared with `subtle::ConstantTimeEq`.
- Every network operation has a timeout; every channel is bounded; tests use paused `tokio::time`, OS-assigned ports, no sleeps.
- Each task is test-first and ends green on: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, `cargo deny check`.
- Commits: Conventional Commits; licence Apache-2.0; each commit message ends with the attribution line the session provides.
- A new dependency beyond the Tech Stack list needs its one-sentence justification in the commit body.

### Fixed values (`reach_proto::limits`)

| Constant | Value |
|---|---|
| `SESSION_ID_LEN` | 16 bytes |
| `SECRET_LEN` | 32 bytes |
| `INVITE_TTL` | 15 min |
| `MAX_AUTH_FAILURES` | 5 |
| `APPROVAL_TIMEOUT` | 5 min |
| `DEFAULT_COMMAND_TIMEOUT` | 120 s |
| `MAX_COMMAND_TIMEOUT` | 24 h |
| `MAX_COMMAND_LEN` | 1 MiB |
| `MAX_INVITE_LEN` | 2048 chars |
| `MAX_RELAY_URL_LEN` | 512 bytes |
| `MAX_ACCESS_TOKEN_LEN` | 128 bytes |
| `MAX_WS_MESSAGE` | 64 KiB |
| `MAX_IPC_MESSAGE` | 8 MiB |
| `AUDIT_OUTPUT_CAP` | 1 MiB per stream per command |
| `CONNECT_TIMEOUT` | 10 s |
| `KEEPALIVE_INTERVAL` / `KEEPALIVE_MAX` | 15 s / 3 missed |
| `PAIRING_GRACE` (relay holds a helper waiting for a host) | 10 s |
| Relay defaults: max session, max bytes per session, connections per address | 8 h, 1 GiB, 20 |
| Exit codes of `reachshell exec`: timed out, reachshell error | 124, 125 |

## Review Focus

Conditions the spec implies but does not spell out; each is pinned by a test in the named task.

1. **Invite mangled by chat or mail** (surrounding whitespace, quotes, line breaks inserted mid-string): decodes correctly, or fails with "this invite is damaged, ask for it again", never with a wrong relay or key. → Task 2.
2. **Command output that is not UTF-8, or is hundreds of megabytes:** reaches the helper byte-exact with bounded memory on both sides; the live view and audit log cap what they keep. → Tasks 9 and 10.
3. **Grandchildren and processes that ignore termination:** all gone after timeout, disconnect, or Ctrl-C on the host. → Task 9.
4. **Network vanishes mid-command** (laptop lid, Wi-Fi): within `KEEPALIVE_INTERVAL × KEEPALIVE_MAX` the host kills the process tree and ends the session, and the helper's `exec` exits 125 with a clear message instead of hanging. → Task 15.
5. **Stale or missing session process on the helper** (crashed earlier, `exec` before `connect`, `connect` twice with one name): a one-line explanation and exit 125; a dead socket is cleaned up, a live one is never hijacked. → Task 12.

---

## File Structure

```
Cargo.toml  rust-toolchain.toml  deny.toml  LICENSE  .gitignore  .github/workflows/ci.yml
crates/
  reach-proto/src/   lib.rs limits.rs ids.rs invite.rs code.rs relay.rs exec.rs
  reach-audit/src/   lib.rs record.rs writer.rs verify.rs
  reach-relay/src/   lib.rs admission.rs table.rs limits.rs server.rs
  reach-tunnel/src/  lib.rs stream.rs connect.rs
  reach-host/src/    lib.rs config.rs invite_state.rs policy.rs approval.rs events.rs
                     ssh.rs runner/{mod.rs,shell.rs,platform/{mod.rs,unix.rs,windows.rs}} host.rs
  reach-client/src/  lib.rs device_key.rs ssh.rs session.rs ipc/{mod.rs,frame.rs,server.rs,client.rs,path.rs} daemon.rs
  reach-term/src/    lib.rs tty.rs view.rs
  reachshell/src/    main.rs cli.rs cmd/{host.rs,relay.rs,connect.rs,wait.rs,exec.rs,disconnect.rs,audit.rs,daemon.rs}
  reach-e2e/         src/lib.rs (test harness)  tests/{e2e.rs,invariants.rs,adversarial.rs}
fuzz/                fuzz_targets/{invite.rs,relay_path.rs,auth_password.rs,ipc_frame.rs}
```

---

### Task 1: Workspace, lints, CI

**Files:** Create `Cargo.toml`, `rust-toolchain.toml`, `deny.toml`, `LICENSE`, `.gitignore`, `.github/workflows/ci.yml`, and for each of the nine crates a `Cargo.toml` and `src/lib.rs` (or `main.rs`) containing only `#![forbid(unsafe_code)]`.

**Produces:** a workspace where the four check commands pass; `[workspace.lints]` and `[workspace.dependencies]` that every later task extends.

- [ ] **Step 1:** `git init`; create the workspace manifest with `resolver = "3"`, `[workspace.package]` (`edition = "2024"`, `license = "Apache-2.0"`, `rust-version = "1.101"`), the lints from Global Constraints under `[workspace.lints.clippy]` and `unsafe_code = "forbid"` under `[workspace.lints.rust]`; each crate has `[lints] workspace = true`.
- [ ] **Step 2:** `LICENSE` is the unmodified Apache-2.0 text from `https://www.apache.org/licenses/LICENSE-2.0.txt`.
- [ ] **Step 3:** `deny.toml`: advisories deny; licences allow-list `Apache-2.0`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Unicode-3.0`, `Zlib`, `CC0-1.0`, plus whatever `ring` requires, each added only when `cargo deny check` names it; sources: crates.io only; `unknown-git = "deny"`.
- [ ] **Step 4:** CI workflow: matrix `ubuntu-latest`, `macos-latest`, `windows-latest`; jobs run the four check commands plus `cargo audit`. Actions pinned by commit SHA.
- [ ] **Step 5:** Add one test in `reach-proto` (`#[test] fn workspace_builds() {}`), run the four commands. Expected: all pass, clippy reports no warnings.
- [ ] **Step 6:** Commit `chore: workspace, lints and CI`.

---

### Task 2: Identifiers, invite, verification code (`reach-proto`)

**Files:** `crates/reach-proto/src/{limits.rs,ids.rs,invite.rs,code.rs,lib.rs}`

**Produces:**

```rust
// ids.rs
pub struct SessionId([u8; 16]);            // Display/FromStr: 32 lowercase hex chars
pub struct OneTimeSecret(/* Zeroizing<[u8; 32]> */);   // no Debug, no Display
impl OneTimeSecret { pub fn from_bytes([u8; 32]) -> Self; pub fn ct_eq(&self, &Self) -> bool; pub fn expose(&self) -> &[u8; 32]; }
pub struct AccessToken(/* Zeroizing<String> */);       // no Debug; ASCII graphic, 1..=128 bytes
pub struct HostKeyFingerprint(pub [u8; 32]);   // SHA-256 of the SSH public key blob; Display "SHA256:<base64 no pad>"
pub struct DeviceKeyFingerprint(pub [u8; 32]); // same form
pub struct RelayUrl(String);
impl RelayUrl { pub fn parse(&str) -> Result<Self, RelayUrlError>; pub fn as_str(&self) -> &str; }
//   accepts wss://host[:port][/path]; accepts ws:// only for localhost, 127.0.0.0/8 and [::1]; no userinfo, query or fragment

// invite.rs
pub struct Invite { pub relay: RelayUrl, pub access_token: Option<AccessToken>, pub session_id: SessionId,
                    pub host_key: HostKeyFingerprint, pub secret: OneTimeSecret }
impl Invite { pub fn encode(&self) -> String; pub fn decode(text: &str) -> Result<Invite, InviteError>; }
pub enum InviteError { NotAnInvite, Damaged, UnsupportedVersion(u8), TooLong, BadRelay(RelayUrlError) }

// code.rs
pub struct VerificationCode(u32);          // 0..=999_999; Display: six digits, zero-padded; Copy, Eq
impl VerificationCode {
    pub fn from_entropy(bytes: [u8; 4]) -> Option<Self>;   // None when u32 >= 4_294_000_000 (rejection sampling)
    pub fn candidates(real: Self, entropy: impl FnMut() -> [u8; 4]) -> [Self; 3]; // real + 2 distinct decoys, position random
}
impl FromStr for VerificationCode   // exactly six ASCII digits, one optional space after the third
```

Invite wire form: `"rs1."` followed by unpadded base64url of: version `0x01` ‖ session ID (16) ‖ secret (32) ‖ host key fingerprint (32) ‖ token length `u8` ‖ token ‖ relay URL length `u16` BE ‖ relay URL ‖ first 4 bytes of SHA-256 over everything before. Base64 comes from `data-encoding`.

- [ ] **Step 1: Failing tests** in `invite.rs`:

```rust
#[test] fn round_trip() { let i = sample(); assert_eq!(Invite::decode(&i.encode()).unwrap(), i); }  // PartialEq for tests via ct_eq
#[test] fn starts_with_prefix() { assert!(sample().encode().starts_with("rs1.")); }
#[test] fn tolerates_chat_mangling() {                       // Review Focus 1
    let e = sample().encode();
    let wrapped = format!("  \"{}\n{}\"\r\n", &e[..40], &e[40..]);
    assert_eq!(Invite::decode(&wrapped).unwrap(), sample());
}
#[test] fn one_flipped_char_is_damaged() { /* flip each position in turn */ assert!(matches!(r, Err(InviteError::Damaged | InviteError::NotAnInvite))); }
#[test] fn rejects_plain_ws_to_public_host() { /* relay ws://example.com */ assert!(matches!(r, Err(InviteError::BadRelay(_)))); }
#[test] fn rejects_longer_than_limit() { assert!(matches!(Invite::decode(&"rs1.".to_owned().add(&"A".repeat(3000))), Err(InviteError::TooLong))); }
#[test] fn unknown_version_is_reported() { /* version byte 2, checksum valid */ assert!(matches!(r, Err(InviteError::UnsupportedVersion(2)))); }
proptest! { #[test] fn decode_never_panics(s in ".*") { let _ = Invite::decode(&s); }
            #[test] fn round_trip_any(i in arb_invite()) { prop_assert_eq!(Invite::decode(&i.encode()).unwrap(), i); } }
```

and in `code.rs`:

```rust
#[test] fn displays_six_digits() { assert_eq!(VerificationCode::from_entropy([0,0,0,7]).unwrap().to_string(), "000007"); }
#[test] fn rejects_biased_range() { assert!(VerificationCode::from_entropy(4_294_000_000u32.to_be_bytes()).is_none()); }
#[test] fn parses_with_optional_space() { assert_eq!("483 921".parse::<VerificationCode>().unwrap(), "483921".parse().unwrap()); }
#[test] fn rejects_five_digits_and_letters() { assert!("48392".parse::<VerificationCode>().is_err()); assert!("48392a".parse::<VerificationCode>().is_err()); }
proptest! { #[test] fn candidates_distinct_and_contain_real(seed in any::<u64>()) { /* 3 distinct, exactly one == real */ } }
```

- [ ] **Step 2:** `cargo test -p reach-proto`. Expected: compile errors for missing items.
- [ ] **Step 3:** Implement. `decode` strips ASCII whitespace and the characters `"`, `'`, `` ` ``, `<`, `>` anywhere before parsing. Every length is checked against `limits` before slicing; slicing uses `get(..)`.
- [ ] **Step 4:** `cargo test -p reach-proto`. Expected: pass.
- [ ] **Step 5:** Commit `feat(reach-proto): invite codec and verification code`.

---

### Task 3: Relay and exec wire types (`reach-proto`)

**Files:** `crates/reach-proto/src/{relay.rs,exec.rs}`

**Produces:**

```rust
// relay.rs
pub enum Role { Host, Helper }
pub fn relay_path(session: &SessionId, role: Role) -> String;                 // "/v1/session/<hex>?role=host|helper"
pub fn parse_relay_path(path_and_query: &str) -> Result<(SessionId, Role), RelayPathError>;
pub const PAIRED: &str = "paired";                                            // the one text message the relay sends
pub mod close { pub const NO_HOST: u16 = 4404; pub const CONFLICT: u16 = 4409; pub const UNAUTHORIZED: u16 = 4401;
                pub const LIMIT: u16 = 4429; pub const WAIT_TIMEOUT: u16 = 4408; pub const SESSION_LIMIT: u16 = 4410; }

// exec.rs
#[derive(Serialize, Deserialize)] #[serde(rename_all = "lowercase")]
pub enum Shell { Sh, Bash, Pwsh, Powershell, Cmd }
#[derive(Serialize, Deserialize)] #[serde(deny_unknown_fields)]
pub struct ExecHeader { pub seq: u64, pub shell: Option<Shell>, pub timeout_secs: u32 }   // None = host default
pub struct AuthPassword { pub secret: OneTimeSecret, pub code: VerificationCode }
impl AuthPassword { pub fn encode(&self) -> Zeroizing<String>;  pub fn parse(&str) -> Result<Self, AuthPasswordError>; }
//   "<unpadded base64url of 32 bytes>.<six digits>"
```

On the wire a command is: SSH `exec` request whose payload is the JSON `ExecHeader`; then the command text as channel data, ended by EOF; host replies with stdout as data, stderr as extended data type 1, then exit status.

- [ ] **Step 1: Failing tests:**

```rust
#[test] fn path_round_trip() { for role in [Role::Host, Role::Helper] { assert_eq!(parse_relay_path(&relay_path(&sid(), role)).unwrap(), (sid(), role)); } }
#[test] fn path_rejects_extras() { for p in ["/v1/session/zz?role=host", "/v1/session/<hex>?role=admin", "/v2/session/<hex>?role=host", "/v1/session/<hex>?role=host&x=1"] { assert!(parse_relay_path(p).is_err()); } }
#[test] fn header_rejects_unknown_fields() { assert!(serde_json::from_str::<ExecHeader>(r#"{"seq":1,"shell":null,"timeout_secs":5,"cwd":"/"}"#).is_err()); }
#[test] fn header_shell_names() { assert_eq!(serde_json::to_string(&Shell::Powershell).unwrap(), "\"powershell\""); }
#[test] fn auth_password_round_trip() { let p = sample(); let q = AuthPassword::parse(&p.encode()).unwrap(); assert!(q.secret.ct_eq(&p.secret)); assert_eq!(q.code, p.code); }
#[test] fn auth_password_rejects_malformed() { for s in ["", ".", "abc", "abc.123456", "<valid b64>.12345", "<valid b64>.1234567", "<valid b64>.123456.x"] { assert!(AuthPassword::parse(s).is_err()); } }
proptest! { #[test] fn parsers_never_panic(s in ".*") { let _ = parse_relay_path(&s); let _ = AuthPassword::parse(&s); } }
```

- [ ] **Step 2:** Run, expect missing-item errors. **Step 3:** Implement. **Step 4:** Run, expect pass.
- [ ] **Step 5:** Commit `feat(reach-proto): relay path, exec header, auth password`.

---

### Task 4: Audit log (`reach-audit`)

**Files:** `crates/reach-audit/src/{record.rs,writer.rs,verify.rs,lib.rs}`

**Produces:**

```rust
#[derive(Serialize, Deserialize)] #[serde(tag = "type", rename_all = "snake_case")]
pub enum Record {
    SessionOpened { side: Side, session_id: String, host_key: String, device_key: String, helper_label: String,
                    verification_code: String, relay: String, elevated: bool, version: String },
    CommandStarted { seq: u64, shell: String, text: String, text_sha256: String },
    CommandFinished { seq: u64, exit: Exit, stdout_sha256: String, stderr_sha256: String,
                      stdout: String, stderr: String, truncated: bool },   // stdout/stderr base64, capped at AUDIT_OUTPUT_CAP
    SessionClosed { reason: String },
}
pub enum Side { Host, Helper }
#[serde(rename_all = "snake_case")] pub enum Exit { Code(i32), TimedOut, Killed }
pub struct AuditWriter { /* file, last hash */ }
impl AuditWriter {
    pub fn create(path: &Path) -> Result<Self, AuditError>;      // fails if the file exists; owner-only permissions at creation
    pub fn append(&mut self, time_unix_ms: u64, record: &Record) -> Result<[u8; 32], AuditError>;  // flushes
}
pub struct Verified { pub records: Vec<(u64, Record)>, pub last_hash: [u8; 32] }
pub fn verify(path: &Path) -> Result<Verified, AuditError>;      // AuditError::BrokenChain { line }, ::Malformed { line }, ::Io
pub struct OutputDigest { /* sha256 state, capped buffer, truncated flag */ }
impl OutputDigest { pub fn new() -> Self; pub fn update(&mut self, bytes: &[u8]); pub fn finish(self) -> (String /*hex*/, String /*base64*/, bool); }
```

Each line is `{"prev":"<64 hex>","time":<ms>,"record":{…}}`. `prev` is the SHA-256 of the previous line's bytes without the newline; the first line's `prev` is 64 zeros.

- [ ] **Step 1: Failing tests:**

```rust
#[test] fn written_log_verifies() { /* open, 2 commands, close */ assert_eq!(verify(&p).unwrap().records.len(), 6); }
#[test] fn first_prev_is_zeros() { assert!(first_line(&p).contains(&"0".repeat(64))); }
#[test] fn create_refuses_existing_file() { assert!(AuditWriter::create(&p).is_err()); }
#[cfg(unix)] #[test] fn file_is_owner_only() { assert_eq!(mode(&p) & 0o777, 0o600); }
#[test] fn digest_caps_but_hashes_everything() { let mut d = OutputDigest::new(); d.update(&vec![7u8; 3 << 20]); let (hash, kept, trunc) = d.finish();
    assert!(trunc); assert_eq!(decode(&kept).len(), 1 << 20); assert_eq!(hash, hex(sha256(&vec![7u8; 3 << 20]))); }
proptest! { #[test] fn any_single_byte_change_fails(idx in any::<prop::sample::Index>(), bit in 0u8..8) {
    /* flip one bit of a valid log */ prop_assert!(verify(&p).is_err()); } }
proptest! { #[test] fn dropping_or_swapping_a_line_fails(/* line index */) { prop_assert!(matches!(verify(&p), Err(AuditError::BrokenChain{..}|AuditError::Malformed{..}))); } }
```

- [ ] **Step 2:** Run, expect failure. **Step 3:** Implement; permissions via `OpenOptions` with `mode(0o600)` on Unix and `create_new(true)` everywhere. **Step 4:** Run, expect pass.
- [ ] **Step 5:** Commit `feat(reach-audit): hash-chained audit log`.

---

### Task 5: Relay (`reach-relay`)

**Files:** `crates/reach-relay/src/{admission.rs,table.rs,limits.rs,server.rs,lib.rs}`

**Produces:**

```rust
pub trait Admission: Send + Sync + 'static { fn admit(&self, presented_token: Option<&str>, role: Role) -> bool; }
pub struct OpenAdmission;                         // admits everyone
pub struct TokenAdmission(/* AccessToken */);     // constant-time comparison
pub struct RelayLimits { pub invite_wait: Duration /*15 min*/, pub pairing_grace: Duration /*10 s*/, pub max_session: Duration /*8 h*/,
                         pub max_bytes: u64 /*1 GiB*/, pub per_address: u32 /*20*/ }
impl Default for RelayLimits
pub struct Relay { /* … */ }
impl Relay {
    pub async fn bind(addr: SocketAddr, admission: Arc<dyn Admission>, limits: RelayLimits) -> io::Result<Relay>;
    pub fn local_addr(&self) -> SocketAddr;
    pub async fn run(self, shutdown: impl Future<Output = ()>) -> io::Result<()>;
}
```

Behaviour: plain WebSocket listener (TLS is terminated in front; built-in TLS is M4). The handshake callback reads path and `Authorization: Bearer` header; a bad path gets HTTP 404, refused admission closes with `close::UNAUTHORIZED`. A host registers under its session ID (`CONFLICT` if one is already waiting or paired). A helper joining pairs with the waiting host, or waits up to `pairing_grace` for one, else `NO_HOST`. On pairing the relay sends the text message `PAIRED` to both, then copies binary messages each way until either closes, `max_session` elapses or `max_bytes` is exceeded (`SESSION_LIMIT`); closing one side closes the other. A waiting host is dropped after `invite_wait` (`WAIT_TIMEOUT`). Messages over `MAX_WS_MESSAGE` and text messages from peers close the pair. The relay logs session ID prefix, role, byte counts and durations only.

- [ ] **Step 1: Failing tests** (`crates/reach-relay/tests/relay.rs`, real sockets on `127.0.0.1:0`, paused time):

```rust
#[tokio::test] async fn pairs_and_copies_both_ways()            // host sends b"abc", helper reads b"abc"; and reverse
#[tokio::test] async fn both_receive_paired_before_any_payload()
#[tokio::test] async fn helper_without_host_gets_no_host_after_grace()   // advance 10 s → close code 4404
#[tokio::test] async fn helper_arriving_first_is_paired_when_host_registers_within_grace()
#[tokio::test] async fn second_host_for_same_session_is_conflict()        // 4409
#[tokio::test] async fn second_helper_while_paired_is_no_host()           // 4404 after grace
#[tokio::test] async fn closing_one_side_closes_the_other()
#[tokio::test] async fn waiting_host_times_out()                          // advance 15 min → 4408
#[tokio::test] async fn session_ends_at_max_bytes_and_max_duration()      // 4410, both sides
#[tokio::test] async fn wrong_or_missing_token_is_unauthorized()          // 4401 with TokenAdmission
#[tokio::test] async fn per_address_limit()                               // 21st concurrent connection → 4429
#[tokio::test] async fn oversized_and_text_messages_close_the_pair()
#[tokio::test] async fn host_can_register_again_after_pair_ends()         // same session ID, fresh socket
#[test] fn relay_has_no_ssh_dependency()                                  // invariant 8: parse `cargo metadata`, assert no russh/ssh-key in reach-relay's tree
```

- [ ] **Step 2:** Run, expect failure. **Step 3:** Implement with `tokio-tungstenite` `accept_hdr_async`; the session table is one `Mutex<HashMap<SessionId, Slot>>` in `table.rs`, held only across non-awaiting code. **Step 4:** Run, expect pass.
- [ ] **Step 5:** Commit `feat(reach-relay): payload-blind rendezvous relay`.

---

### Task 6: Tunnel (`reach-tunnel`)

**Files:** `crates/reach-tunnel/src/{stream.rs,connect.rs,lib.rs}`

**Consumes:** `RelayUrl`, `AccessToken`, `SessionId`, `Role`, `relay_path`, `PAIRED`, `close::*`.

**Produces:**

```rust
pub struct TunnelStream { /* … */ }                 // AsyncRead + AsyncWrite + Unpin + Send + 'static
pub async fn connect(relay: &RelayUrl, token: Option<&AccessToken>, session: &SessionId, role: Role)
    -> Result<TunnelStream, TunnelError>;           // resolves once PAIRED has been received
pub enum TunnelError { Unreachable(String), Timeout, Unauthorized, NoHost, Conflict, Limit, WaitTimeout, Protocol(String) }
```

`wss://` uses rustls with the operating system's trust store (`rustls-platform-verifier`); `ws://` is plain. TCP connect and WebSocket handshake together are bounded by `CONNECT_TIMEOUT`; waiting for `PAIRED` is not bounded here (the host waits for a helper as long as the relay allows). Writes are chunked to `MAX_WS_MESSAGE`. A relay close code maps to the matching `TunnelError`.

- [ ] **Step 1: Failing tests** (`tests/tunnel.rs`, against an in-process `reach_relay::Relay` as a dev-dependency):

```rust
#[tokio::test] async fn bytes_cross_the_relay()                 // 1 MiB random each way, read back identical
#[tokio::test] async fn connect_resolves_only_after_pairing()   // host future pending until helper connects
#[tokio::test] async fn unreachable_relay_fails_within_connect_timeout()   // closed port → Unreachable; black-hole address with paused time → Timeout
#[tokio::test] async fn close_codes_map_to_errors()             // NoHost, Conflict, Unauthorized
#[tokio::test] async fn peer_close_is_eof_on_read()
```

- [ ] **Step 2:** Run, expect failure. **Step 3:** Implement. **Step 4:** Run, expect pass.
- [ ] **Step 5:** Commit `feat(reach-tunnel): relay client byte stream`.

---

### Task 7: Host — invite state, admission policy, SSH authentication (`reach-host`)

**Files:** `crates/reach-host/src/{config.rs,invite_state.rs,policy.rs,ssh.rs,lib.rs}`

**Consumes:** `reach-proto` types; `russh::server::{run_stream, Config, Handler, Auth}`, `russh::{MethodSet, MethodKind, Preferred}`.

**Produces:**

```rust
// invite_state.rs — pure, no I/O
pub enum SpendReason { SessionEnded, Denied, WrongCode, TooManyFailures, Expired, HostClosed }
pub struct InviteState { /* failures, spent, created_at */ }
impl InviteState {
    pub fn new(now: Instant) -> Self;
    pub fn spent(&self, now: Instant) -> Option<SpendReason>;       // Expired once now - created >= INVITE_TTL and no session began
    pub fn record_auth_failure(&mut self);                           // 5th → TooManyFailures
    pub fn begin_session(&mut self) -> Result<(), SpendReason>;      // at most once, ever
    pub fn spend(&mut self, reason: SpendReason);
}
// policy.rs
pub enum Admission { Refused, Admitted { approval_required: bool } }
pub trait AdmissionPolicy: Send + Sync { fn admit(&self, device: &DeviceKeyFingerprint, secret: &OneTimeSecret) -> Admission; }
pub struct InvitePolicy { /* the invite's secret */ }               // any device key with the right secret; approval required
// ssh.rs
pub fn server_config(host_key: russh::keys::PrivateKey) -> Arc<russh::server::Config>;
pub struct Authenticated { pub device: DeviceKeyFingerprint, pub label: String, pub code: VerificationCode }
pub(crate) struct HostHandler { /* … */ }                           // implements russh::server::Handler
```

`server_config`: `Config::default()` then set `preferred.kex` to the list in Global Constraints, `preferred.key` to Ed25519 only, `methods` to public key only, `auth_rejection_time` to 0 (the partial-success reply after the public key must not be delayed), `max_auth_attempts` to `MAX_AUTH_FAILURES`, keepalive from `limits`, `keys = vec![host_key]`.

`HostHandler` authentication: `auth_publickey` records the device key fingerprint and the label (the SSH user name, truncated to 64 chars, control characters removed) and returns `Auth::Reject { proceed_with_methods: Some(password only), partial_success: true }`. `auth_password` rejects unless a public key succeeded earlier on this connection, parses `AuthPassword`, asks the policy, and on refusal or parse error calls `record_auth_failure`. On admission it yields `Authenticated` and returns `Accept`. Every other method stays rejected. Failures from a connection that never completes a public-key step do not count.

- [ ] **Step 1: Failing tests.** Unit tests in `invite_state.rs`:

```rust
#[test] fn fifth_failure_spends() { let mut s = new(); for _ in 0..4 { s.record_auth_failure(); assert!(s.spent(t0()).is_none()); } s.record_auth_failure(); assert!(matches!(s.spent(t0()), Some(SpendReason::TooManyFailures))); }
#[test] fn expires_after_ttl_when_unused() { assert!(matches!(new().spent(t0() + INVITE_TTL), Some(SpendReason::Expired))); }
#[test] fn does_not_expire_during_a_session() { let mut s = new(); s.begin_session().unwrap(); assert!(s.spent(t0() + INVITE_TTL * 4).is_none()); }
#[test] fn second_session_is_refused() { let mut s = new(); s.begin_session().unwrap(); s.spend(SpendReason::SessionEnded); assert!(s.begin_session().is_err()); }
#[test] fn begin_after_spend_is_refused() { for r in all_reasons() { let mut s = new(); s.spend(r); assert!(s.begin_session().is_err()); } }
```

Component tests in `tests/auth.rs`, over `tokio::io::duplex`, with a raw `russh` client:

```rust
#[tokio::test] async fn key_then_secret_authenticates()                 // yields Authenticated { label: "anna@laptop", code: 483921 }
#[tokio::test] async fn secret_without_prior_key_is_rejected()          // password-first attempt → Failure
#[tokio::test] async fn wrong_secret_counts_and_fifth_spends_invite()
#[tokio::test] async fn drop_before_auth_does_not_count()               // connect, close after kex; failures == 0
#[tokio::test] async fn client_offering_only_curve25519_cannot_connect()        // invariant 2, host side
#[tokio::test] async fn negotiated_kex_is_mlkem_and_strict()            // client `kex_done` names: mlkem768x25519-sha256, strict_kex true
#[tokio::test] async fn label_is_sanitised()                            // user "a\u{1b}[31mb\n" + 100 chars → no control chars, len <= 64
#[tokio::test] async fn auth_error_text_reveals_nothing()               // same client-visible result for wrong secret, bad format, spent invite
```

- [ ] **Step 2:** Run, expect failure. **Step 3:** Implement. Confirm here that `russh` builds with `default-features = false, features = ["aws-lc-rs", "kex-mlkem"]`; add only the features the compiler demands. **Step 4:** Run, expect pass.
- [ ] **Step 5:** Commit `feat(reach-host): invite state and two-step SSH authentication`.

---

### Task 8: Host — approval gate and events (`reach-host`)

**Files:** `crates/reach-host/src/{approval.rs,events.rs,ssh.rs}`

**Produces:**

```rust
// events.rs
pub enum HostEvent {
    InviteReady { invite: String, expires_in: Duration },
    ApprovalRequested { label: String, device: DeviceKeyFingerprint, candidates: [VerificationCode; 3], elevated: bool },
    SessionActive,
    CommandStarted { seq: u64, shell: Shell, text: String },
    CommandOutput { seq: u64, stderr: bool, bytes: Bytes },
    CommandFinished { seq: u64, exit: reach_audit::Exit },
    SessionEnded { reason: EndReason },
    InviteSpent { reason: SpendReason },
}
pub enum EndReason { HostDisconnected, HelperDisconnected, ConnectionLost, HostClosed }
// approval.rs
pub enum Decision { Pick(VerificationCode), Deny }
pub struct Pending(/* private */);     // a connection that is authenticated but not approved
pub struct Active(/* private */);      // only this type can accept a channel
impl Pending { pub fn decide(self, d: Decision, real: VerificationCode) -> Result<Active, SpendReason>; }  // WrongCode / Denied
```

The handler stores each `ChannelOpenHandle` that arrives while pending and answers it only after the decision: accept on `Active`, otherwise the connection is closed. No approval within `APPROVAL_TIMEOUT` is a denial. `channel_open_session` and `exec_request` are reachable only through `Active`, enforced by the types.

- [ ] **Step 1: Failing tests** (`tests/approval.rs`, duplex stream, raw client):

```rust
#[tokio::test] async fn channel_open_waits_for_approval()        // open future pending; after Pick(real) it resolves Ok
#[tokio::test] async fn no_channel_before_approval()             // invariant 1: exec sent while pending produces no CommandStarted event and no process
#[tokio::test] async fn wrong_pick_closes_and_spends()           // Pick(decoy) → client sees disconnect; InviteSpent { WrongCode }
#[tokio::test] async fn deny_closes_and_spends()
#[tokio::test] async fn approval_times_out_after_five_minutes()  // paused time
#[tokio::test] async fn candidates_contain_the_helpers_code_once()
#[tokio::test] async fn event_order_is_approval_then_active()
```

- [ ] **Step 2:** Run, expect failure. **Step 3:** Implement. **Step 4:** Run, expect pass.
- [ ] **Step 5:** Commit `feat(reach-host): approval gate`.

---

### Task 9: Host — command runner (`reach-host::runner`)

**Files:** `crates/reach-host/src/runner/{mod.rs,shell.rs,platform/mod.rs,platform/unix.rs,platform/windows.rs}`; tests `crates/reach-host/tests/runner.rs`

**Produces:**

```rust
pub struct CommandSpec { pub seq: u64, pub shell: Option<Shell>, pub text: String, pub timeout: Duration }
pub enum Chunk { Stdout(Bytes), Stderr(Bytes) }
pub struct Runner { /* kill group */ }
impl Runner {
    pub fn new() -> Result<Self, RunError>;
    pub fn default_shell() -> Shell;                 // Windows: Pwsh if on PATH else Powershell; elsewhere Sh
    pub async fn run(&self, spec: CommandSpec, out: mpsc::Sender<Chunk>) -> Result<Exit, RunError>;
    pub fn kill_all(&self);                          // idempotent; also runs on Drop
}
pub enum RunError { ShellNotFound(Shell), Spawn(io::Error), TooLong }
pub fn is_elevated() -> bool;
```

The command text is written to a new owner-only temporary file (`.sh`, `.ps1`, `.cmd`) and the shell is started on that file: `sh <file>` / `bash <file>`; `pwsh|powershell -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File <file>`; `cmd /D /Q /C <file>`. The file is removed when the command ends. Standard input of the child is closed. Output is read in chunks of at most 32 KiB and sent on the bounded channel, so a slow helper applies back-pressure. On timeout the whole group is killed and the result is `Exit::TimedOut`.

All children belong to one kill group created in `Runner::new` and are members before they execute anything: a process group on Unix, a Job Object with kill-on-close on Windows. Evaluate the `process-wrap` crate (tokio support, `ProcessGroup`, `JobObject`) first; if it does not guarantee membership before first instruction on Windows, implement the platform module directly and follow the `unsafe` rule in `rust-guidelines.md`.

- [ ] **Step 1: Failing tests** (each runs on all three CI systems with the platform's shells):

```rust
#[tokio::test] async fn captures_stdout_stderr_and_exit_code()      // "echo out; echo err >&2; exit 3" and the PowerShell/cmd equivalents → Code(3)
#[tokio::test] async fn text_is_data_not_command_line()             // text containing quotes, $, %, backticks, newlines, non-ASCII is echoed back exactly
#[tokio::test] async fn output_is_byte_exact_when_not_utf8()        // Review Focus 2: emit bytes 0x00..=0xFF, compare
#[tokio::test] async fn large_output_is_streamed_with_bounded_memory()   // Review Focus 2: 200 MiB to a slow consumer; channel never holds > its bound
#[tokio::test] async fn timeout_kills_and_reports()                 // sleep 60 with timeout 1 s → TimedOut; no process left
#[tokio::test] async fn grandchildren_die_with_the_group()          // Review Focus 3: shell starts a background child that starts a child; kill_all; poll PIDs → gone
#[tokio::test] async fn process_ignoring_termination_is_killed()    // Review Focus 3: Unix `trap '' TERM; sleep 60`
#[tokio::test] async fn drop_kills_everything()                     // invariant 6
#[tokio::test] async fn two_commands_run_concurrently()
#[tokio::test] async fn missing_shell_is_reported()                 // Shell::Pwsh on a system without it → ShellNotFound
#[tokio::test] async fn temp_file_is_removed_and_was_owner_only()
#[tokio::test] async fn text_over_limit_is_refused()                // MAX_COMMAND_LEN + 1 → TooLong
```

- [ ] **Step 2:** Run, expect failure. **Step 3:** Implement. **Step 4:** Run on all three systems (push a branch; CI is the check for the two you are not on). Expected: pass.
- [ ] **Step 5:** Commit `feat(reach-host): command runner with kill group`.

---

### Task 10: Host — sessions end to end (`reach-host::host`)

**Files:** `crates/reach-host/src/{host.rs,ssh.rs,config.rs}`; tests `crates/reach-host/tests/host.rs`

**Consumes:** Tasks 4, 7, 8, 9.

**Produces:**

```rust
pub trait Connector: Send + 'static {              // yields one byte stream per helper attempt
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    fn next(&mut self) -> impl Future<Output = Result<Self::Stream, ConnectorError>> + Send;
}
pub struct RelayConnector { /* relay, token, session id */ }     // impl Connector via reach_tunnel::connect(.., Role::Host)
pub struct HostConfig { pub relay: RelayUrl, pub access_token: Option<AccessToken>, pub audit_dir: PathBuf }
pub struct Host;
impl Host {
    pub async fn start(config: HostConfig) -> Result<(HostHandle, mpsc::Receiver<HostEvent>), HostError>;
    pub async fn start_with<C: Connector>(config: HostConfig, connector: C) -> Result<(HostHandle, mpsc::Receiver<HostEvent>), HostError>;
}
#[derive(Clone)] pub struct HostHandle { /* … */ }
impl HostHandle { pub async fn decide(&self, d: Decision); pub async fn disconnect(&self); pub async fn closed(&self); }
```

`start` draws the session ID and secret from the OS, generates an Ed25519 host key in memory, builds the invite, emits `InviteReady`, then loops: take a stream from the connector, run one SSH connection on it, and repeat until the invite is spent. After approval: `SessionOpened` goes to the audit log (file `<audit_dir>/<UTC timestamp>-<session id prefix>-host.jsonl`), `SessionActive` is emitted. Each `exec` request: parse `ExecHeader` (reject unknown fields and `timeout_secs` of 0 or above `MAX_COMMAND_TIMEOUT`), collect the text until EOF (limit `MAX_COMMAND_LEN`), then run it. One code path fans each chunk out to the SSH channel, the event stream and the `OutputDigest`. Exit maps to SSH exit status: `Code(n)` → `n as u32`, `TimedOut` → 124, `Killed` → 125. Session end for any reason: `kill_all`, `SessionClosed` record, `SessionEnded` and `InviteSpent` events. The event channel is bounded; `CommandOutput` events are dropped (and counted) when the front end lags, never the SSH data.

- [ ] **Step 1: Failing tests** (duplex connector, raw `russh` client, temp audit dir):

```rust
#[tokio::test] async fn full_session_runs_a_command()               // events: InviteReady, ApprovalRequested, SessionActive, CommandStarted, CommandOutput.., CommandFinished, SessionEnded, InviteSpent
#[tokio::test] async fn helper_gets_exit_status_and_split_streams()
#[tokio::test] async fn live_view_and_audit_log_match_what_the_helper_got()   // same bytes hash in all three
#[tokio::test] async fn audit_log_verifies_and_has_expected_records()
#[tokio::test] async fn disconnect_kills_running_command_and_spends_invite()  // invariant 6
#[tokio::test] async fn stream_eof_mid_command_ends_session_and_kills()
#[tokio::test] async fn invite_admits_one_session_only()            // invariant 4: second connection with correct key+secret after session end → refused
#[tokio::test] async fn second_connection_during_session_is_refused()
#[tokio::test] async fn pre_auth_drop_leaves_invite_usable()        // connect, drop; next connection authenticates
#[tokio::test] async fn unused_invite_expires()                     // advance 15 min → InviteSpent { Expired }, connector no longer polled
#[tokio::test] async fn bad_exec_headers_are_refused()              // unknown field, timeout 0, timeout > 24 h, invalid JSON → channel failure, no process
#[tokio::test] async fn slow_front_end_does_not_stall_the_command() // Review Focus 2: never read events; command with 50 MiB output completes
#[tokio::test] async fn secrets_never_reach_diagnostic_logs()       // invariant 7: capture tracing output of a full session, search for secret, token, private key bytes
```

- [ ] **Step 2:** Run, expect failure. **Step 3:** Implement. **Step 4:** Run, expect pass.
- [ ] **Step 5:** Commit `feat(reach-host): host core with sessions, live events and audit log`.

---

### Task 11: Helper — device key and SSH client (`reach-client`)

**Files:** `crates/reach-client/src/{device_key.rs,ssh.rs,lib.rs}`; tests `crates/reach-client/tests/client.rs` (dev-dependency on `reach-host` for a real peer)

**Produces:**

```rust
pub struct DeviceKey { /* Arc<PrivateKey> */ }
impl DeviceKey {
    pub fn load_or_create(path: &Path) -> Result<Self, DeviceKeyError>;   // OpenSSH format; created owner-only; refuses a file others can read (Unix)
    pub fn fingerprint(&self) -> DeviceKeyFingerprint;
}
pub struct PendingSession { /* … */ }
pub struct ActiveSession { /* … */ }
pub async fn open<S>(stream: S, invite: &Invite, key: &DeviceKey, label: &str) -> Result<PendingSession, ConnectError>
    where S: AsyncRead + AsyncWrite + Unpin + Send + 'static;
impl PendingSession { pub fn code(&self) -> VerificationCode; pub async fn approved(self) -> Result<ActiveSession, ConnectError>; }
impl ActiveSession {
    pub async fn exec(&self, shell: Option<Shell>, text: &str, timeout: Duration, out: mpsc::Sender<Chunk>) -> Result<Exit, ExecError>;
    pub async fn disconnect(self);
    pub async fn closed(&self);                       // resolves when the connection ends for any reason
}
pub enum ConnectError { HostKeyMismatch, KeyExchangeRefused, AuthenticationFailed, Refused, Lost, Tunnel(TunnelError) }
pub enum ExecError { NotActive, Lost, Refused }
pub enum Chunk { Stdout(Bytes), Stderr(Bytes) }      // helper-side twin of the host's type
```

`open`: client config with the kex list from Global Constraints and Ed25519 host keys only; `check_server_key` returns true only when the SHA-256 fingerprint of the presented key equals `invite.host_key` (certificates are refused); authenticate with the device key under user name `label`, expect partial success, draw a `VerificationCode` from OS randomness, send `AuthPassword`. `approved` opens a session channel, which the host answers only after its decision, and closes it again. `exec` numbers commands from 1, writes the helper-side audit log (`…-helper.jsonl`) through the same `OutputDigest`, and maps exit status 124/125 back to `TimedOut`/`Killed`. Default label: `<user>@<machine>`.

- [ ] **Step 1: Failing tests:**

```rust
#[tokio::test] async fn opens_and_reports_a_code_the_host_received()
#[tokio::test] async fn wrong_host_key_is_refused_before_auth()     // invariant 3: invite with altered fingerprint → HostKeyMismatch; host saw no auth attempt
#[tokio::test] async fn server_without_mlkem_is_refused()           // invariant 2, helper side: raw russh server offering curve25519 only
#[tokio::test] async fn wrong_secret_is_authentication_failed()
#[tokio::test] async fn approved_resolves_after_pick_and_refused_after_deny()
#[tokio::test] async fn exec_streams_and_returns_exit()
#[tokio::test] async fn exec_after_host_disconnect_is_lost()
#[tokio::test] async fn two_execs_at_once_keep_their_output_apart()
#[tokio::test] async fn helper_audit_log_matches_host_log_per_command()   // same seq, text_sha256, stdout_sha256, stderr_sha256
#[test] fn device_key_is_created_once_and_owner_only()
#[cfg(unix)] #[test] fn device_key_readable_by_others_is_refused()
```

- [ ] **Step 2:** Run, expect failure. **Step 3:** Implement. **Step 4:** Run, expect pass.
- [ ] **Step 5:** Commit `feat(reach-client): device key and SSH client`.

---

### Task 12: Helper — session process and local IPC (`reach-client`)

**Files:** `crates/reach-client/src/{session.rs,daemon.rs,ipc/mod.rs,ipc/frame.rs,ipc/server.rs,ipc/client.rs,ipc/path.rs}`; tests `crates/reach-client/tests/ipc.rs`

**Produces:**

```rust
// ipc/frame.rs — u32 BE length (<= MAX_IPC_MESSAGE) + JSON
#[derive(Serialize, Deserialize)] #[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request { Status, Wait, Exec { shell: Option<Shell>, text: String, timeout_secs: u32 }, Disconnect }
#[derive(Serialize, Deserialize)] #[serde(tag = "ev", rename_all = "snake_case")]
pub enum Reply { Status { state: State, code: String, host_label: String }, Approved, Out { stderr: bool, data: String /*base64*/ },
                 Exit { exit: Exit }, Error { kind: ErrorKind, message: String }, Done }
pub enum State { Pending, Active, Ended }
pub enum ErrorKind { NotActive, Refused, Lost, BadRequest }
// ipc/path.rs
pub fn runtime_dir() -> Result<PathBuf, IpcError>;       // Unix: $XDG_RUNTIME_DIR/reachshell or ~/.local/state/reachshell, mode 0700; Windows: named-pipe namespace
pub fn validate_name(name: &str) -> Result<(), IpcError>; // 1..=32 chars of [a-z0-9-]
pub fn list_sessions() -> Result<Vec<String>, IpcError>;
pub fn resolve(name: Option<&str>) -> Result<String, IpcError>;   // None → the only session, else IpcError::NoSession / ::Ambiguous(Vec<String>)
// ipc/client.rs
pub async fn request(name: &str, req: Request) -> Result<impl Stream<Item = Result<Reply, IpcError>>, IpcError>;
// daemon.rs
pub struct DaemonArgs { pub name: String, pub label: String }
pub async fn run_daemon(args: DaemonArgs, invite: Invite, key: DeviceKey, ready: impl FnOnce(Result<VerificationCode, ConnectError>)) -> ExitCode;
```

`run_daemon` connects (`reach_tunnel::connect(.., Role::Helper)` then `open`), calls `ready` with the code or the error, serves the local socket until the session ends or `Disconnect` arrives, then removes the socket and exits. Local sockets come from `interprocess` (Unix domain socket; Windows named pipe `reachshell-<user SID>-<name>` restricted to the current user). Before binding, an existing socket is probed: if something answers `Status`, binding fails with `IpcError::NameInUse`; if nothing answers, the stale file is removed. Confirm while implementing that `interprocess` can set the named pipe's security descriptor; if not, use the platform module route from `rust-guidelines.md`.

- [ ] **Step 1: Failing tests:**

```rust
proptest! { #[test] fn frame_decoder_never_panics(bytes in vec(any::<u8>(), 0..4096)) { let _ = decode(&bytes); } }
#[test] fn frame_over_limit_is_refused()
#[test] fn unknown_request_fields_are_refused()
#[test] fn names_are_validated()                                // "", "A", "a/b", "..", 33 chars → Err
#[tokio::test] async fn status_wait_exec_disconnect_round_trip()          // in-process daemon against a real host core
#[tokio::test] async fn exec_while_pending_is_not_active()
#[tokio::test] async fn exec_with_no_session_says_so()          // Review Focus 5: IpcError::NoSession
#[tokio::test] async fn resolve_with_two_sessions_is_ambiguous_and_lists_them()   // Review Focus 5
#[tokio::test] async fn stale_socket_is_replaced()              // Review Focus 5: leftover file, nobody listening → bind succeeds
#[tokio::test] async fn live_socket_is_not_taken_over()         // Review Focus 5: second daemon with same name → NameInUse, first keeps working
#[tokio::test] async fn socket_is_gone_after_session_ends()
#[cfg(unix)] #[tokio::test] async fn socket_and_dir_are_owner_only()      // threat 11
#[tokio::test] async fn client_disconnecting_mid_exec_does_not_kill_the_session()
```

- [ ] **Step 2:** Run, expect failure. **Step 3:** Implement. **Step 4:** Run on all three systems. Expected: pass.
- [ ] **Step 5:** Commit `feat(reach-client): session process and local IPC`.

---

### Task 13: Terminal front end (`reach-term`)

**Files:** `crates/reach-term/src/{tty.rs,view.rs,lib.rs}`

**Consumes:** `HostHandle`, `HostEvent`, `Decision`.

**Produces:**

```rust
pub fn require_interactive(stdin_is_tty: bool, stdout_is_tty: bool) -> Result<(), NotInteractive>;
pub async fn run<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(handle: HostHandle, events: mpsc::Receiver<HostEvent>,
    input: R, output: W, interrupt: impl Future<Output = ()>) -> io::Result<()>;
pub fn render(event: &HostEvent) -> String;      // pure; the whole live view is built from this
```

Texts are English constants in `view.rs`, one constant each, so M3 can replace them with translation lookups. Start: the warning "Only continue if you know the person helping you and asked for this help yourself. They will be able to run any command on this computer." then the invite. `ApprovalRequested`: helper label marked "(not verified)", device fingerprint, "Output from this computer will be sent to an AI service.", administrator-rights line when elevated, then the prompt "Type the six-digit code your helper tells you, or 'deny':". Input parses as `VerificationCode` → `Decision::Pick`; `deny` → `Decision::Deny`; anything else re-prompts and makes no decision. The terminal never prints the candidate codes. During a session each command is shown as `> text`, output indented, stderr marked, bytes that are not printable replaced, each command's display capped at 64 KiB with a "… (n more bytes)" note. `interrupt` (Ctrl-C) calls `handle.disconnect()`.

- [ ] **Step 1: Failing tests:**

```rust
#[test] fn refuses_without_tty() { for (i, o) in [(false, true), (true, false), (false, false)] { assert!(require_interactive(i, o).is_err()); } }   // invariant 5
#[tokio::test] async fn warning_precedes_invite()
#[tokio::test] async fn typed_code_becomes_pick_and_deny_becomes_deny()
#[tokio::test] async fn garbage_input_reprompts_without_deciding()
#[tokio::test] async fn candidates_are_never_printed()          // output contains none of the three candidate strings before input
#[tokio::test] async fn interrupt_disconnects()
#[test] fn render_escapes_control_sequences()                   // output containing ESC[2J and \r does not reach the terminal raw
#[test] fn render_caps_long_output()
```

- [ ] **Step 2:** Run, expect failure. **Step 3:** Implement. **Step 4:** Run, expect pass.
- [ ] **Step 5:** Commit `feat(reach-term): terminal front end`.

---

### Task 14: The `reachshell` executable

**Files:** `crates/reachshell/src/{main.rs,cli.rs,cmd/*.rs}`; tests `crates/reachshell/tests/cli.rs`

**Produces** (clap derive):

```
reachshell host --no-gui --relay <URL> [--relay-token <T>] [--audit-dir <DIR>]      env: REACHSHELL_RELAY, REACHSHELL_RELAY_TOKEN
reachshell relay --listen <ADDR> [--token <T>] [--max-session-secs N] [--max-bytes N] [--per-address N]
reachshell connect <INVITE | -> [--name NAME] [--label LABEL]        "-" reads the invite from standard input
reachshell wait [-s NAME]
reachshell exec [-s NAME] [--shell sh|bash|pwsh|powershell|cmd] [--timeout SECS] (--stdin | -- <COMMAND>...)
reachshell disconnect [-s NAME]
reachshell audit verify <FILE>
```

- `host` without `--no-gui` prints "The windowed host arrives in a later version; use --no-gui." and exits 2. With it: `require_interactive(std::io::stdin().is_terminal(), std::io::stdout().is_terminal())`, then `Host::start` and `reach_term::run`.
- `connect` validates the invite, then starts itself as a detached child running the hidden subcommand `session-daemon --name … --label …` (new process group on Unix, `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP` on Windows), writes the invite to the child's standard input (never to its arguments), and reads one line from the child's standard output: the verification code or an error. It prints `Session "<name>" is waiting for approval. Tell the person at the host this code: 483 921` and exits 0. Default name: `host-` plus the first four hex characters of the session ID. Device key path: the platform's per-user configuration directory, `reachshell/device_key`.
- `wait` exits 0 on approval, 1 on refusal, 125 otherwise.
- `exec` joins the trailing arguments with single spaces, or reads standard input; streams `Out` replies to its own stdout/stderr unbuffered; exits with the remote code, 124 on timeout, 125 with a one-line message on stderr for every reachshell-side failure.
- `audit verify` prints the record count and final hash, exit 0; exit 1 with the failing line otherwise.
- Tokens given as arguments are visible in process listings; the help text for `--relay-token` and `--token` says so and names the environment variable.

- [ ] **Step 1: Failing tests** (spawn the built binary; relay and host run in-process from the library crates):

```rust
#[test] fn host_without_no_gui_explains_and_exits_2()
#[test] fn host_no_gui_with_piped_stdio_refuses()               // invariant 5 through the real binary
#[test] fn connect_prints_code_and_returns_while_pending()      // returns within 5 s although nobody approved
#[test] fn connect_with_damaged_invite_exits_125_with_message()
#[test] fn wait_then_exec_returns_remote_exit_code()            // exec -- exit 7  → process exit 7
#[test] fn exec_stdin_script_with_awkward_quoting()             // script with ' " $ ` \ and newlines arrives intact
#[test] fn exec_keeps_stdout_and_stderr_apart()
#[test] fn exec_timeout_exits_124()
#[test] fn exec_without_session_exits_125_and_says_how_to_connect()
#[test] fn disconnect_ends_session_and_host_reports_it()
#[test] fn invite_never_appears_in_daemon_arguments()           // inspect the child's command line
#[test] fn audit_verify_accepts_good_and_rejects_altered_log()
#[test] fn relay_token_can_come_from_environment()
```

- [ ] **Step 2:** Run, expect failure. **Step 3:** Implement. **Step 4:** Run on all three systems. Expected: pass.
- [ ] **Step 5:** Commit `feat(reachshell): command-line executable`.

---

### Task 15: End-to-end, invariant, adversarial and fuzz suites (`reach-e2e`, `fuzz/`)

**Files:** `crates/reach-e2e/src/lib.rs` (harness: `Rig::start()` gives an in-process relay on `127.0.0.1:0`, a host core with a scripted approver, and helper sessions through the real tunnel); `crates/reach-e2e/tests/{e2e.rs,invariants.rs,adversarial.rs}`; `fuzz/fuzz_targets/*.rs`; `.github/workflows/ci.yml`.

**Consumes:** everything.

- [ ] **Step 1: Write the suites.** Most invariants already have a component test; here each gets its named test through the full stack (relay included), as `testing.md` requires.

```rust
// invariants.rs
#[tokio::test] async fn invariant_1_no_channel_before_approval()
#[tokio::test] async fn invariant_2_only_mlkem768x25519_from_both_roles()
#[tokio::test] async fn invariant_3_helper_refuses_unpinned_host_key()
#[tokio::test] async fn invariant_4_invite_admits_one_session()
#[test]        fn invariant_5_host_requires_visible_terminal()
#[tokio::test] async fn invariant_6_session_end_kills_all_processes()
#[tokio::test] async fn invariant_7_no_secret_in_any_log()          // full session with known secret, token and device key; grep every tracing line and error string
#[test]        fn invariant_8_relay_has_no_ssh_dependency()

// adversarial.rs
#[tokio::test] async fn relay_that_swaps_in_its_own_ssh_server_is_detected()    // HostKeyMismatch
#[tokio::test] async fn relay_that_flips_a_byte_breaks_the_session_not_the_integrity()   // helper sees Lost, never altered output
#[tokio::test] async fn relay_that_replays_recorded_traffic_gets_nowhere()
#[tokio::test] async fn stranger_with_session_id_only_cannot_authenticate_and_costs_at_most_five_attempts()
#[tokio::test] async fn leaked_invite_attacker_needs_the_pick()     // attacker connects first; real helper has no code; wrong pick spends the invite
#[tokio::test] async fn second_helper_during_session_is_turned_away()
#[tokio::test] async fn drop_at_each_step()                         // table test: cut after pairing, after kex, after key auth, after secret, while pending, mid-command; assert invite state per overview "When an invite is spent" and zero surviving processes
#[tokio::test] async fn network_loss_mid_command()                  // Review Focus 4: black-hole the relay copy (no close); advance 45 s; host: tree killed, SessionEnded{ConnectionLost}; helper exec → ExecError::Lost
#[tokio::test] async fn oversized_exec_text_and_header_are_refused()
#[tokio::test] async fn hostile_output_is_delivered_as_bytes()      // ANSI escapes and text imitating reachshell messages arrive on stdout only, never on the IPC control path

// e2e.rs
#[tokio::test] async fn happy_path_three_commands_then_disconnect()
#[tokio::test] async fn both_audit_logs_verify_and_agree_per_command()
#[tokio::test] async fn relay_with_access_token_end_to_end()
```

- [ ] **Step 2:** Run `cargo test -p reach-e2e --locked`. Expected: every test passes; any failure here is a defect in an earlier task. Fix it there with a unit or component test added beside the code.
- [ ] **Step 3: Fuzz targets** for `Invite::decode`, `parse_relay_path`, `AuthPassword::parse`, and the IPC frame decoder. Run each for 60 s locally: `cargo +nightly fuzz run <target> -- -max_total_time=60`. Expected: no crash. Any finding becomes a unit test with the fix.
- [ ] **Step 4: CI.** Add a job running each fuzz target for 60 s per push and a scheduled nightly workflow running each for 30 min and `cargo deny check advisories`.
- [ ] **Step 5:** Update `docs/architecture/overview.md` and `threat-model.md` wherever the implementation settled a detail (relay close codes, `secret.code` password format, temp-file command hand-over), and tick the confirmed items under "Still unconfirmed" in the spec.
- [ ] **Step 6:** Commit `test: end-to-end, invariant, adversarial and fuzz suites`.

---

## Deviations from the spec, to confirm with the user

1. **Verification code is random, not handshake-derived** (ADR 0008, status proposed). Forced by the SSH library; security argument in the ADR.
2. **The relay listens without TLS in this milestone** and is meant to sit behind a TLS terminator; its own certificate handling moves to M4. Helper and host still require `wss://` for any non-loopback relay.
3. **The relay address for `host` comes from a flag or environment variable** in this milestone; the remembered first-start prompt belongs to the GUI in M3.
4. **Command text is handed to the shell through a temporary owner-only file**, the uniform answer to the quoting question the spec left to the builder. A copy of each command briefly exists on the host's disk.
