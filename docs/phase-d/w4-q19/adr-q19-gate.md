# ADR-099 — Q-19 gate items (2) code loading and (3) filesystem sandbox (Phase D, worker W4)

- **Status:** implemented and tested (2026-12-01, worker W4). Items (2)
  and (3) are closed **as mechanisms**. The gate itself is **NOT fully
  met** — see the verdict at the end. This file is the W4 record; the
  coordinator integrates it into DECISIONS.md / OPEN_QUESTIONS.md.
  Third-party modules stay **NOT accepted** until the gate is fully met
  (ADR-054).
- **Scope:** `crates/sicash-core` (`sandbox.rs` new, `module_store.rs`
  new, `modules.rs`, `lib.rs`), `crates/sicash-modules` (three
  one-line manifest fixes), `crates/sicash-node/tests/
  module_worker_end_to_end.rs` (one new test). No commit, no push. No
  change to `main.rs` CLI dispatch and none to `agent.rs` (outside this
  worker's area — see the open integration step below). No new
  dependency: `Cargo.lock` and every `Cargo.toml` are untouched
  (verified by `git status`).
- **Context:** ADR-054 closed the *execution* half of Q-19 (one worker
  process per foreign-module call, stdio IPC, parent-side timeout +
  RSS kill) and left three gate items. Item (1) (node-binary wiring)
  is DONE. What remained: (2) the runner executes code but does not
  load it — a foreign module's code still had to be compiled into the
  binary; (3) the worker runs as the same uid and can read any file
  that uid can read if it guesses the path.

## (2) Code loading / distribution: the on-disk module store

- **Decision:** a foreign module is a **hash-pinned worker executable
  in an on-disk store**, not code compiled into the node binary.
  - **Layout.** A store is a directory tree
    `<dir>/<namespace>/<name>/<version>/` holding `manifest.txt` (the
    module's `ModuleManifest` in canonical text form) and `worker`
    (the module's executable — any language, any build — that speaks
    the existing SICW worker protocol on stdio: one frame in, one
    frame out, plus the `SICASH-MODULE-WORKER-READY` line on stderr).
    The directory names are the index and must match the manifest's
    id and version; a mismatch fails the load.
  - **Pin.** The manifest gains one optional line, `code-sha256:
    <64 hex chars>` (`ModuleManifest.code_sha256: Option<[u8; 32]>`;
    `None` for builtin modules, which have no on-disk code to pin).
    The store refuses a manifest without a pin. The pin is verified
    at load time **and** re-verified by the runner at spawn time: the
    runner reads the worker file once, checks its SHA-256, and under
    Full sandboxing copies exactly those bytes into the sandbox
    scratch dir and executes the copy — there is no window where a
    file swapped after load runs unchecked. (Under Standard/Minimal
    the verified bytes are checked and the store path is spawned
    directly; the residual TOCTOU window there is recorded below.)
  - **Runner.** `IsolatedRunner::with_module_store(store)` attaches a
    store. Resolution is registry-first, always: an exact
    (id, version) is looked up in the registry, then the store; a
    by-kind lookup consults the store only when no registered module
    serves the kind (and the solver rule — latest non-deprecated with
    the `solve` permission — is mirrored for the store, so a store
    module can never shadow a builtin). A store hit spawns the
    store's executable with **no argv** — the executable IS the
    module — instead of re-executing the node binary with
    `module-worker`.
  - **Distribution (the story).** The store is deliberately dumb: the
    operator places a reviewed package (manifest + worker) into the
    directory, having checked the manifest against the review that
    approved it (an ADR, like any other module promotion). The pin is
    what ties the bytes on disk to the reviewed manifest: anyone who
    rewrites the worker without updating the manifest gets a hash
    mismatch, not a running module. There is no network fetch, no
    signature scheme, and no auto-update in this phase — those are
    process questions for the promotion rule (ADR-037), not code this
    store needs. A store module is never consensus-visible: consensus
    still runs only the builtin registry, and a module becomes
    consensus-visible only by code change + ADR + review (ADR-037
    unchanged).
  - **Fail-closed loading.** `ModuleStore::load` fails the whole load
    on any declared module that fails verification (bad manifest,
    missing pin, missing or non-executable worker, hash mismatch,
    layout mismatch). A version directory without a manifest is
    ignored, not an error (staging in progress). A missing store
    directory is an empty store, not an error. Worker files are
    capped at 64 MiB when read.
- **Alternatives considered:**
  - *Wasm runtime — NOT reintroduced.* ADR-054 rejected Wasm for this
    phase (dependency tree + build weight + new audit surface, against
    ADR-005), and the rejection still holds: the store answers the
    loading question without a runtime, and the process boundary
    already meets the execution need. Nothing found in this work
    changes that judgement. If a future loading story needs code that
    arrives over the wire, Wasm becomes the natural vehicle then —
    this ADR does not foreclose that.
  - *Dynamic loading (dlopen) — rejected again.* Same audit-surface
    and ABI problem as in ADR-054, with weaker isolation (loaded code
    shares the node's address space, so a spinning module is back to
    the ADR-038 problem).
  - *Pin in a sidecar file instead of the manifest — rejected.* One
    document that pins the code is easier to review and to publish
    alongside an ADR than two files that must agree.
  - *Signature scheme for store packages — deferred.* A signature
    answers "who approved this", which is currently answered by the
    operator placing the file after review. Signatures add a key
    distribution problem the project does not have yet; revisit if
    stores are ever fetched over a network.
- **Tests** (`cargo test -p sicash-core --release --lib`,
  `cargo test -p sicash-modules --release`,
  `cargo test -p sicash-node --release --test module_worker_end_to_end`;
  all release-only, as instructed):
  - Store unit tests (8): missing dir is an empty store; load
    verifies the pin and resolves; hash mismatch / missing pin /
    layout mismatch rejected; a directory without a manifest ignored;
    by-kind prefers the latest non-deprecated version; pin parsing
    rejects bad values.
  - `manifest_code_sha256_roundtrip`: the pin round-trips through
    `to_text`/`parse`; bad pins rejected.
  - `foreign_module_verify_through_store`: a **Python** worker (code
    the node never compiled) in a store verifies right evidence and
    rejects wrong evidence (`HashMismatch`) identically through the
    runner, under the default Auto sandbox — and the runner reports
    `sandbox_level() == Full`.
  - `foreign_module_by_kind_when_no_builtin_serves_it`: by-kind
    discovery reaches the store when no builtin serves the kind, and
    the builtin still wins when it does.
  - Node end-to-end `foreign_module_from_store_runs_through_runner`:
    the same story driven from the node's own test suite (2/2 in that
    file, including the original item-1 test, which still passes).
  - The foreign worker is Python because the SICW protocol is
    language-agnostic by design: the script parses only the
    length-prefixed fields it needs (skipping the task bytes) and
    answers with canned frames. The tests skip gracefully (with a
    note) on a machine without `python3` on PATH.
- **What (2) does NOT cover (recorded, not hidden):**
  - The node does not yet *load* a store: no node code constructs a
    `ModuleStore` from `<datadir>/modules/` or hands it to the agent
    loop's runner — see the open integration step in the verdict.
    Until that lands, a foreign module runs through the runner only
    in tests / library use, not on a live node.
  - Under Standard/Minimal sandboxing the runner verifies the bytes
    and then spawns the store path directly, so a file swapped in
    the instant between verification and exec would run unchecked.
    Full sandboxing closes this (the verified bytes are copied and
    the copy is executed).
  - The review gate is a process, not code: the pin ties bytes to a
    reviewed manifest; it does not review them.

## (3) Filesystem sandbox: the strongest std-only sandbox available

- **Decision:** three levels, attempted in order, with the achieved
  level recorded on the runner (`IsolatedRunner::sandbox_level()`).
  The default mode is `Auto`: try Full on every call and fall back
  to Standard for that call when the kernel refuses the setup. The
  fallback is never silent — the level is stored on the runner and
  the node is expected to log it at startup. `RequireFull` fails a
  call loudly instead of falling back; `Standard` and `Disabled`
  select a level directly.
  - **Full** (Linux, unprivileged user namespaces available —
    verified present on this VM): in `pre_exec` the child enters a
    new user namespace (the node's uid mapped to 0 inside), a new
    mount namespace and a new network namespace, then is chrooted
    into a fresh per-call scratch directory (mode 0700, removed when
    the call ends) containing only the worker executable and
    **read-only** bind mounts of `/lib`, `/lib64`, `/usr/lib`,
    `/usr/bin`, `/etc/ld.so.cache`. Inside there is no `/proc`, no
    host file, and no network (the new net namespace has no
    interface up). On top: `RLIMIT_FSIZE = 0` (the worker cannot
    create a file anywhere), `RLIMIT_NOFILE = 64`, `RLIMIT_CORE = 0`,
    `RLIMIT_AS = 2 GiB` (measured `VmSize` of the node binary and of
    a Python worker is ~15 MiB each — the cap is a backstop against
    address-space exhaustion, not the metering mechanism; the
    parent's RSS polling is), an `RLIMIT_CPU` backstop scaled from
    the call timeout (`max(30s, 8 × timeout)`, hard = soft + 5s —
    the parent's wall-clock kill is the real enforcement),
    `no_new_privs`, a seccomp filter (below), and closing every fd
    ≥ 3. The worker executable reaches the chroot by bind-mount (the
    node's own binary / test binary — no copy, no TOCTOU question)
    or by copy-after-hash-verify (external store workers).
  - **Standard** (no user namespaces, or Full refused): no
    namespace/chroot, but the worker still runs in a fresh empty
    per-call working directory (no relative path reaches the node),
    with the same rlimits, seccomp filter, `no_new_privs`, and fd
    closing. It **can** still read host files by absolute path —
    that is the documented difference from Full, and the reason Full
    is attempted first.
  - **Minimal**: the ADR-054 behaviour (cleared environment, cwd
    `/`) with no sandboxing. Used only when the operator disables
    the sandbox, or on a non-Linux system.
  - **Seccomp filter** (x86_64 syscall numbers; on any other arch
    the arch check returns ALLOW, i.e. no filtering there): refuses
    with EPERM the syscalls that would let the worker reach the
    parent (same uid) — `kill`, `tkill`, `tgkill`,
    `pidfd_send_signal`, `ptrace`, `process_vm_readv`,
    `process_vm_writev`, `pidfd_getfd`. Everything else is allowed.
    It is installed after `no_new_privs`. Full requires all layers:
    if any setup step fails, the spawn fails and Auto falls back to
    Standard (the filter is not silently skipped inside Full).
  - **Implementation notes.** The child-side setup runs in `pre_exec`
    (between fork and exec), where the allocator may be inconsistent
    (another thread could have held its lock at fork). It therefore
    uses only raw syscalls with stack buffers — no allocation, no
    `std::fs`, no panicking indexing; all paths are fixed-size byte
    arrays built by the parent. The `open` libc symbol is declared
    variadic with `#[link_name]` (rustc rejects a non-variadic
    `open` declaration). The sandbox base defaults to the system
    temp dir and is overridable (`with_sandbox_dir`); a `noexec`
    mount there makes Full fail and Auto fall back to Standard.
    The prototype was validated in the shell first (`unshare -Urm`
    + bind mounts + chroot + seccomp via ctypes) before any Rust was
    written, including the finding that the seccomp filter's
    arch-check jump must skip the ALLOW on match (an inverted jump
    silently allowed everything — caught by the prototype, not by
    the suite).
- **Tests** (same commands as above; the foreign worker's solve path
  reports its probes as budget-spent bits — bit 0 host-file read,
  bit 1 network, bit 2 `kill`, bit 3 file creation — so the tests
  assert what the sandbox actually stopped):
  - `sandbox_full_blocks_host_read_network_kill_and_write`
    (`RequireFull`): mask == 0 — every probe failed; the sentinel
    file is byte-identical afterwards and no probe file was created.
  - `sandbox_standard_blocks_kill_and_write_but_not_host_read`:
    mask & 0b1101 == 0b0001 — the host read **succeeds** (proving
    the level distinction is real, not assumed) while `kill` and
    file creation fail; the network bit is not asserted (Standard
    shares the host network, so it depends on the machine).
  - `sandbox_minimal_blocks_nothing`: mask & 0b1101 == 0b1101 —
    read, kill, and write all succeed, proving the probes detect an
    absent sandbox.
  - Sandbox unit tests (4): uid/gid map formatting, path-join
    overflow, scratch-dir create/remove, CPU-limit formula.
  - The pre-existing isolated suites are the regression net for the
    sandbox default: every existing isolated test in `sicash-core`
    (timeout kill, memory kill, panic, unknown module, malformed
    frames) and in `sicash-modules` now runs under Auto (Full on
    this VM) and still passes — see the results below.
- **What (3) does NOT cover (recorded honestly):**
  - **Fork bombs.** Each child gets its own `RLIMIT_CPU`; the
    aggregate CPU of a forking worker is not capped.
    `RLIMIT_NPROC` is deliberately NOT set: it counts per uid and
    would break the node's own forks.
  - **Orphaned children.** `pdeathsig` does not survive `exec`, so
    it cannot be set from `pre_exec`; if the node dies mid-call, a
    worker (and its children) can outlive it. The parent's
    wall-clock/RSS enforcement dies with the parent.
  - **Kernel bugs in user namespaces** would be a sandbox escape;
    user namespaces are a large, historically buggy attack surface.
    Standard mode does not depend on them.
  - **Seccomp is x86_64-only** (other arches get no filtering) and
    covers the eight listed syscalls: a worker could still, e.g.,
    `perf_event_open` or exploit a same-uid signal path outside the
    list. The list is the direct parent-reach set, not every
    conceivable channel.
  - **Full needs the worker to run on system libraries only**
    (`/lib`, `/lib64`, `/usr/lib`, `/usr/bin`): a worker needing
    libraries elsewhere fails loudly in Full (and works in
    Standard). No `/dev` is provided (neither the node binary nor a
    Python worker needs it here); a future worker that does needs
    an explicit allowance.
  - **Same-uid kill of the parent is blocked by seccomp, not by
    uid separation**: an unprivileged node cannot spawn a worker as
    a different uid (that needs privilege the node does not have),
    so uid separation is not available in this deployment shape.

## Verdict on the Q-19 gate

- **Item (1)** node-binary wiring: DONE (before this task).
- **Item (2)** code loading: CLOSED as a mechanism (store + pin +
  runner + tests above).
- **Item (3)** filesystem sandbox: CLOSED as a mechanism (Full
  achieved and tested adversarially on this VM; Standard/Minimal
  behaviour pinned by tests).
- **The gate is NOT fully met.** The remaining gap is a node
  integration step, not a mechanism gap: the node does not yet load
  `<datadir>/modules/` at startup or hand the store to the agent
  loop's runner, and the agent loop currently solves in-process from
  `builtin_registry()` — it does not use `IsolatedRunner` at all.
  That wiring touches `main.rs` (`run`) and `agent.rs`, both outside
  this worker's area, and switching the agent loop to isolated
  solving changes its timing behaviour, so it is a deliberate
  integration task, not a drive-by edit. Until it lands, a foreign
  module runs through the runner only in tests / library use, not
  on a live node — and **third-party modules stay NOT accepted**
  (the Phase 9 position stands, per ADR-054). The ADR-037 promotion
  rule (consensus visibility only by code change + ADR + review) is
  unchanged throughout.

## Test results (final, release-only)

- `cargo test -p sicash-core --release --lib`: **262 passed, 1
  failed** — the failure is `state::tests::
  state_encode_roundtrip_with_transition_fields` (`transition_height
  None` encodes as 43200, expected `u64::MAX`), in `state.rs`,
  which this worker did not touch: another Phase D worker is
  editing `state.rs` concurrently (its uncommitted diff grew
  during this task). Not a regression from this work — nothing in
  this change touches state encoding. The coordinator should
  re-run it once that worker's change settles.
- `cargo test -p sicash-modules --release`: **20 passed, 0 failed**.
- `cargo test -p sicash-node --release --test
  module_worker_end_to_end`: **2 passed, 0 failed** (original
  item-1 test + new foreign-module test).
- New tests in this change: 4 sandbox unit + 8 store unit + 1
  manifest pin + 5 foreign/sandbox integration = 18, all passing.
- `cargo check --workspace --release`: clean (2 pre-existing
  warnings in files this worker did not touch:
  `sicash-networking/src/tls.rs` dead function,
  `sicash-node/src/rpc.rs` unnecessary `mut`). `rustfmt --check`
  clean on all files this worker touched (run per-file; the
  workspace-wide `cargo fmt --check` shows diffs in other workers'
  in-progress files, which were left alone).
- Full workspace suite NOT run (per task instructions: targeted
  release tests only). The live chain was not touched.

## Files changed (uncommitted, no push)

- `crates/sicash-core/src/sandbox.rs` — new (944 lines): levels,
  modes, scratch dirs, `pre_exec` setup (namespaces, chroot,
  rlimits, seccomp, fd closing), raw syscalls.
- `crates/sicash-core/src/module_store.rs` — new (581 lines):
  store load/verify/resolve, `StoreError`, pin parsing.
- `crates/sicash-core/src/modules.rs` — `ModuleManifest.code_sha256`
  (optional pin, text round-trip), `IsolatedRunner` gains
  `with_module_store` / `with_sandbox_mode` / `with_sandbox_dir` /
  `sandbox_level`, registry-first resolution incl. store, `run`
  split into plan/spawn/drive with the Auto→Standard fallback,
  new tests.
- `crates/sicash-core/src/lib.rs` — `pub mod module_store;`,
  `pub mod sandbox;`, re-exports (`ModuleStore`, `StoreEntry`,
  `StoreError`, `SandboxLevel`, `SandboxMode`, `IsolatedRunner`,
  `IsolatedError`).
- `crates/sicash-modules/src/{ai_inference,benchmark,storage}.rs` —
  one line each: `code_sha256: None` on the compiled-in manifest
  literals (required by the new struct field; found because the
  earlier `cargo test -p sicash-modules` failed to compile).
- `crates/sicash-node/tests/module_worker_end_to_end.rs` — new test
  `foreign_module_from_store_runs_through_runner` (+ header note).
- `Cargo.lock`, every `Cargo.toml`: untouched (no new dependency).
- NOT edited, as instructed: `DECISIONS.md`, `OPEN_QUESTIONS.md`,
  `ROADMAP.md`, `PROTOCOL_SPEC.md`. No edit to `main.rs` CLI
  dispatch (none was needed).

## Still open (for the coordinator / a follow-up worker)

1. Node integration for item (2): load `<datadir>/modules/` at
   `sicash-node run` startup, hand the store to the runner, and
   decide how the agent loop uses isolated solving (it currently
   solves in-process from `builtin_registry()`). This is the step
   that turns the mechanism into third-party modules actually
   running on a node.
2. Re-run the full `sicash-core` suite once the concurrent
   `state.rs` work settles (the one failure above is theirs).
3. The review-gate process for store packages (who reviews, how a
   manifest is published alongside an ADR, whether a signature
   scheme is ever wanted) — process, not code.
4. A per-module sandbox override if a future worker ever needs
   libraries outside the Full chroot's bind list.
