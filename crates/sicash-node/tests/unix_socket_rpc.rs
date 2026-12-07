//! Unix-socket RPC end-to-end (Phase 10, ADR-050): a real
//! node bound to a socket (via `rpc_socket` in the config)
//! serves the CLI over `--rpc-socket`, the socket file is
//! mode 0600 while it runs, and the file is gone after a
//! clean shutdown.
//!
//! The node is its own sole validator (genesis bond), so it
//! finalizes alone and exits quickly on `--until-height` —
//! that clean exit is what the socket-removal assertion
//! needs.

use std::os::unix::fs::PermissionsExt;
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
fn unix_socket_rpc_end_to_end() {
    let work =
        std::env::temp_dir().join(format!("sicash-test-rpc-unix-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();

    let mut child: Option<Child> = None;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        socket_flow(&work, &mut child)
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

fn socket_flow(work: &Path, child_slot: &mut Option<Child>) {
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

    // --- config: ephemeral P2P port + the RPC socket ---------
    let socket_path = d.join("rpc.sock");
    let cfg_path = d.join("config.toml");
    let cfg = std::fs::read_to_string(&cfg_path).unwrap();
    let cfg = cfg.replace(
        "listen_addr = \"127.0.0.1:9333\"",
        &format!("listen_addr = \"127.0.0.1:{}\"", free_port()),
    );
    let cfg = format!("{cfg}rpc_socket = \"{}\"\n", socket_path.display());
    std::fs::write(&cfg_path, cfg).unwrap();

    // --- run: exits cleanly at height 5 ----------------------
    // (High enough that the node is still up when the first
    // status poll lands; low enough to exit in seconds.)
    let log = std::fs::File::create(work.join("node0.log")).unwrap();
    let spawned = Command::new(bin())
        .arg("run")
        .arg("--datadir")
        .arg(d.to_str().unwrap())
        .arg("--until-height")
        .arg("5")
        .arg("--run-secs")
        .arg("60")
        .stdout(Stdio::from(log))
        .stderr(Stdio::null())
        .spawn()
        .expect("failed to spawn node");
    *child_slot = Some(spawned);

    // --- the socket serves the CLI ----------------------------
    let socket = socket_path.to_str().unwrap();
    wait_for(
        "status over the Unix socket",
        Duration::from_secs(30),
        || {
            let (ok, out) = run_cli(&["status", "--rpc-socket", socket]);
            if ok && out.contains("height:") {
                Some(out)
            } else {
                None
            }
        },
    );
    // The socket file is owner-only while the node runs.
    let mode = std::fs::metadata(&socket_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "RPC socket file is not mode 0600");
    // The node reports its height over the socket.
    let (ok, out) = run_cli(&["status", "--rpc-socket", socket]);
    assert!(ok, "status over the socket failed:\n{out}");
    assert!(out.contains("height:"), "status printed no height:\n{out}");
    // `--rpc` and `--rpc-socket` together are refused.
    let (ok, out) = run_cli(&["status", "--rpc", "127.0.0.1:9443", "--rpc-socket", socket]);
    assert!(!ok, "status accepted both --rpc and --rpc-socket");
    assert!(
        out.contains("alternatives"),
        "refusal did not explain the flags are alternatives:\n{out}"
    );

    // --- clean shutdown removes the socket file ---------------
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
    let mut c = child_slot.take().unwrap();
    let exited = wait_for(
        "the node process to exit",
        Duration::from_secs(30),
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
    assert!(
        !socket_path.exists(),
        "RPC socket file was not removed on clean shutdown"
    );

    // --- a restart reclaims the (now absent) path and works ---
    // (Proves the socket path is reusable across restarts.)
    let log = std::fs::File::create(work.join("node0-restart.log")).unwrap();
    let spawned = Command::new(bin())
        .arg("run")
        .arg("--datadir")
        .arg(d.to_str().unwrap())
        .arg("--until-height")
        .arg("10")
        .arg("--run-secs")
        .arg("60")
        .stdout(Stdio::from(log))
        .stderr(Stdio::null())
        .spawn()
        .expect("failed to spawn restarted node");
    *child_slot = Some(spawned);
    wait_for(
        "status over the Unix socket after restart",
        Duration::from_secs(30),
        || {
            let (ok, out) = run_cli(&["status", "--rpc-socket", socket]);
            if ok && out.contains("height:") {
                Some(out)
            } else {
                None
            }
        },
    );
    let mut c = child_slot.take().unwrap();
    let exited = wait_for(
        "the restarted node to exit",
        Duration::from_secs(60),
        || match c.try_wait() {
            Ok(Some(status)) => Some(status),
            _ => None,
        },
    );
    assert!(exited.success(), "restarted node exited nonzero");
    assert!(
        !socket_path.exists(),
        "RPC socket file was not removed after the restart's clean shutdown"
    );
}
