//! Bond end-to-end (Phase 10, ADR-051): a funded non-validator
//! node bonds through the `bond` CLI, joins the validator set
//! at the next height boundary, and then finalizes blocks
//! without the original proposer.
//!
//! The test drives three real `sicash-node` processes (no
//! `local-testnet.sh` — the parent runs that once at
//! integration; this test uses ephemeral ports so it cannot
//! collide with it):
//!
//! 1. Nodes 0 and 1 are genesis validators (100 stake each);
//!    node 2 is funded but not a validator.
//! 2. `bond --datadir node2 --rpc <node0> --amount 300`
//!    submits the bond to node 0's RPC (a proposer — a bond
//!    sent to a node that never proposes is never included,
//!    ADR-036), signed with node 2's own key.
//! 3. `validator --rpc <node0> --address <node2>` shows
//!    `bonded_stake: 300` once the bond finalizes.
//! 4. Node 0 is killed. Nodes 1 + 2 hold 400/500 stake
//!    (> 2/3), so they must keep finalizing without it —
//!    which proves node 2 is in the active set with voting
//!    power and proposes/finalizes, not merely recorded.
//!
//! The test takes ~30-60 s (localhost finalization is fast,
//! but every wait is a poll with a generous timeout so a
//! loaded machine does not flake it).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The local dev chain id (0x5349434153480001), as a decimal:
/// the value `init` writes by default and the genesis must
/// carry. See docs/testnet/JOIN.md.
const DEV_CHAIN_ID: u64 = 6001401926297059329;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_sicash-node"))
}

/// A free loopback port, found by binding port 0. (A tiny
/// bind-then-use race remains; the test retries the whole run
/// on bind failure only through the assertions below.)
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

/// Parse the `address: <hex>` line of `init` output (the
/// node's own address — not the `agent address:` line).
fn init_address(output: &str) -> String {
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("address:") {
            return rest.trim().to_string();
        }
    }
    panic!("init printed no address line:\n{output}");
}

/// Read `status.json` in a data directory: `(height,
/// state_root)`. Returns `None` until the node writes it.
fn status_of(datadir: &Path) -> Option<(u64, String)> {
    let text = std::fs::read_to_string(datadir.join("status.json")).ok()?;
    let height = parse_json_u64(&text, "height")?;
    let root = parse_json_str(&text, "state_root")?;
    Some((height, root))
}

/// Crude JSON field readers for the flat `status.json` object
/// (`{"height": N, "state_root": "...", ...}`). No JSON crate
/// is available to an integration test (no dev-dependencies
/// may be added), and the file's shape is fixed by
/// `store::write_status`.
fn parse_json_u64(text: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\": ");
    let at = text.find(&needle)? + needle.len();
    let rest = &text[at..];
    let end = rest.find(|c: char| !c.is_ascii_digit())?;
    rest[..end].parse().ok()
}

fn parse_json_str(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\": \"");
    let at = text.find(&needle)? + needle.len();
    let rest = &text[at..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// The `bonded_stake` line of `validator` output.
fn bonded_stake_of(output: &str) -> Option<u128> {
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("bonded_stake:") {
            return rest.trim().parse().ok();
        }
    }
    None
}

/// Wait until `f` returns `Some(v)`, or panic after `timeout`.
/// `what` names the wait in the panic message.
fn wait_for<T>(what: &str, timeout: Duration, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(v) = f() {
            return v;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for {what} after {timeout:?}");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn wait_height(datadir: &Path, target: u64, timeout: Duration) -> (u64, String) {
    wait_for(
        &format!("{} to reach height {target}", datadir.display()),
        timeout,
        || {
            let (h, root) = status_of(datadir)?;
            if h >= target {
                Some((h, root))
            } else {
                None
            }
        },
    )
}

fn kill_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn bond_joins_the_validator_set_and_finalizes() {
    let work = std::env::temp_dir().join(format!("sicash-test-bond-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();

    let mut children: Vec<Child> = Vec::new();
    // The closure runs the test body and always cleans up.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        bond_flow(&work, &mut children)
    }));
    for child in children.iter_mut() {
        kill_child(child);
    }
    let _ = std::fs::remove_dir_all(&work);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

fn bond_flow(work: &Path, children: &mut Vec<Child>) {
    // --- init: three data directories, distinct ports --------
    let mut addrs = Vec::new();
    let mut pubs = Vec::new();
    for i in 0..3 {
        let d = work.join(format!("node{i}"));
        let (ok, out) = run_cli(&["init", "--datadir", d.to_str().unwrap()]);
        assert!(ok, "init node{i} failed:\n{out}");
        addrs.push(init_address(&out));
        let pubkey = std::fs::read_to_string(d.join("node_key.pub")).unwrap();
        pubs.push(pubkey.trim().to_string());
    }

    // --- shared genesis: fund all three, bond 0 and 1 --------
    let genesis = work.join("genesis.txt");
    let mut text = format!("chain_id = {DEV_CHAIN_ID}\n");
    for (i, addr) in addrs.iter().enumerate() {
        text.push_str(&format!("fund {addr} 1000000\n"));
        if i < 2 {
            text.push_str(&format!("validator {} 100\n", pubs[i]));
        }
    }
    std::fs::write(&genesis, text).unwrap();
    for i in 0..3 {
        std::fs::copy(&genesis, work.join(format!("node{i}/genesis.txt"))).unwrap();
    }

    // --- start the nodes on ephemeral ports ------------------
    let ports: Vec<u16> = (0..3).map(|_| free_port()).collect();
    let rpc_ports: Vec<u16> = (0..3).map(|_| free_port()).collect();
    for i in 0..3 {
        let d = work.join(format!("node{i}"));
        // Point this node's listener at its own port.
        let cfg_path = d.join("config.toml");
        let cfg = std::fs::read_to_string(&cfg_path).unwrap();
        let cfg = cfg.replace(
            "listen_addr = \"127.0.0.1:9333\"",
            &format!("listen_addr = \"127.0.0.1:{}\"", ports[i]),
        );
        std::fs::write(&cfg_path, cfg).unwrap();

        let mut cmd = Command::new(bin());
        cmd.arg("run")
            .arg("--datadir")
            .arg(d.to_str().unwrap())
            .arg("--run-secs")
            .arg("300")
            .arg("--rpc-addr")
            .arg(format!("127.0.0.1:{}", rpc_ports[i]))
            .stdout(Stdio::from(
                std::fs::File::create(work.join(format!("node{i}.log"))).unwrap(),
            ))
            .stderr(Stdio::null());
        if i == 1 {
            // Only node 1 mines (Phase 13: mining is ON by
            // default). Simultaneous miners at D≈1 each propose
            // their own block every round — each always prevotes
            // its own first, so no polka ever forms — and the
            // node that mines must survive the kill-node-0 phase
            // below (a --no-mine node cannot propose in PoW mode,
            // so nodes 1+2 would stall without a miner).
        } else {
            cmd.arg("--no-mine");
        }
        if i != 0 {
            cmd.arg("--bootstrap")
                .arg(format!("127.0.0.1:{}", ports[0]));
        }
        let child = cmd.spawn().expect("failed to spawn node");
        children.push(child);
    }

    // --- all three finalize ----------------------------------
    // 180s, not 90s: the three nodes warm their RandomX
    // verifiers concurrently at open() (tens of seconds each on
    // 1.5 shared CPUs), so the first height can take well over
    // a minute under contention; the wait returns as soon as
    // the height is reached, so this costs nothing typically.
    for i in 0..3 {
        wait_height(&work.join(format!("node{i}")), 5, Duration::from_secs(180));
    }

    // --- bond node 2 through node 1's RPC --------------------
    // Node 1 is the miner/proposer; there is no mempool gossip
    // (ADR-036), so the bond must go to the proposing node's
    // RPC. It is signed with node 2's own key.
    let (ok, out) = run_cli(&[
        "bond",
        "--datadir",
        work.join("node2").to_str().unwrap(),
        "--rpc",
        &format!("127.0.0.1:{}", rpc_ports[1]),
        "--amount",
        "300",
    ]);
    assert!(ok, "bond CLI failed:\n{out}");
    assert!(out.contains("tx_hash"), "bond printed no tx_hash:\n{out}");
    assert!(
        out.contains("bonded: 300"),
        "bond printed no amount:\n{out}"
    );

    // --- the validator record appears on-chain ---------------
    let rpc1 = format!("127.0.0.1:{}", rpc_ports[1]);
    wait_for(
        "node2's bonded stake to reach 300",
        Duration::from_secs(60),
        || {
            let (ok, out) = run_cli(&["validator", "--rpc", &rpc1, "--address", &addrs[2]]);
            if !ok {
                return None;
            }
            match bonded_stake_of(&out) {
                Some(300) => Some(()),
                _ => None,
            }
        },
    );

    // --- kill node 0: nodes 1 + 2 must keep finalizing -------
    // Node 1 (100) + node 2 (300) = 400/500 stake, over 2/3:
    // if node 2 were not in the active set, finalization
    // would stall at 100/500.
    kill_child(&mut children[0]);
    let (h1, _) = status_of(&work.join("node1")).unwrap();
    let (h2, _) = status_of(&work.join("node2")).unwrap();
    let target = h1.max(h2) + 5;
    let (h1_after, _) = wait_height(&work.join("node1"), target, Duration::from_secs(90));
    let (h2_after, _) = wait_height(&work.join("node2"), target, Duration::from_secs(90));
    assert!(
        h1_after >= target && h2_after >= target,
        "nodes 1+2 stalled without node 0 (heights {h1_after}, {h2_after}, target {target})"
    );
    // Compare state roots at the SAME height: `wait_height`
    // returns the first poll at or past the target, and the two
    // nodes finalize ~1 block/s, so one can already be a height
    // ahead when the other is read — roots at different heights
    // differ trivially and are not a fork. Wait for a moment
    // when both report the same height; if the roots still
    // differ then, the chains genuinely diverged.
    wait_for(
        "nodes 1 and 2 to report the same height with the same state root",
        Duration::from_secs(60),
        || {
            let (h1, root1) = status_of(&work.join("node1"))?;
            let (h2, root2) = status_of(&work.join("node2"))?;
            if h1 == h2 && root1 == root2 {
                Some(())
            } else {
                None
            }
        },
    );
    // Sanity: node 2's own RPC also reports the bond.
    let rpc2 = format!("127.0.0.1:{}", rpc_ports[2]);
    let (ok, out) = run_cli(&["validator", "--rpc", &rpc2, "--address", &addrs[2]]);
    assert!(ok, "validator query on node 2 failed:\n{out}");
    assert_eq!(bonded_stake_of(&out), Some(300));
}
