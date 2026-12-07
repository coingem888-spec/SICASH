//! Bond on a live single node (Phase 10, ADR-051): the
//! `bond` CLI submits a Bond transaction through the node's
//! own RPC, the node proposes it, it finalizes, and the
//! validator record shows the topped-up stake — all on a
//! real process, with no other node involved.
//!
//! This is the narrower sibling of `bond_end_to_end.rs`:
//! the three-node test proves a bonded validator joins a
//! multi-node set and finalizes without the original
//! proposer, which needs working P2P; this test proves the
//! bond path itself (CLI → RPC → mempool → block →
//! finality → validator set) on one node, and stays green
//! while multi-node transport work is in progress.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The local dev chain id (0x5349434153480001), as a decimal.
const DEV_CHAIN_ID: u64 = 6001401926297059329;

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

fn status_height(datadir: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(datadir.join("status.json")).ok()?;
    let needle = "\"height\": ";
    let at = text.find(needle)? + needle.len();
    let rest = &text[at..];
    let end = rest.find(|c: char| !c.is_ascii_digit())?;
    rest[..end].parse().ok()
}

fn bonded_stake_of(output: &str) -> Option<u128> {
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("bonded_stake:") {
            return rest.trim().parse().ok();
        }
    }
    None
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
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn bond_finalizes_on_a_single_node() {
    let work = std::env::temp_dir().join(format!("sicash-test-bond-single-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();

    let mut child: Option<Child> = None;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        bond_flow(&work, &mut child)
    }));
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
    let _ = std::fs::remove_dir_all(&work);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

fn bond_flow(work: &Path, child_slot: &mut Option<Child>) {
    // --- init + genesis: this node is its own validator ------
    let d = work.join("node0");
    let (ok, out) = run_cli(&["init", "--datadir", d.to_str().unwrap()]);
    assert!(ok, "init failed:\n{out}");
    let addr = init_address(&out);
    let pubkey = std::fs::read_to_string(d.join("node_key.pub")).unwrap();
    let pubkey = pubkey.trim();
    std::fs::write(
        work.join("genesis.txt"),
        format!("chain_id = {DEV_CHAIN_ID}\nfund {addr} 1000000\nvalidator {pubkey} 100\n"),
    )
    .unwrap();
    std::fs::copy(work.join("genesis.txt"), d.join("genesis.txt")).unwrap();
    let cfg_path = d.join("config.toml");
    let cfg = std::fs::read_to_string(&cfg_path).unwrap();
    let cfg = cfg.replace(
        "listen_addr = \"127.0.0.1:9333\"",
        &format!("listen_addr = \"127.0.0.1:{}\"", free_port()),
    );
    std::fs::write(&cfg_path, cfg).unwrap();

    // --- run: sole validator, exits cleanly at height 30 -----
    let rpc = format!("127.0.0.1:{}", free_port());
    let log = std::fs::File::create(work.join("node0.log")).unwrap();
    let spawned = Command::new(bin())
        .arg("run")
        .arg("--datadir")
        .arg(d.to_str().unwrap())
        .arg("--until-height")
        .arg("30")
        .arg("--run-secs")
        .arg("120")
        .arg("--rpc-addr")
        .arg(&rpc)
        .stdout(Stdio::from(log))
        .stderr(Stdio::null())
        .spawn()
        .expect("failed to spawn node");
    *child_slot = Some(spawned);

    // The node finalizes alone.
    wait_for(
        "the node to reach height 5",
        Duration::from_secs(60),
        || {
            let h = status_height(&d)?;
            if h >= 5 {
                Some(h)
            } else {
                None
            }
        },
    );

    // --- bond 50 through its own RPC --------------------------
    let (ok, out) = run_cli(&[
        "bond",
        "--datadir",
        d.to_str().unwrap(),
        "--rpc",
        &rpc,
        "--amount",
        "50",
    ]);
    assert!(ok, "bond CLI failed:\n{out}");
    assert!(out.contains("tx_hash"), "bond printed no tx_hash:\n{out}");

    // --- the record shows 100 (genesis) + 50 ------------------
    // The single node also earns the PoW block reward (5/block,
    // ADR-089), so its bonded stake grows 5 per finalized block:
    // the bond has landed once bonded - 5*height == 150. (The
    // two reads can straddle a block boundary, so accept >= 150:
    // before landing the value is at most 105.)
    wait_for("bonded stake to reach 150", Duration::from_secs(60), || {
        let (ok, out) = run_cli(&["validator", "--rpc", &rpc, "--address", &addr]);
        if !ok {
            return None;
        }
        let bonded = bonded_stake_of(&out)?;
        let h = status_height(&d)? as u128;
        if bonded >= 150 + 5 * h {
            Some(())
        } else {
            None
        }
    });

    // --- finalization continues with the new stake ------------
    wait_for(
        "the node to reach height 15",
        Duration::from_secs(60),
        || {
            let h = status_height(&d)?;
            if h >= 15 {
                Some(h)
            } else {
                None
            }
        },
    );

    // --- clean shutdown ----------------------------------------
    let mut c = child_slot.take().unwrap();
    let exited = wait_for(
        "the node process to exit",
        Duration::from_secs(120),
        || match c.try_wait() {
            Ok(Some(status)) => Some(status),
            _ => None,
        },
    );
    assert!(
        exited.success(),
        "node exited nonzero (see {})",
        work.join("node0.log").display()
    );
}
