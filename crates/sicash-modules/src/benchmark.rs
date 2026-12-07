//! Benchmark-task sample module (`sicash/benchmark-task`,
//! ADR-039).
//!
//! Serves the `Benchmark` kind: it verifies score hashes
//! (the same hash-commitment rule as the builtin benchmark
//! adapter) and it *solves* benchmarks from a fixed table of
//! tiny deterministic workloads. The workload table is the
//! module's own knowledge: a benchmark id names a workload,
//! the module runs it, and the score bytes are the decimal
//! ASCII of the result.
//!
//! The table is deliberately small — this is a sample that
//! demonstrates the framework, not a benchmark harness. A
//! workload id outside the table is unsolvable by this module
//! (`NotFound`), and the module never runs anything it was not
//! told to run: the workload is fixed by the id, not by
//! caller-supplied code.

use sicash_core::{
    hash_cost, Budget, Hash, ModuleAdapter, ModuleManifest, ModulePermission, ModuleVersion,
    ResourceLimits, SolveOutcome, TaskKind, TaskParams, TaskRecord, VerifyError, MAX_SCORE_LEN,
    MODULE_INTERFACE_VERSION,
};

/// One deterministic benchmark workload: sum of squares
/// `1..=n`, reported as decimal ASCII.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BenchmarkWorkload {
    pub id: u32,
    pub name: &'static str,
    pub n: u64,
}

impl BenchmarkWorkload {
    /// Look up a workload by benchmark id. Unknown ids return
    /// `None`: the module only runs workloads it knows.
    pub fn for_id(id: u32) -> Option<Self> {
        match id {
            1 => Some(Self {
                id: 1,
                name: "sum-squares-100",
                n: 100,
            }),
            2 => Some(Self {
                id: 2,
                name: "sum-squares-1000",
                n: 1000,
            }),
            3 => Some(Self {
                id: 3,
                name: "sum-squares-10000",
                n: 10_000,
            }),
            _ => None,
        }
    }

    /// Run the workload. Closed form, checked arithmetic:
    /// `n(n+1)(2n+1)/6`.
    pub fn run(&self) -> Vec<u8> {
        let n = self.n as u128;
        let v = n * (n + 1) * (2 * n + 1) / 6;
        v.to_string().into_bytes()
    }
}

/// The benchmark-task module.
pub struct BenchmarkTaskModule {
    manifest: ModuleManifest,
}

impl BenchmarkTaskModule {
    pub fn new() -> Self {
        Self {
            manifest: ModuleManifest {
                id: "sicash/benchmark-task".to_string(),
                version: ModuleVersion::new(1, 0, 0),
                interface_version: MODULE_INTERFACE_VERSION,
                kinds: vec![TaskKind::Benchmark],
                permissions: vec![ModulePermission::Verify, ModulePermission::Solve],
                limits: ResourceLimits {
                    // Solving is one closed-form computation;
                    // verification is one hash.
                    max_compute_units: 64,
                    max_memory_bytes: 65536,
                    max_evidence_bytes: MAX_SCORE_LEN as u64,
                    timeout_ms: 0,
                },
                verification: sicash_core::VerificationRule::HashCommitment,
                deprecated: false,
                // Compiled in: no on-disk code to pin.
                code_sha256: None,
                description: Some(
                    "Benchmark-task sample module: runs fixed deterministic workloads and verifies score hashes."
                        .to_string(),
                ),
            },
        }
    }
}

impl ModuleAdapter for BenchmarkTaskModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn verify(
        &self,
        task: &TaskRecord,
        evidence: &[u8],
        budget: &mut Budget,
    ) -> Result<(), VerifyError> {
        let expected_score_hash = match &task.spec.params {
            TaskParams::Benchmark {
                expected_score_hash,
                ..
            } => *expected_score_hash,
            _ => return Err(VerifyError::UnsupportedKind),
        };
        budget
            .consume(hash_cost(evidence.len()))
            .map_err(|_| VerifyError::BudgetExceeded)?;
        if evidence.is_empty() {
            return Err(VerifyError::EmptyEvidence);
        }
        if evidence.len() > MAX_SCORE_LEN {
            return Err(VerifyError::EvidenceTooLong {
                len: evidence.len(),
                max: MAX_SCORE_LEN,
            });
        }
        if Hash::of(evidence) == expected_score_hash {
            Ok(())
        } else {
            Err(VerifyError::HashMismatch)
        }
    }

    fn solve(&self, task: &TaskRecord, _resume: u64, budget: &mut Budget) -> SolveOutcome {
        let benchmark_id = match &task.spec.params {
            TaskParams::Benchmark { benchmark_id, .. } => *benchmark_id,
            _ => return SolveOutcome::Unsupported,
        };
        let Some(workload) = BenchmarkWorkload::for_id(benchmark_id) else {
            return SolveOutcome::NotFound { next_resume: 0 };
        };
        if budget.consume(1).is_err() {
            return SolveOutcome::BudgetExhausted { next_resume: 0 };
        }
        SolveOutcome::Solved {
            evidence: workload.run(),
            next_resume: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sicash_core::{Address, TaskStatus};

    fn task(benchmark_id: u32, expected_score_hash: Hash) -> TaskRecord {
        TaskRecord {
            id: Hash([0xAA; 32]),
            spec: sicash_core::TaskSpec {
                params: TaskParams::Benchmark {
                    benchmark_id,
                    workload_hash: Hash([0x11; 32]),
                    expected_score_hash,
                },
            },
            creator: Address([0x01; 32]),
            status: TaskStatus::Open,
            created_epoch: 0,
        }
    }

    #[test]
    fn workload_table_runs_deterministically() {
        // sum of squares 1..=100 = 338350.
        assert_eq!(BenchmarkWorkload::for_id(1).unwrap().run(), b"338350");
        // sum of squares 1..=1000 = 333833500.
        assert_eq!(BenchmarkWorkload::for_id(2).unwrap().run(), b"333833500");
        assert!(BenchmarkWorkload::for_id(99).is_none());
        // Same id, same score, every time.
        assert_eq!(
            BenchmarkWorkload::for_id(1).unwrap().run(),
            BenchmarkWorkload::for_id(1).unwrap().run()
        );
    }

    #[test]
    fn benchmark_module_solve_then_verify_roundtrip() {
        let module = BenchmarkTaskModule::new();
        let workload = BenchmarkWorkload::for_id(1).unwrap();
        let t = task(1, Hash::of(&workload.run()));
        let mut budget = Budget::new(64);
        let evidence = match module.solve(&t, 0, &mut budget) {
            SolveOutcome::Solved { evidence, .. } => evidence,
            other => panic!("expected Solved, got {other:?}"),
        };
        assert_eq!(evidence, b"338350");
        assert!(module.verify(&t, &evidence, &mut Budget::new(64)).is_ok());
        // A wrong score fails verification.
        assert_eq!(
            module.verify(&t, b"338351", &mut Budget::new(64)),
            Err(VerifyError::HashMismatch)
        );
        // An unknown workload id is unsolvable, not an error.
        let unknown = task(99, Hash::of(b"whatever"));
        assert_eq!(
            module.solve(&unknown, 0, &mut Budget::new(64)),
            SolveOutcome::NotFound { next_resume: 0 }
        );
    }

    #[test]
    fn benchmark_module_manifest_is_valid() {
        let manifest = BenchmarkTaskModule::new().manifest().clone();
        manifest.validate().unwrap();
        assert_eq!(
            ModuleManifest::parse(&manifest.to_text()).unwrap(),
            manifest
        );
    }
}
