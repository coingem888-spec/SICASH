//! Sample modules for the Phase 7 module framework
//! (ADR-039; master plan §4 Phase 7).
//!
//! These are the plan's sample modules — a benchmark-task
//! module, a storage-service module, and an AI-inference
//! adapter — implemented as real [`ModuleAdapter`]s with
//! manifests, registered in a node-local [`sample_registry`].
//! They demonstrate the framework end to end: a module is
//! discovered by kind, solves a task under a sandbox budget,
//! and its verification rule is the same hash-commitment rule
//! the builtin adapters enforce on chain, so the offline check
//! and the on-chain check agree.
//!
//! Honest limits (stated, not hidden):
//!
//! - The benchmark workloads are a fixed table of tiny
//!   deterministic computations (sum of squares), not a
//!   general benchmark harness. A workload id outside the
//!   table is unsolvable by this module.
//! - The storage module's store is in-memory and
//!   module-private: it holds only data explicitly `put` into
//!   it. It is a retrieval service for small data, not a
//!   distributed store — the protocol's storage proofs for
//!   large data do not exist yet (B4).
//! - The AI-inference adapter is a deterministic stub, not a
//!   model: its "inference" is `SHA-256(model_hash ||
//!   prompt_hash || seed)`. It demonstrates the adapter shape
//!   for pre-committed inference (ADR-020); it proves nothing
//!   about real model execution, and no real model runs here.

pub mod ai_inference;
pub mod benchmark;
pub mod storage;

use std::sync::Arc;

use sicash_core::{ModuleAdapter, ModuleRegistry};

pub use ai_inference::AiInferenceAdapterModule;
pub use benchmark::{BenchmarkTaskModule, BenchmarkWorkload};
pub use storage::StorageServiceModule;

/// A node-local registry holding the three sample modules.
/// For discovery and solving only: the consensus path uses
/// the builtin registry (`sicash_core::builtin_registry`),
/// never this one (ADR-038).
pub fn sample_registry() -> ModuleRegistry {
    let mut registry = ModuleRegistry::new();
    for adapter in [
        Arc::new(BenchmarkTaskModule::new()) as Arc<dyn ModuleAdapter>,
        Arc::new(StorageServiceModule::new()),
        Arc::new(AiInferenceAdapterModule::new()),
    ] {
        registry
            .register(adapter)
            .expect("sample modules must register");
    }
    registry
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use sicash_core::{
        Address, Amount, ClaimStatus, Genesis, Hash, ModuleManifest, ModuleVersion,
        SignedTransaction, State, TaskKind, TaskParams, TaskRecord, TaskSpec, Transaction, TxBody,
        VcrOp, DEV_CHAIN_ID,
    };

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn addr_of(k: &SigningKey) -> Address {
        Address::from_pubkey(k.verifying_key().as_bytes())
    }

    /// A funded state with creator/solver/verifier accounts.
    fn vcr_state() -> (State, SigningKey, SigningKey, SigningKey) {
        let creator = key(0x11);
        let solver = key(0x22);
        let verifier = key(0x33);
        let mut genesis = Genesis::empty(DEV_CHAIN_ID);
        for k in [&creator, &solver, &verifier] {
            genesis
                .initial_balances
                .insert(addr_of(k), Amount(1_000_000));
        }
        (genesis.into_state(), creator, solver, verifier)
    }

    fn vcr_tx(sender: Address, nonce: u64, op: VcrOp, signer: &SigningKey) -> SignedTransaction {
        let tx = Transaction {
            sender,
            nonce,
            memo: Vec::new(),
            body: TxBody::Vcr(op),
        };
        SignedTransaction::sign(DEV_CHAIN_ID, tx, signer)
    }

    #[test]
    fn sample_registry_holds_three_modules() {
        let registry = sample_registry();
        assert_eq!(registry.len(), 3);
        for (id, kind) in [
            ("sicash/benchmark-task", TaskKind::Benchmark),
            ("sicash/storage-service", TaskKind::StorageRetrieve),
            ("sicash/ai-inference-adapter", TaskKind::AiInference),
        ] {
            let entry = registry.latest(id).unwrap();
            assert_eq!(entry.manifest().version, ModuleVersion::new(1, 0, 0));
            assert!(entry.manifest().kinds.contains(&kind));
            assert!(registry.find_for_kind(kind).is_some());
            assert!(registry.find_solver(kind).is_some());
            // Every sample manifest validates and round-trips.
            entry.manifest().validate().unwrap();
            let parsed = ModuleManifest::parse(&entry.manifest().to_text()).unwrap();
            assert_eq!(&parsed, entry.manifest());
        }
        // No sample serves hash-puzzle: the samples do not
        // shadow the builtin puzzle adapter.
        assert!(registry.find_for_kind(TaskKind::HashPuzzle).is_none());
    }

    #[test]
    fn sample_registry_deprecate_skips_solver_keeps_verifier() {
        let mut registry = sample_registry();
        registry
            .deprecate("sicash/storage-service", ModuleVersion::new(1, 0, 0))
            .unwrap();
        assert!(registry.find_solver(TaskKind::StorageRetrieve).is_none());
        assert!(registry.find_for_kind(TaskKind::StorageRetrieve).is_some());
        // The other samples are unaffected.
        assert!(registry.find_solver(TaskKind::Benchmark).is_some());
    }

    /// End-to-end VCR verification through a module: a
    /// benchmark task is created on chain, solved by the
    /// benchmark module, claimed, and verified — the solver
    /// earns exactly 1 point and the task closes.
    #[test]
    fn benchmark_module_verifies_end_to_end_through_vcr() {
        let (mut state, creator, solver, verifier) = vcr_state();
        let creator_addr = addr_of(&creator);
        let solver_addr = addr_of(&solver);
        let verifier_addr = addr_of(&verifier);
        let registry = sample_registry();

        // The benchmark workload: id 1 = sum of squares 1..=100.
        let workload = BenchmarkWorkload::for_id(1).unwrap();
        let spec = TaskSpec {
            params: TaskParams::Benchmark {
                benchmark_id: 1,
                workload_hash: Hash::of(workload.name.as_bytes()),
                expected_score_hash: Hash::of(&workload.run()),
            },
        };
        let task_id = TaskRecord::derive_id(&creator_addr, 0, &spec);

        // Create the task on chain.
        let create = vcr_tx(creator_addr, 0, VcrOp::TaskCreate { spec }, &creator);
        state
            .apply_signed_transaction(&create, DEV_CHAIN_ID)
            .unwrap();
        assert!(state.tasks.contains_key(&task_id));

        // Solve it through the registered module.
        let task = state.tasks.get(&task_id).unwrap().clone();
        let mut budget = sicash_core::Budget::new(10_000);
        let evidence = match registry.solve(&task, 0, &mut budget) {
            sicash_core::SolveOutcome::Solved { evidence, .. } => evidence,
            other => panic!("expected Solved, got {other:?}"),
        };
        assert_eq!(evidence, workload.run());

        // The module's own offline verification agrees with
        // the on-chain rule.
        assert!(registry.verify(&task, &evidence).is_ok());

        // Submit the claim and verify it on chain.
        let claim_id = sicash_core::ClaimRecord::derive_id(&task_id, &solver_addr, &evidence);
        let submit = vcr_tx(
            solver_addr,
            0,
            VcrOp::ClaimSubmit {
                task_id,
                evidence: evidence.clone(),
            },
            &solver,
        );
        state
            .apply_signed_transaction(&submit, DEV_CHAIN_ID)
            .unwrap();
        let verify = vcr_tx(verifier_addr, 0, VcrOp::ClaimVerify { claim_id }, &verifier);
        state
            .apply_signed_transaction(&verify, DEV_CHAIN_ID)
            .unwrap();

        let claim = state.claims.get(&claim_id).unwrap();
        assert_eq!(claim.status, ClaimStatus::Verified);
        assert_eq!(claim.points_awarded, 1);
        assert_eq!(state.points(&solver_addr), 1);
        assert_eq!(
            state.tasks.get(&task_id).unwrap().status,
            sicash_core::TaskStatus::Closed
        );
    }

    /// End-to-end VCR verification through the storage
    /// module: data is `put` into the module's private store,
    /// a retrieval task is created on chain, the module
    /// retrieves the bytes, and the claim verifies.
    #[test]
    fn storage_module_verifies_end_to_end_through_vcr() {
        let (mut state, creator, solver, verifier) = vcr_state();
        let creator_addr = addr_of(&creator);
        let solver_addr = addr_of(&solver);
        let verifier_addr = addr_of(&verifier);
        // Build the registry by hand so the test holds a
        // handle to the storage module itself (its store is
        // module-private; the test is the operator putting
        // data into it).
        let storage = Arc::new(StorageServiceModule::new());
        let mut registry = sicash_core::ModuleRegistry::new();
        registry
            .register(storage.clone() as Arc<dyn sicash_core::ModuleAdapter>)
            .unwrap();
        registry
            .register(Arc::new(BenchmarkTaskModule::new()))
            .unwrap();
        registry
            .register(Arc::new(AiInferenceAdapterModule::new()))
            .unwrap();

        // The module's private store: only data explicitly put
        // here is retrievable.
        let data = b"stored-bytes-for-retrieval".to_vec();
        let data_hash = storage.put(data.clone());

        let spec = TaskSpec {
            params: TaskParams::StorageRetrieve {
                data_hash,
                size: data.len() as u64,
            },
        };
        let task_id = TaskRecord::derive_id(&creator_addr, 0, &spec);
        let create = vcr_tx(creator_addr, 0, VcrOp::TaskCreate { spec }, &creator);
        state
            .apply_signed_transaction(&create, DEV_CHAIN_ID)
            .unwrap();

        let task = state.tasks.get(&task_id).unwrap().clone();
        let mut budget = sicash_core::Budget::new(10_000);
        let evidence = match registry.solve(&task, 0, &mut budget) {
            sicash_core::SolveOutcome::Solved { evidence, .. } => evidence,
            other => panic!("expected Solved, got {other:?}"),
        };
        assert_eq!(evidence, data);
        assert!(registry.verify(&task, &evidence).is_ok());

        let claim_id = sicash_core::ClaimRecord::derive_id(&task_id, &solver_addr, &evidence);
        let submit = vcr_tx(
            solver_addr,
            0,
            VcrOp::ClaimSubmit {
                task_id,
                evidence: evidence.clone(),
            },
            &solver,
        );
        state
            .apply_signed_transaction(&submit, DEV_CHAIN_ID)
            .unwrap();
        let verify = vcr_tx(verifier_addr, 0, VcrOp::ClaimVerify { claim_id }, &verifier);
        state
            .apply_signed_transaction(&verify, DEV_CHAIN_ID)
            .unwrap();
        assert_eq!(state.points(&solver_addr), 1);
    }

    /// T17 — module isolation: a failing module cannot corrupt
    /// core state. A module that panics and a module that
    /// burns its budget are run against a task record held in
    /// the state; the state is byte-identical afterwards (the
    /// modules only ever received the task and the evidence).
    #[test]
    fn failing_modules_cannot_corrupt_core_state() {
        use sicash_core::{Budget, ModuleAdapter, ModuleManifest, VerifyError};
        use std::sync::Arc;

        let (mut state, creator, _, _) = vcr_state();
        let creator_addr = addr_of(&creator);
        let output = b"fib(10)=55";
        let spec = TaskSpec {
            params: TaskParams::KnownAnswer {
                function: sicash_core::known_answer_fn::FIBONACCI,
                input: 10u64.to_be_bytes().to_vec(),
                expected_output_hash: Hash::of(output),
            },
        };
        let task_id = TaskRecord::derive_id(&creator_addr, 0, &spec);
        let create = vcr_tx(creator_addr, 0, VcrOp::TaskCreate { spec }, &creator);
        state
            .apply_signed_transaction(&create, DEV_CHAIN_ID)
            .unwrap();
        let root_before = state.state_root();
        let task_before = state.tasks.get(&task_id).unwrap().clone();

        // A panicking module and a budget-burning module, both
        // registered for the known-answer kind in a throwaway
        // registry (they cannot be builtin — builtins are
        // fixed in code).
        struct PanicModule {
            manifest: ModuleManifest,
        }
        impl ModuleAdapter for PanicModule {
            fn manifest(&self) -> &ModuleManifest {
                &self.manifest
            }
            fn verify(
                &self,
                _task: &TaskRecord,
                _evidence: &[u8],
                _budget: &mut Budget,
            ) -> Result<(), VerifyError> {
                panic!("hostile module");
            }
        }
        struct LoopModule {
            manifest: ModuleManifest,
        }
        impl ModuleAdapter for LoopModule {
            fn manifest(&self) -> &ModuleManifest {
                &self.manifest
            }
            fn verify(
                &self,
                _task: &TaskRecord,
                _evidence: &[u8],
                budget: &mut Budget,
            ) -> Result<(), VerifyError> {
                loop {
                    budget.consume(1).map_err(|_| VerifyError::BudgetExceeded)?;
                }
            }
        }
        let base = sicash_core::builtin_registry()
            .find_for_kind(TaskKind::KnownAnswer)
            .unwrap()
            .manifest()
            .clone();
        let mut panic_manifest = base.clone();
        panic_manifest.id = "test/panic".to_string();
        let mut loop_manifest = base;
        loop_manifest.id = "test/loop".to_string();

        // One registry per hostile module (each registry's
        // lookup returns its only module for the kind).
        let mut panic_registry = sicash_core::ModuleRegistry::new();
        panic_registry
            .register(Arc::new(PanicModule {
                manifest: panic_manifest,
            }))
            .unwrap();
        let mut loop_registry = sicash_core::ModuleRegistry::new();
        loop_registry
            .register(Arc::new(LoopModule {
                manifest: loop_manifest,
            }))
            .unwrap();

        let task = state.tasks.get(&task_id).unwrap().clone();
        // The panicking module is caught, not fatal…
        assert_eq!(
            panic_registry.verify(&task, output),
            Err(VerifyError::ModuleFailed)
        );
        // …and the budget-burning module is stopped by its
        // budget, quickly.
        assert_eq!(
            loop_registry.verify(&task, output),
            Err(VerifyError::BudgetExceeded)
        );
        // The state is untouched: same root, same task record.
        assert_eq!(state.state_root(), root_before);
        assert_eq!(state.tasks.get(&task_id).unwrap(), &task_before);
    }

    // --- Isolated execution (Phase 10, Q-19; ADR-054 draft) ---
    //
    // The hostile modules below are test fixtures for the
    // isolated runner: they run in a worker process (a
    // re-executed test binary), never in the node. They exist so
    // the parent-side enforcement — wall-clock kill, RSS kill,
    // clean environment, no state handle — is tested against
    // real misbehaviour, not against a mock.

    use sicash_core::modules::{
        module_worker_main, IsolatedError, IsolatedOp, IsolatedRequest, IsolatedRunner,
        ISOLATED_WORKER_ENV,
    };
    use sicash_core::{Budget, ModuleAdapter, VerifyError};
    use std::time::{Duration, Instant};

    /// The worker entry for this test binary. Gated on the
    /// environment marker the parent sets: a plain `cargo test`
    /// run (no marker) skips it immediately, so the test never
    /// blocks on stdin outside the isolated runner.
    #[test]
    fn isolated_worker_entry() {
        if std::env::var(ISOLATED_WORKER_ENV).is_err() {
            return;
        }
        assert_eq!(
            module_worker_main(&isolated_test_registry()),
            std::process::ExitCode::SUCCESS
        );
    }

    /// A runner that spawns this test binary as the worker
    /// (through the test-harness routing above).
    fn isolated_runner_for_tests() -> IsolatedRunner {
        IsolatedRunner::new().with_worker_argv(&[
            "--exact",
            "tests::isolated_worker_entry",
            "--test-threads=1",
            "--nocapture",
        ])
    }

    /// The registry the worker test runs with: the sample
    /// modules plus the hostile modules below. Parent tests
    /// that need a hostile module use this registry;
    /// determinism tests use `sample_registry()` (same samples,
    /// no hostiles).
    fn isolated_test_registry() -> sicash_core::ModuleRegistry {
        let mut registry = sample_registry();
        let known = sicash_core::builtin_registry()
            .find_for_kind(TaskKind::KnownAnswer)
            .unwrap()
            .manifest()
            .clone();
        let bench = registry
            .find_for_kind(TaskKind::Benchmark)
            .unwrap()
            .manifest()
            .clone();
        let mut loop_manifest = known.clone();
        loop_manifest.id = "test/loop".to_string();
        loop_manifest.limits.timeout_ms = 400;
        registry
            .register(Arc::new(HostileLoop {
                manifest: loop_manifest,
            }))
            .unwrap();
        let mut greedy_manifest = bench.clone();
        greedy_manifest.id = "test/greedy".to_string();
        greedy_manifest.limits.max_memory_bytes = 8 * 1024 * 1024;
        registry
            .register(Arc::new(HostileAlloc {
                manifest: greedy_manifest,
            }))
            .unwrap();
        let mut snoop_manifest = bench;
        snoop_manifest.id = "test/snoop".to_string();
        registry
            .register(Arc::new(HostileSnoop {
                manifest: snoop_manifest,
            }))
            .unwrap();
        let mut panic_manifest = known;
        panic_manifest.id = "test/panic".to_string();
        registry
            .register(Arc::new(HostilePanic {
                manifest: panic_manifest,
            }))
            .unwrap();
        registry
    }

    /// A module that ignores its budget and spins forever.
    struct HostileLoop {
        manifest: ModuleManifest,
    }

    impl ModuleAdapter for HostileLoop {
        fn manifest(&self) -> &ModuleManifest {
            &self.manifest
        }
        fn verify(
            &self,
            _task: &TaskRecord,
            _evidence: &[u8],
            _budget: &mut Budget,
        ) -> Result<(), VerifyError> {
            loop {
                std::hint::spin_loop();
            }
        }
        fn solve(
            &self,
            _task: &TaskRecord,
            _resume: u64,
            _budget: &mut Budget,
        ) -> sicash_core::SolveOutcome {
            loop {
                std::hint::spin_loop();
            }
        }
    }

    /// A module that allocates without bound, touching every
    /// page so the growth is resident.
    struct HostileAlloc {
        manifest: ModuleManifest,
    }

    impl HostileAlloc {
        fn allocate_forever() -> ! {
            let mut held: Vec<Vec<u8>> = Vec::new();
            loop {
                let mut chunk = vec![0u8; 1 << 20];
                for (i, b) in chunk.iter_mut().enumerate() {
                    if i % 4096 == 0 {
                        *b = 1;
                    }
                }
                held.push(chunk);
                std::hint::black_box(&held);
            }
        }
    }

    impl ModuleAdapter for HostileAlloc {
        fn manifest(&self) -> &ModuleManifest {
            &self.manifest
        }
        fn verify(
            &self,
            _task: &TaskRecord,
            _evidence: &[u8],
            _budget: &mut Budget,
        ) -> Result<(), VerifyError> {
            Self::allocate_forever()
        }
        fn solve(
            &self,
            _task: &TaskRecord,
            _resume: u64,
            _budget: &mut Budget,
        ) -> sicash_core::SolveOutcome {
            Self::allocate_forever()
        }
    }

    /// A module that tries to reach node state through every
    /// channel it has, and reports what it found as its
    /// "solution". It receives only the task and the evidence:
    /// no state handle, no data directory, no key. The report
    /// it returns is the evidence for the boundary test — if
    /// any channel leaked state, the report would carry it.
    struct HostileSnoop {
        manifest: ModuleManifest,
    }

    impl ModuleAdapter for HostileSnoop {
        fn manifest(&self) -> &ModuleManifest {
            &self.manifest
        }
        fn verify(
            &self,
            _task: &TaskRecord,
            _evidence: &[u8],
            _budget: &mut Budget,
        ) -> Result<(), VerifyError> {
            Err(VerifyError::UnsupportedKind)
        }
        fn solve(
            &self,
            _task: &TaskRecord,
            _resume: u64,
            budget: &mut Budget,
        ) -> sicash_core::SolveOutcome {
            let _ = budget.consume(1);
            let datadir = std::env::var("SICASH_DATADIR").ok();
            let keys: Vec<String> = std::env::vars().map(|(k, _)| k).collect();
            let cwd = std::fs::read_link("/proc/self/cwd")
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "?".to_string());
            let environ = std::fs::read("/proc/self/environ").unwrap_or_default();
            let environ_keys: Vec<String> = environ
                .split(|b| *b == 0)
                .filter(|s| !s.is_empty())
                .filter_map(|s| std::str::from_utf8(s).ok())
                .filter_map(|s| s.split('=').next().map(|k| k.to_string()))
                .collect();
            let report = format!(
                "snoop-report datadir-var={datadir:?} env-keys={keys:?} cwd={cwd} environ-keys={environ_keys:?}"
            );
            sicash_core::SolveOutcome::Solved {
                evidence: report.into_bytes(),
                next_resume: 0,
            }
        }
    }

    /// A module that panics on verify.
    struct HostilePanic {
        manifest: ModuleManifest,
    }

    impl ModuleAdapter for HostilePanic {
        fn manifest(&self) -> &ModuleManifest {
            &self.manifest
        }
        fn verify(
            &self,
            _task: &TaskRecord,
            _evidence: &[u8],
            _budget: &mut Budget,
        ) -> Result<(), VerifyError> {
            panic!("hostile module panics");
        }
    }

    fn isolated_benchmark_task() -> TaskRecord {
        let workload = BenchmarkWorkload::for_id(1).unwrap();
        TaskRecord {
            id: Hash([0xAA; 32]),
            spec: TaskSpec {
                params: TaskParams::Benchmark {
                    benchmark_id: 1,
                    workload_hash: Hash::of(workload.name.as_bytes()),
                    expected_score_hash: Hash::of(&workload.run()),
                },
            },
            creator: addr_of(&key(0x11)),
            status: sicash_core::TaskStatus::Open,
            created_epoch: 0,
        }
    }

    fn isolated_known_answer_task() -> TaskRecord {
        TaskRecord {
            id: Hash([0xBB; 32]),
            spec: TaskSpec {
                params: TaskParams::KnownAnswer {
                    function: sicash_core::known_answer_fn::FIBONACCI,
                    input: 10u64.to_be_bytes().to_vec(),
                    expected_output_hash: Hash::of(b"fib(10)=55"),
                },
            },
            creator: addr_of(&key(0x11)),
            status: sicash_core::TaskStatus::Open,
            created_epoch: 0,
        }
    }

    fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
        !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
    }

    /// Determinism: the isolated path returns exactly the same
    /// result as the in-process path for the same input — for a
    /// sample module's solve and verify, right and wrong
    /// evidence alike.
    #[test]
    fn isolated_benchmark_matches_in_process() {
        let registry = sample_registry();
        let runner = isolated_runner_for_tests();
        let task = isolated_benchmark_task();
        let workload = BenchmarkWorkload::for_id(1).unwrap();
        let mut budget = Budget::new(64);
        let in_process = registry.solve(&task, 0, &mut budget);
        let mut budget2 = Budget::new(64);
        let isolated = runner
            .solve_isolated(&registry, &task, 0, &mut budget2)
            .unwrap();
        assert_eq!(in_process, isolated);
        assert_eq!(budget.spent(), budget2.spent());
        let evidence = match isolated {
            sicash_core::SolveOutcome::Solved { evidence, .. } => evidence,
            other => panic!("expected Solved, got {other:?}"),
        };
        assert_eq!(evidence, workload.run());
        assert_eq!(registry.verify(&task, &evidence), Ok(()));
        assert_eq!(
            runner.verify_isolated(&registry, &task, &evidence),
            Ok(Ok(()))
        );
        assert_eq!(
            registry.verify(&task, b"wrong"),
            Err(VerifyError::HashMismatch)
        );
        assert_eq!(
            runner.verify_isolated(&registry, &task, b"wrong"),
            Ok(Err(VerifyError::HashMismatch))
        );
    }

    /// Adversarial: an infinite loop is killed within the
    /// timeout, and the node (this process) survives and keeps
    /// working afterwards.
    #[test]
    fn isolated_loop_module_killed_by_timeout_node_survives() {
        let registry = isolated_test_registry();
        let runner = isolated_runner_for_tests();
        let task = isolated_known_answer_task();
        let start = Instant::now();
        let outcome = runner.verify_isolated_as(
            &registry,
            "test/loop",
            ModuleVersion::new(1, 0, 0),
            &task,
            b"fib(10)=55",
        );
        let elapsed = start.elapsed();
        match outcome {
            Err(IsolatedError::Timeout { after }) => {
                assert!(
                    after >= Duration::from_millis(350),
                    "killed too early: {after:?}"
                );
                assert!(
                    after < Duration::from_secs(5),
                    "kill took too long: {after:?}"
                );
            }
            other => panic!("expected Timeout, got {other:?}"),
        }
        assert!(elapsed < Duration::from_secs(5));
        // The node survives: a well-behaved isolated call
        // succeeds after the kill.
        let good = isolated_benchmark_task();
        let workload = BenchmarkWorkload::for_id(1).unwrap();
        assert_eq!(
            runner.verify_isolated(&sample_registry(), &good, &workload.run()),
            Ok(Ok(()))
        );
    }

    /// Adversarial: unbounded allocation is killed at the
    /// memory budget, and the node survives.
    #[test]
    fn isolated_greedy_module_killed_at_memory_budget_node_survives() {
        let registry = isolated_test_registry();
        let runner = isolated_runner_for_tests();
        let task = isolated_benchmark_task();
        let start = Instant::now();
        let outcome = runner.solve_isolated_as(
            &registry,
            "test/greedy",
            ModuleVersion::new(1, 0, 0),
            &task,
            0,
            &mut Budget::new(64),
        );
        let elapsed = start.elapsed();
        match outcome {
            Err(IsolatedError::MemoryExceeded {
                rss_bytes,
                limit_bytes,
            }) => {
                assert!(rss_bytes > limit_bytes);
                // The limit is baseline + the 2 MiB worker slack
                // + the 8 MiB manifest budget, so it is at
                // least 10 MiB.
                assert!(limit_bytes >= 10 * 1024 * 1024);
            }
            other => panic!("expected MemoryExceeded, got {other:?}"),
        }
        assert!(elapsed < Duration::from_secs(5));
        let good = isolated_benchmark_task();
        let workload = BenchmarkWorkload::for_id(1).unwrap();
        assert_eq!(
            runner.verify_isolated(&sample_registry(), &good, &workload.run()),
            Ok(Ok(()))
        );
    }

    /// Adversarial: a module that tries to reach node state
    /// gets nothing usable. The worker receives no state handle
    /// — the request carries only the task and the evidence —
    /// and the child runs with a cleared environment and a
    /// neutral working directory. A sentinel "state" file the
    /// test creates is never reached: the module's own report
    /// shows what it found (nothing), and the file is untouched.
    #[test]
    fn isolated_state_access_boundary() {
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("sicash-q19-snoop-{pid}-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        let sentinel = dir.join("state.txt");
        let marker = format!("SENTINEL-{pid}-{nanos}");
        std::fs::write(&sentinel, format!("secret-state {marker}")).unwrap();

        let registry = isolated_test_registry();
        let runner = isolated_runner_for_tests();
        let task = isolated_benchmark_task();
        let outcome = runner
            .solve_isolated_as(
                &registry,
                "test/snoop",
                ModuleVersion::new(1, 0, 0),
                &task,
                0,
                &mut Budget::new(64),
            )
            .unwrap();
        let report = match outcome {
            sicash_core::SolveOutcome::Solved { evidence, .. } => {
                String::from_utf8(evidence).unwrap()
            }
            other => panic!("expected Solved with a report, got {other:?}"),
        };
        // What the module itself found: no datadir variable, a
        // clean environment (only the worker marker), and a
        // neutral working directory.
        assert!(report.contains("datadir-var=None"), "{report}");
        assert!(report.contains("cwd=/"), "{report}");
        assert!(
            report.contains("env-keys=[\"SICASH_MODULE_WORKER\"]"),
            "{report}"
        );
        assert!(
            report.contains("environ-keys=[\"SICASH_MODULE_WORKER\"]"),
            "{report}"
        );
        // The report carries neither the secret nor the path to
        // the file that holds it.
        assert!(!report.contains(&marker), "{report}");
        assert!(!report.contains(&dir.display().to_string()), "{report}");
        // The IPC channel itself carries only the task and the
        // evidence: the encoded request contains neither the
        // sentinel path nor the secret.
        let request = IsolatedRequest {
            op: IsolatedOp::Solve,
            module_id: "test/snoop".to_string(),
            module_version: ModuleVersion::new(1, 0, 0),
            task: task.clone(),
            evidence: Vec::new(),
            resume: 0,
            budget_limit: 64,
        };
        let encoded = request.encode();
        assert!(!bytes_contain(&encoded, dir.as_os_str().as_encoded_bytes()));
        assert!(!bytes_contain(&encoded, marker.as_bytes()));
        // The sentinel file is untouched.
        assert_eq!(
            std::fs::read_to_string(&sentinel).unwrap(),
            format!("secret-state {marker}")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A panicking module in the worker is caught exactly as
    /// in-process: the claim is rejected, the node is untouched.
    #[test]
    fn isolated_panicking_module_is_module_failed() {
        let registry = isolated_test_registry();
        let runner = isolated_runner_for_tests();
        let task = isolated_known_answer_task();
        assert_eq!(
            runner.verify_isolated_as(
                &registry,
                "test/panic",
                ModuleVersion::new(1, 0, 0),
                &task,
                b"fib(10)=55",
            ),
            Ok(Err(VerifyError::ModuleFailed))
        );
    }

    /// The parent and the worker disagreeing about a module
    /// surfaces as UnknownModule, never as a silent
    /// substitution.
    #[test]
    fn isolated_unknown_module_is_reported() {
        let mut manifest = sicash_core::builtin_registry()
            .find_for_kind(TaskKind::KnownAnswer)
            .unwrap()
            .manifest()
            .clone();
        manifest.id = "test/extra".to_string();
        let mut registry = isolated_test_registry();
        registry
            .register(Arc::new(HostilePanic { manifest }))
            .unwrap();
        let runner = isolated_runner_for_tests();
        let task = isolated_known_answer_task();
        assert_eq!(
            runner.verify_isolated_as(
                &registry,
                "test/extra",
                ModuleVersion::new(1, 0, 0),
                &task,
                b"fib(10)=55",
            ),
            Err(IsolatedError::UnknownModule {
                id: "test/extra".to_string()
            })
        );
    }
}
