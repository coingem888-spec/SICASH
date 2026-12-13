//! Regression tests for audit findings N1 / N2 / R1
//! (2026-12-12), converted from the original PoCs: each test
//! now asserts the bug is FIXED, and would fail on the
//! pre-fix code. Black-box against the real `sicash-node`
//! binary on loopback (the node crate is binary-only, so
//! these tests drive the process the way an attacker /
//! operator would).
//!
//!   * N1: `SyncRequest{from_height:0, limit:u32::MAX}`
//!     returns at most `SYNC_LIMIT` blocks — the responder
//!     caps the limit, not just honest requesters.
//!   * N2: a forged second `Hello` mid-connection (another
//!     peer's id, attacker-chosen address, garbage
//!     signature) does not poison the peerbook: the victim's
//!     real address stays in `peers.txt`, the poison address
//!     never appears, the node never dials it, and the
//!     attacker's connection is dropped.
//!   * R1: a second node process on the same datadir fails
//!     fast with a clear lock error instead of running and
//!     double-signing; after the first instance stops, a
//!     restart on the same datadir works (lock released,
//!     persisted last-signed vote loaded) and keeps
//!     finalizing.
//!
//! Runtime: each test spawns real nodes (RandomX warmup is
//! tens of seconds on a small VM, then ~1 block/s). Run
//! with `--test-threads=1`.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use ed25519_dalek::SigningKey;
use sicash_core::DEV_CHAIN_ID;
use sicash_networking::{
    Inbound, PeerAddress, PeerId, TcpNetwork, WireMessage, PROTOCOL_VERSION,
};

/// Responder-side cap: a fixed responder never returns more
/// than this many blocks in one `SyncResponse`.
const SYNC_LIMIT: usize = 16;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_sicash-node"))
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn run_cli(args: &[&str]) -> (bool, String) {
    let out = Command::new(bin())
        .args(args)
        .output()
        .expect("failed to run sicash-node");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

fn init_address(output: &str) -> String {
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("address:") {
            return rest.trim().to_string();
        }
    }
    panic!("init printed no address line:\n{output}");
}

/// `status.json` height == finalized block count (engine height).
fn status_height(datadir: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(datadir.join("status.json")).ok()?;
    let needle = "\"height\": ";
    let at = text.find(needle)? + needle.len();
    let rest = &text[at..];
    let end = rest.find(|c: char| !c.is_ascii_digit())?;
    rest[..end].parse().ok()
}

fn wait_for<T>(what: &str, timeout: Duration, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(v) = f() {
            return v;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for {what} after {timeout:?}");
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// A spawned node process; killed on drop (including panic unwind).
struct NodeProc {
    child: Child,
    listen_addr: String,
}

impl Drop for NodeProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Scratch dir for one test; removed on drop.
struct WorkDir(PathBuf);

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn work_dir(name: &str) -> WorkDir {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "sicash-regression-{name}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    WorkDir(dir)
}

/// Init a datadir whose node is the sole genesis validator, and
/// point its config at `listen_port`. Returns the datadir.
fn init_sole_validator(work: &Path, listen_port: u16) -> PathBuf {
    let d = work.join("node0");
    let (ok, out) = run_cli(&["init", "--datadir", d.to_str().unwrap()]);
    assert!(ok, "init failed:\n{out}");
    let addr = init_address(&out);
    let pubkey = std::fs::read_to_string(d.join("node_key.pub")).unwrap();
    let pubkey = pubkey.trim();
    std::fs::write(
        d.join("genesis.txt"),
        format!("chain_id = {DEV_CHAIN_ID}\nfund {addr} 1000000\nvalidator {pubkey} 100\n"),
    )
    .unwrap();
    write_config(&d.join("config.toml"), listen_port);
    d
}

/// Rewrite the `listen_addr` line of an init-generated config.
fn write_config(cfg_path: &Path, listen_port: u16) {
    let cfg = std::fs::read_to_string(cfg_path).unwrap();
    let replaced = cfg.replace(
        "listen_addr = \"127.0.0.1:9333\"",
        &format!("listen_addr = \"127.0.0.1:{listen_port}\""),
    );
    assert_ne!(
        cfg, replaced,
        "config {} has no default listen_addr line to replace:\n{cfg}",
        cfg_path.display()
    );
    std::fs::write(cfg_path, replaced).unwrap();
}

/// Spawn `run` for `datadir`. `config` overrides the config path
/// (R1's second instance), mining stays ON (sole validator must
/// propose to finalize/vote). Both stdout and stderr land in
/// the log file so startup refusals are assertable.
fn spawn_node(
    work: &Path,
    log_name: &str,
    datadir: &Path,
    config: Option<&Path>,
    listen_port: u16,
) -> NodeProc {
    let log = std::fs::File::create(work.join(log_name)).unwrap();
    let log_err = log.try_clone().unwrap();
    let mut cmd = Command::new(bin());
    cmd.arg("run")
        .arg("--datadir")
        .arg(datadir.to_str().unwrap())
        .arg("--run-secs")
        .arg("900")
        .arg("--rpc-addr")
        .arg(format!("127.0.0.1:{}", free_port()))
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    if let Some(cfg) = config {
        cmd.arg("--config").arg(cfg.to_str().unwrap());
    }
    let child = cmd.spawn().expect("failed to spawn node");
    NodeProc {
        child,
        listen_addr: format!("127.0.0.1:{listen_port}"),
    }
}

fn wait_height(datadir: &Path, target: u64) -> u64 {
    wait_for(
        &format!("node to reach height {target}"),
        Duration::from_secs(300),
        || {
            let h = status_height(datadir)?;
            if h >= target {
                Some(h)
            } else {
                None
            }
        },
    )
}

/// An attacker/observer peer: free keypair, real TLS + signed
/// Hello via the public networking API.
struct Peer {
    net: TcpNetwork,
    rx: Receiver<Inbound>,
    addr: PeerAddress,
    id: PeerId,
}

fn make_peer(seed: u8) -> Peer {
    let key = SigningKey::from_bytes(&[seed; 32]);
    let id = PeerId::from_pubkey(&key.verifying_key().to_bytes());
    let (net, rx, addr) = TcpNetwork::bind(
        &PeerAddress("127.0.0.1:0".to_string()),
        id,
        &key,
        DEV_CHAIN_ID,
        None,
    )
    .unwrap();
    Peer { net, rx, addr, id }
}

/// Dial, retrying while the node process is still starting.
fn dial_retry(peer: &Peer, addr: &str) -> PeerId {
    let target = PeerAddress(addr.to_string());
    wait_for(
        &format!("dial {addr} to succeed"),
        Duration::from_secs(180),
        || peer.net.dial(&target).ok(),
    )
}

/// Receive messages until one matches `pred`, or panic on timeout.
fn recv_until(
    rx: &Receiver<Inbound>,
    what: &str,
    timeout: Duration,
    mut pred: impl FnMut(&WireMessage) -> bool,
) -> WireMessage {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for {what}");
        match rx.recv_timeout(remaining) {
            Ok(inb) => {
                if pred(&inb.msg) {
                    return inb.msg;
                }
            }
            Err(e) => panic!("timed out waiting for {what}: {e}"),
        }
    }
}

// ---------------------------------------------------------------------
// N1: SyncRequest responder caps `limit`
// ---------------------------------------------------------------------

#[test]
fn regression_n1_sync_request_limit_capped() {
    let work = work_dir("n1");
    let port = free_port();
    let datadir = init_sole_validator(&work.0, port);
    let node = spawn_node(&work.0, "node0.log", &datadir, None, port);

    let target = (SYNC_LIMIT + 8) as u64;
    let height = wait_height(&datadir, target);
    eprintln!("N1 regression: node at height {height}, requesting limit=u32::MAX");

    let attacker = make_peer(0xE1);
    let node_id = dial_retry(&attacker, &node.listen_addr);

    // Control: a small limit is honored exactly.
    attacker
        .net
        .send(
            &node_id,
            &WireMessage::SyncRequest {
                from_height: 0,
                limit: 1,
            },
        )
        .unwrap();
    let control = recv_until(
        &attacker.rx,
        "control SyncResponse (limit=1)",
        Duration::from_secs(60),
        |m| matches!(m, WireMessage::SyncResponse { .. }),
    );
    match control {
        WireMessage::SyncResponse { blocks } => {
            assert_eq!(blocks.len(), 1, "control request limit=1 must return 1 block");
            assert_eq!(blocks[0].block.header.height, 0);
        }
        _ => unreachable!(),
    }

    // Attack shape: absurd limit. The fixed responder caps
    // at SYNC_LIMIT blocks (the chain is longer, and these
    // blocks are small, so exactly SYNC_LIMIT come back).
    attacker
        .net
        .send(
            &node_id,
            &WireMessage::SyncRequest {
                from_height: 0,
                limit: u32::MAX,
            },
        )
        .unwrap();
    let attack = recv_until(
        &attacker.rx,
        "attack SyncResponse (limit=u32::MAX)",
        Duration::from_secs(60),
        |m| matches!(m, WireMessage::SyncResponse { .. }),
    );
    match attack {
        WireMessage::SyncResponse { blocks } => {
            eprintln!(
                "N1 fixed: limit=u32::MAX returned {} blocks (cap {SYNC_LIMIT})",
                blocks.len()
            );
            assert!(
                blocks.len() <= SYNC_LIMIT,
                "responder returned {} blocks for limit=u32::MAX — N1 not fixed",
                blocks.len()
            );
            assert_eq!(
                blocks.len(),
                SYNC_LIMIT,
                "chain is longer than the cap, so a full capped batch is expected"
            );
            for (i, fin) in blocks.iter().enumerate() {
                assert_eq!(fin.block.header.height, i as u64);
            }
        }
        _ => unreachable!(),
    }

    // Sync still works past the cap: the next batch starts
    // where the capped one stopped.
    attacker
        .net
        .send(
            &node_id,
            &WireMessage::SyncRequest {
                from_height: SYNC_LIMIT as u64,
                limit: u32::MAX,
            },
        )
        .unwrap();
    let next = recv_until(
        &attacker.rx,
        "second SyncResponse batch",
        Duration::from_secs(60),
        |m| matches!(m, WireMessage::SyncResponse { .. }),
    );
    match next {
        WireMessage::SyncResponse { blocks } => {
            assert!(!blocks.is_empty(), "second batch must not be empty");
            assert_eq!(blocks[0].block.header.height, SYNC_LIMIT as u64);
            assert!(blocks.len() <= SYNC_LIMIT);
        }
        _ => unreachable!(),
    }
}

// ---------------------------------------------------------------------
// N2: forged mid-connection Hello cannot poison the peerbook
// ---------------------------------------------------------------------

#[test]
fn regression_n2_forged_hello_cannot_poison_peerbook() {
    let work = work_dir("n2");
    let port = free_port();
    let datadir = init_sole_validator(&work.0, port);
    let node = spawn_node(&work.0, "node0.log", &datadir, None, port);

    // Victim peer B connects legitimately; the node records
    // B_id -> B_addr and persists it.
    let victim = make_peer(0xB0);
    let node_id = dial_retry(&victim, &node.listen_addr);
    let victim_addr = victim.addr.0.clone();
    wait_for(
        "peers.txt to record victim B's real address",
        Duration::from_secs(300),
        || {
            let text = std::fs::read_to_string(datadir.join("peers.txt")).ok()?;
            if text.lines().any(|l| l.trim() == victim_addr) {
                Some(())
            } else {
                None
            }
        },
    );

    // Attacker connects legitimately with its own key.
    let attacker = make_peer(0xE2);
    assert_eq!(dial_retry(&attacker, &node.listen_addr), node_id);
    recv_until(
        &attacker.rx,
        "initial Peers reply listing victim B",
        Duration::from_secs(120),
        |m| match m {
            WireMessage::Peers { addrs } => addrs.iter().any(|a| a.0 == victim_addr),
            _ => false,
        },
    );

    let poison_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    poison_listener.set_nonblocking(true).unwrap();
    let poison_addr = poison_listener.local_addr().unwrap().to_string();
    assert_ne!(poison_addr, victim_addr);
    assert_ne!(poison_addr, attacker.addr.0);

    // The attack: a second Hello claiming B's id at the
    // poison address, garbage key/signature.
    attacker
        .net
        .send(
            &node_id,
            &WireMessage::Hello {
                peer_id: victim.id,
                listen_addr: PeerAddress(poison_addr.clone()),
                public_key: [0u8; 32],
                signature: [0u8; 64],
                protocol_version: PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
            },
        )
        .unwrap();

    // The attacker's connection is dropped (second Hello
    // mid-connection ends it).
    wait_for(
        "attacker connection to be dropped after forged Hello",
        Duration::from_secs(60),
        || {
            if attacker.net.is_connected(&node_id) {
                None
            } else {
                Some(())
            }
        },
    );

    // peers.txt still holds B's real address and never the
    // poison — checked across several maintenance ticks so
    // a delayed write cannot hide.
    let check_until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < check_until {
        let text = std::fs::read_to_string(datadir.join("peers.txt")).unwrap();
        assert!(
            text.lines().any(|l| l.trim() == victim_addr),
            "victim B's address vanished from peers.txt — N2 not fixed:\n{text}"
        );
        assert!(
            !text.lines().any(|l| l.trim() == poison_addr),
            "poison address persisted to peers.txt — N2 not fixed:\n{text}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }

    // A fresh observer's Peers reply advertises B's real
    // address, not the poison.
    let observer = make_peer(0x0B);
    assert_eq!(dial_retry(&observer, &node.listen_addr), node_id);
    recv_until(
        &observer.rx,
        "observer Peers reply listing victim B (not poison)",
        Duration::from_secs(120),
        |m| match m {
            WireMessage::Peers { addrs } => {
                addrs.iter().any(|a| a.0 == victim_addr)
                    && !addrs.iter().any(|a| a.0 == poison_addr)
            }
            _ => false,
        },
    );

    // Consequence check: B disconnects; the node must redial
    // B's real address (maintenance), never the poison.
    victim.net.disconnect(&node_id);
    wait_for(
        "node to redial victim B's real address",
        Duration::from_secs(120),
        || {
            if victim.net.is_connected(&node_id) {
                Some(())
            } else {
                None
            }
        },
    );
    match poison_listener.accept() {
        Ok((_stream, peer)) => {
            panic!("node dialed the poison address from {peer} — N2 not fixed")
        }
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        Err(e) => panic!("poison listener accept: {e}"),
    }
    eprintln!("N2 fixed: forged Hello dropped, peerbook intact, poison never dialed");
}

// ---------------------------------------------------------------------
// R1: datadir lock refuses a second instance; restart works
// ---------------------------------------------------------------------

#[test]
fn regression_r1_second_instance_same_datadir_refused() {
    let work = work_dir("r1");
    let port1 = free_port();
    let datadir = init_sole_validator(&work.0, port1);

    // Second config: same datadir, only the listen port
    // differs — the classic operator mistake.
    let port2 = free_port();
    let cfg2 = work.0.join("config2.toml");
    std::fs::copy(datadir.join("config.toml"), &cfg2).unwrap();
    let cfg = std::fs::read_to_string(&cfg2).unwrap();
    let cfg = cfg.replace(
        &format!("listen_addr = \"127.0.0.1:{port1}\""),
        &format!("listen_addr = \"127.0.0.1:{port2}\""),
    );
    assert!(cfg.contains(&format!("127.0.0.1:{port2}")));
    std::fs::write(&cfg2, cfg).unwrap();

    let mut node1 = spawn_node(&work.0, "node1.log", &datadir, None, port1);
    // Let instance 1 sign votes and finalize a few blocks,
    // so the persisted last-signed vote exists.
    let h1 = wait_height(&datadir, 3);
    assert!(
        datadir.join("last_vote.bin").exists(),
        "node must persist its last-signed vote before broadcast"
    );

    // Instance 2 on the same datadir must fail fast with
    // the lock error, not run.
    let mut node2 = spawn_node(&work.0, "node2.log", &datadir, Some(&cfg2), port2);
    let status = wait_for(
        "second instance to exit with the datadir-lock error",
        Duration::from_secs(120),
        || node2.child.try_wait().unwrap(),
    );
    assert!(!status.success(), "second instance must exit nonzero");
    let log2 = std::fs::read_to_string(work.0.join("node2.log")).unwrap();
    assert!(
        log2.contains("already in use by another sicash-node process"),
        "second instance must name the datadir lock, log was:\n{log2}"
    );
    // Instance 1 is unharmed and keeps finalizing.
    assert!(
        node1.child.try_wait().unwrap().is_none(),
        "instance 1 must still be running"
    );
    let h2 = wait_height(&datadir, h1 + 2);
    eprintln!("R1 fixed: second instance refused; instance 1 continued {h1} -> {h2}");

    // Restart: stop instance 1 (lock released), start again
    // on the same datadir — must come up, load the
    // persisted vote, and keep finalizing (the guard must
    // not brick honest restarts).
    node1.child.kill().unwrap();
    node1.child.wait().unwrap();
    let mut node3 = spawn_node(&work.0, "node3.log", &datadir, None, port1);
    let h3 = wait_height(&datadir, h2 + 2);
    assert!(
        node3.child.try_wait().unwrap().is_none(),
        "restarted instance must be running"
    );
    let log3 = std::fs::read_to_string(work.0.join("node3.log")).unwrap();
    assert!(
        log3.contains("loaded last-signed vote"),
        "restart must load the persisted last-signed vote, log was:\n{log3}"
    );
    eprintln!("R1 fixed: restart after stop works, height {h2} -> {h3}");
    node3.child.kill().unwrap();
    let _ = node3.child.wait();
}

// ---------------------------------------------------------------------
// R7: the agent key must never be the node key
// ---------------------------------------------------------------------

#[test]
fn regression_r7_agent_key_equal_to_node_key_refused() {
    use std::os::unix::fs::PermissionsExt;

    let work = work_dir("r7");
    let port = free_port();
    let datadir = init_sole_validator(&work.0, port);

    // Operator mistake / attack: agent_key replaced by a copy
    // of the validator node_key (mode kept 0600 so the key
    // loader accepts it — the identity check is what must
    // refuse, not the mode check).
    std::fs::copy(datadir.join("node_key"), datadir.join("agent_key")).unwrap();
    std::fs::set_permissions(
        datadir.join("agent_key"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();

    let log = std::fs::File::create(work.0.join("node.log")).unwrap();
    let log_err = log.try_clone().unwrap();
    let mut child = Command::new(bin())
        .arg("run")
        .arg("--datadir")
        .arg(datadir.to_str().unwrap())
        .arg("--agent")
        .arg("--run-secs")
        .arg("120")
        .arg("--rpc-addr")
        .arg(format!("127.0.0.1:{}", free_port()))
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .spawn()
        .expect("failed to spawn node");

    let status = wait_for(
        "node with agent_key == node_key to refuse startup",
        Duration::from_secs(120),
        || child.try_wait().unwrap(),
    );
    assert!(!status.success(), "node must exit nonzero");
    let log = std::fs::read_to_string(work.0.join("node.log")).unwrap();
    assert!(
        log.contains("agent key is the node key"),
        "refusal must name the agent/node key collision, log was:\n{log}"
    );
    eprintln!("R7 fixed: agent_key == node_key refused at startup");
}
