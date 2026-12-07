//! Module-worker end-to-end (Phase 10, ADR-054 item 1): the
//! isolated runner drives the REAL `sicash-node` binary as its
//! worker (the hidden `module-worker` subcommand wired at
//! integration), not a test binary. A known-answer task is
//! verified through the worker; the result must match the
//! in-process registry exactly, for right and wrong evidence.
//!
//! This is the acceptance check for the node-binary wiring: the
//! mechanism tests in `sicash-core` exercise the same code path
//! through a test binary, but only this test proves the
//! production entry point (`sicash-node module-worker`) works.
//!
//! Phase D (Q-19 item 2) adds the second test below: a foreign
//! module — a Python script, code the node never compiled —
//! loaded from an on-disk store and run through the same
//! runner. That is the code-loading story: the store's
//! hash-pinned manifest is what ties the bytes on disk to the
//! reviewed module, and the runner re-verifies the pin before
//! every spawn.

use sicash_core::modules::{builtin_registry, IsolatedRunner};
use sicash_core::{
    vcr::{known_answer_fn, TaskParams, TaskSpec, TaskStatus},
    Address, Hash, TaskRecord, VerifyError,
};

fn known_answer_task(output: &[u8]) -> TaskRecord {
    TaskRecord {
        id: Hash([0xBB; 32]),
        spec: TaskSpec {
            params: TaskParams::KnownAnswer {
                function: known_answer_fn::FIBONACCI,
                // 8-byte big-endian input: n = 10 → fib(10) = 55.
                input: 10u64.to_be_bytes().to_vec(),
                expected_output_hash: Hash::of(output),
            },
        },
        creator: Address([0x01; 32]),
        status: TaskStatus::Open,
        created_epoch: 0,
    }
}

#[test]
fn module_worker_through_the_real_node_binary_matches_in_process() {
    let registry = builtin_registry();
    // The real node binary as the worker (default argv is the
    // hidden `module-worker` subcommand).
    let runner = IsolatedRunner::new().with_worker_exe(env!("CARGO_BIN_EXE_sicash-node").into());
    let task = known_answer_task(b"55");
    // Right evidence: both paths accept.
    assert_eq!(registry.verify(&task, b"55"), Ok(()));
    assert_eq!(
        runner.verify_isolated(registry, &task, b"55"),
        Ok(Ok(())),
        "the real node binary as module-worker must verify right evidence"
    );
    // Wrong evidence: both paths report the same HashMismatch.
    assert_eq!(
        registry.verify(&task, b"54"),
        Err(VerifyError::HashMismatch)
    );
    assert_eq!(
        runner.verify_isolated(registry, &task, b"54"),
        Ok(Err(VerifyError::HashMismatch)),
        "the real node binary as module-worker must reject wrong evidence identically"
    );
}

/// A foreign worker: a Python script that speaks the SICW
/// worker protocol (one frame in, one frame out, ready line on
/// stderr). It verifies a known-answer task whose answer is
/// `b"55"` and nothing else — the point is that the code
/// running is a file in the store, not code compiled into the
/// node binary. (The sandbox probes live in `sicash-core`'s
/// tests; this test proves the store story from the node's
/// own test suite.)
const FOREIGN_WORKER_SCRIPT: &str = r#"#!/usr/bin/python3
import struct, sys

def read_exact(n):
    buf = b""
    while len(buf) < n:
        chunk = sys.stdin.buffer.read(n - len(buf))
        if not chunk:
            raise EOFError("stdin closed")
        buf += chunk
    return buf

def read_frame():
    head = read_exact(9)
    assert head[:4] == b"SICW" and head[4] == 1, "bad frame"
    ln = struct.unpack(">I", head[5:9])[0]
    return read_exact(ln)

def write_frame(payload):
    sys.stdout.buffer.write(b"SICW" + bytes([1]) + struct.pack(">I", len(payload)) + payload)
    sys.stdout.buffer.flush()

def u32(b, off):
    return struct.unpack(">I", b[off:off+4])[0]

sys.stderr.write("SICASH-MODULE-WORKER-READY\n")
sys.stderr.flush()
req = read_frame()
op = req[0]
off = 1
mlen = u32(req, off); off += 4 + mlen
off += 12
tlen = u32(req, off); off += 4 + tlen
elen = u32(req, off); off += 4
evidence = req[off:off+elen]
if op == 0:
    if evidence == b"55":
        write_frame(bytes([0, 0]) + (0).to_bytes(8, "big"))
    else:
        write_frame(bytes([0, 1, 3]) + (0).to_bytes(8, "big"))
else:
    # Solve: report "not found" (this fixture only verifies).
    write_frame(bytes([1, 1]) + (0).to_bytes(8, "big") + (0).to_bytes(8, "big"))
"#;

#[test]
fn foreign_module_from_store_runs_through_runner() {
    let python3 = std::process::Command::new("python3")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !python3 {
        eprintln!("SKIP foreign_module_from_store_runs_through_runner: no python3 on PATH");
        return;
    }
    let dir =
        std::env::temp_dir().join(format!("sicash-node-foreign-store-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let module_dir = dir.join("test").join("py-known-answer").join("1.0.0");
    std::fs::create_dir_all(&module_dir).unwrap();
    let pin =
        sicash_core::hash::to_hex(&sicash_core::hash::sha256(FOREIGN_WORKER_SCRIPT.as_bytes()));
    let manifest = format!(
        "id: test/py-known-answer\n\
         version: 1.0.0\n\
         interface: 1\n\
         kinds: known-answer\n\
         permissions: verify, solve\n\
         max-compute-units: 1000000\n\
         max-memory-bytes: 8388608\n\
         max-evidence-bytes: 64\n\
         timeout-ms: 5000\n\
         verification: hash-commitment\n\
         deprecated: false\n\
         code-sha256: {pin}\n\
         description: Test foreign module (Python worker).\n"
    );
    std::fs::write(module_dir.join("manifest.txt"), manifest).unwrap();
    let worker = module_dir.join("worker");
    std::fs::write(&worker, FOREIGN_WORKER_SCRIPT.as_bytes()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let store = sicash_core::ModuleStore::load(&dir).unwrap();
    assert_eq!(store.len(), 1);
    let registry = builtin_registry();
    let runner = IsolatedRunner::new().with_module_store(store);
    let task = known_answer_task(b"55");
    assert_eq!(
        runner.verify_isolated_as(
            &registry,
            "test/py-known-answer",
            sicash_core::modules::ModuleVersion::new(1, 0, 0),
            &task,
            b"55",
        ),
        Ok(Ok(())),
        "a foreign module from the store must verify right evidence through the runner"
    );
    assert_eq!(
        runner.verify_isolated_as(
            &registry,
            "test/py-known-answer",
            sicash_core::modules::ModuleVersion::new(1, 0, 0),
            &task,
            b"54",
        ),
        Ok(Err(VerifyError::HashMismatch)),
        "a foreign module from the store must reject wrong evidence identically"
    );
    // Default mode is Auto and this VM has user namespaces.
    assert_eq!(
        runner.sandbox_level(),
        Some(sicash_core::SandboxLevel::Full)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
