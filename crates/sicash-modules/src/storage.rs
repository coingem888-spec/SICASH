//! Storage-service sample module (`sicash/storage-service`,
//! ADR-039).
//!
//! Serves the `StorageRetrieve` kind: it verifies retrieval
//! proofs (evidence length must equal `size` and its hash must
//! equal `data_hash` — the same rule as the builtin adapter)
//! and it *solves* retrievals from its own private,
//! in-memory store. Data enters the store only through
//! [`StorageServiceModule::put`]; the module never reads node
//! state, the filesystem, or the network.
//!
//! The store is module-private by construction: the adapter
//! holds it in its own fields, behind a `Mutex`, and the
//! sandbox hands the adapter only the task record and the
//! evidence. A retrieval task whose data was never `put` is
//! unsolvable by this module (`NotFound`) — the module cannot
//! invent bytes whose hash matches the commitment.

use std::collections::HashMap;
use std::sync::Mutex;

use sicash_core::{
    hash_cost, Budget, Hash, ModuleAdapter, ModuleManifest, ModulePermission, ModuleVersion,
    ResourceLimits, SolveOutcome, TaskKind, TaskParams, TaskRecord, VerifyError, MAX_EVIDENCE_LEN,
    MODULE_INTERFACE_VERSION,
};

/// The storage-service module: a private in-memory store plus
/// the retrieval adapter.
pub struct StorageServiceModule {
    manifest: ModuleManifest,
    store: Mutex<HashMap<Hash, Vec<u8>>>,
}

impl StorageServiceModule {
    pub fn new() -> Self {
        Self {
            manifest: ModuleManifest {
                id: "sicash/storage-service".to_string(),
                version: ModuleVersion::new(1, 0, 0),
                interface_version: MODULE_INTERFACE_VERSION,
                kinds: vec![TaskKind::StorageRetrieve],
                permissions: vec![ModulePermission::Verify, ModulePermission::Solve],
                limits: ResourceLimits {
                    max_compute_units: 64,
                    max_memory_bytes: 65536,
                    max_evidence_bytes: MAX_EVIDENCE_LEN as u64,
                    timeout_ms: 0,
                },
                verification: sicash_core::VerificationRule::HashCommitment,
                deprecated: false,
                // Compiled in: no on-disk code to pin.
                code_sha256: None,
                description: Some(
                    "Storage-service sample module: retrieves small data from its private in-memory store."
                        .to_string(),
                ),
            },
            store: Mutex::new(HashMap::new()),
        }
    }

    /// Store `data` and return its hash (the commitment a task
    /// creator puts in the spec). Rejected when the data is
    /// empty or larger than the protocol evidence maximum —
    /// such data could never be claimed.
    pub fn put(&self, data: Vec<u8>) -> Hash {
        assert!(!data.is_empty(), "cannot store empty data");
        assert!(
            data.len() <= MAX_EVIDENCE_LEN,
            "data exceeds the evidence maximum"
        );
        let hash = Hash::of(&data);
        self.store.lock().unwrap().insert(hash, data);
        hash
    }

    /// Read stored data by hash, if present.
    pub fn get(&self, hash: &Hash) -> Option<Vec<u8>> {
        self.store.lock().unwrap().get(hash).cloned()
    }
}

impl ModuleAdapter for StorageServiceModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn verify(
        &self,
        task: &TaskRecord,
        evidence: &[u8],
        budget: &mut Budget,
    ) -> Result<(), VerifyError> {
        let (data_hash, size) = match &task.spec.params {
            TaskParams::StorageRetrieve { data_hash, size } => (*data_hash, *size),
            _ => return Err(VerifyError::UnsupportedKind),
        };
        budget
            .consume(hash_cost(evidence.len()))
            .map_err(|_| VerifyError::BudgetExceeded)?;
        if evidence.is_empty() {
            return Err(VerifyError::EmptyEvidence);
        }
        if evidence.len() != size as usize {
            return Err(VerifyError::WrongEvidenceLength {
                expected: size as usize,
                got: evidence.len(),
            });
        }
        if Hash::of(evidence) == data_hash {
            Ok(())
        } else {
            Err(VerifyError::HashMismatch)
        }
    }

    fn solve(&self, task: &TaskRecord, _resume: u64, budget: &mut Budget) -> SolveOutcome {
        let (data_hash, size) = match &task.spec.params {
            TaskParams::StorageRetrieve { data_hash, size } => (*data_hash, *size),
            _ => return SolveOutcome::Unsupported,
        };
        if budget.consume(1).is_err() {
            return SolveOutcome::BudgetExhausted { next_resume: 0 };
        }
        match self.get(&data_hash) {
            Some(data) if data.len() as u64 == size => SolveOutcome::Solved {
                evidence: data,
                next_resume: 0,
            },
            // Stored under a different size, or not stored at
            // all: this module cannot retrieve it.
            _ => SolveOutcome::NotFound { next_resume: 0 },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sicash_core::{Address, TaskStatus};

    fn task(data_hash: Hash, size: u64) -> TaskRecord {
        TaskRecord {
            id: Hash([0xBB; 32]),
            spec: sicash_core::TaskSpec {
                params: TaskParams::StorageRetrieve { data_hash, size },
            },
            creator: Address([0x01; 32]),
            status: TaskStatus::Open,
            created_epoch: 0,
        }
    }

    #[test]
    fn storage_module_retrieves_only_what_was_put() {
        let module = StorageServiceModule::new();
        let data = b"hello-storage".to_vec();
        let hash = module.put(data.clone());
        assert_eq!(module.get(&hash).unwrap(), data);

        let t = task(hash, data.len() as u64);
        let mut budget = Budget::new(64);
        let evidence = match module.solve(&t, 0, &mut budget) {
            SolveOutcome::Solved { evidence, .. } => evidence,
            other => panic!("expected Solved, got {other:?}"),
        };
        assert_eq!(evidence, data);
        assert!(module.verify(&t, &evidence, &mut Budget::new(64)).is_ok());

        // Data never put is unretrievable.
        let missing = task(Hash::of(b"never-stored"), 12);
        assert_eq!(
            module.solve(&missing, 0, &mut Budget::new(64)),
            SolveOutcome::NotFound { next_resume: 0 }
        );
        // Wrong size in the spec: the stored bytes do not
        // match the commitment.
        let wrong_size = task(hash, data.len() as u64 + 1);
        assert_eq!(
            module.solve(&wrong_size, 0, &mut Budget::new(64)),
            SolveOutcome::NotFound { next_resume: 0 }
        );
        assert_eq!(
            module.verify(&wrong_size, &data, &mut Budget::new(64)),
            Err(VerifyError::WrongEvidenceLength {
                expected: data.len() + 1,
                got: data.len()
            })
        );
    }

    #[test]
    fn storage_module_manifest_is_valid() {
        let manifest = StorageServiceModule::new().manifest().clone();
        manifest.validate().unwrap();
        assert_eq!(
            ModuleManifest::parse(&manifest.to_text()).unwrap(),
            manifest
        );
    }
}
