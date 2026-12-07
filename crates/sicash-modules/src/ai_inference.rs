//! AI-inference adapter sample module
//! (`sicash/ai-inference-adapter`, ADR-039).
//!
//! Serves the `AiInference` kind for deterministic,
//! pre-committed inference only (ADR-020): the task spec
//! commits to a model hash, a prompt hash, a seed, and the
//! expected output hash, and the adapter checks the output
//! hash. This sample's "model" is a deterministic stub —
//! `SHA-256(model_hash || prompt_hash || seed)` — so a task
//! creator who commits to that output gets a task this module
//! can solve, and anyone can check the result by hashing.
//!
//! This is a shape demonstration, not a model: no real model
//! runs here, and the stub proves nothing about model
//! execution. Open-ended inference (no expected hash) cannot
//! be a task, with or without this module.

use sicash_core::{
    hash_cost, sha256_multi, Budget, Hash, ModuleAdapter, ModuleManifest, ModulePermission,
    ModuleVersion, ResourceLimits, SolveOutcome, TaskKind, TaskParams, TaskRecord, VerifyError,
    MAX_EVIDENCE_LEN, MODULE_INTERFACE_VERSION,
};

/// The deterministic stub "model": the output for a
/// (model, prompt, seed) triple is the SHA-256 of their
/// concatenation. Public so task creators and tests compute
/// the same output the module will produce.
pub fn stub_inference_output(model_hash: &Hash, prompt_hash: &Hash, seed: u64) -> Vec<u8> {
    Hash(sha256_multi(&[
        &model_hash.0,
        &prompt_hash.0,
        &seed.to_be_bytes(),
    ]))
    .0
    .to_vec()
}

/// The AI-inference adapter module.
pub struct AiInferenceAdapterModule {
    manifest: ModuleManifest,
}

impl AiInferenceAdapterModule {
    pub fn new() -> Self {
        Self {
            manifest: ModuleManifest {
                id: "sicash/ai-inference-adapter".to_string(),
                version: ModuleVersion::new(1, 0, 0),
                interface_version: MODULE_INTERFACE_VERSION,
                kinds: vec![TaskKind::AiInference],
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
                    "AI-inference adapter sample module: deterministic stub inference for pre-committed outputs."
                        .to_string(),
                ),
            },
        }
    }
}

impl ModuleAdapter for AiInferenceAdapterModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn verify(
        &self,
        task: &TaskRecord,
        evidence: &[u8],
        budget: &mut Budget,
    ) -> Result<(), VerifyError> {
        let expected_output_hash = match &task.spec.params {
            TaskParams::AiInference {
                expected_output_hash,
                ..
            } => *expected_output_hash,
            _ => return Err(VerifyError::UnsupportedKind),
        };
        budget
            .consume(hash_cost(evidence.len()))
            .map_err(|_| VerifyError::BudgetExceeded)?;
        if evidence.is_empty() {
            return Err(VerifyError::EmptyEvidence);
        }
        if evidence.len() > MAX_EVIDENCE_LEN {
            return Err(VerifyError::EvidenceTooLong {
                len: evidence.len(),
                max: MAX_EVIDENCE_LEN,
            });
        }
        if Hash::of(evidence) == expected_output_hash {
            Ok(())
        } else {
            Err(VerifyError::HashMismatch)
        }
    }

    fn solve(&self, task: &TaskRecord, _resume: u64, budget: &mut Budget) -> SolveOutcome {
        let (model_hash, prompt_hash, seed) = match &task.spec.params {
            TaskParams::AiInference {
                model_hash,
                prompt_hash,
                seed,
                ..
            } => (*model_hash, *prompt_hash, *seed),
            _ => return SolveOutcome::Unsupported,
        };
        if budget.consume(1).is_err() {
            return SolveOutcome::BudgetExhausted { next_resume: 0 };
        }
        SolveOutcome::Solved {
            evidence: stub_inference_output(&model_hash, &prompt_hash, seed),
            next_resume: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sicash_core::{Address, TaskStatus};

    fn task(output: &[u8]) -> TaskRecord {
        TaskRecord {
            id: Hash([0xCC; 32]),
            spec: sicash_core::TaskSpec {
                params: TaskParams::AiInference {
                    model_hash: Hash([0x66; 32]),
                    prompt_hash: Hash([0x77; 32]),
                    expected_output_hash: Hash::of(output),
                    seed: 7,
                },
            },
            creator: Address([0x01; 32]),
            status: TaskStatus::Open,
            created_epoch: 0,
        }
    }

    #[test]
    fn stub_inference_is_deterministic() {
        let model = Hash([0x66; 32]);
        let prompt = Hash([0x77; 32]);
        let out = stub_inference_output(&model, &prompt, 7);
        assert_eq!(out.len(), 32);
        assert_eq!(stub_inference_output(&model, &prompt, 7), out);
        // A different seed is a different output.
        assert_ne!(stub_inference_output(&model, &prompt, 8), out);
    }

    #[test]
    fn ai_inference_module_solve_then_verify_roundtrip() {
        let module = AiInferenceAdapterModule::new();
        let expected = stub_inference_output(&Hash([0x66; 32]), &Hash([0x77; 32]), 7);
        let t = task(&expected);
        let mut budget = Budget::new(64);
        let evidence = match module.solve(&t, 0, &mut budget) {
            SolveOutcome::Solved { evidence, .. } => evidence,
            other => panic!("expected Solved, got {other:?}"),
        };
        assert_eq!(evidence, expected);
        assert!(module.verify(&t, &evidence, &mut Budget::new(64)).is_ok());
        assert_eq!(
            module.verify(&t, b"another output", &mut Budget::new(64)),
            Err(VerifyError::HashMismatch)
        );
    }

    #[test]
    fn ai_inference_module_manifest_is_valid() {
        let manifest = AiInferenceAdapterModule::new().manifest().clone();
        manifest.validate().unwrap();
        assert_eq!(
            ModuleManifest::parse(&manifest.to_text()).unwrap(),
            manifest
        );
    }
}
