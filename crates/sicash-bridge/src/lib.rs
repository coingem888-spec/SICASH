//! SICASH cross-chain bridge prototype (Phase 8).
//!
//! Simulation/testnet only. No real-value bridge, no connection
//! to any real chain or real asset, no bridge goes live before
//! independent review (ADR-040/ADR-041/ADR-042).
//!
//! Two simulated SICASH chains (`SimChain`, each a real `State`
//! plus a real validator set) are joined by a `BridgePair`. A
//! lock of native on the source chain produces a `Certificate`
//! (the lock message + the finalized source block + the finality
//! proof + the Merkle inclusion proof of the lock transaction);
//! the pair verifies the certificate — finality via the light
//! client against the validator set the destination tracks in
//! state, inclusion via the state machine — and only then
//! submits the mint to the destination chain, whose state
//! machine re-verifies the same finality proof in the
//! transition itself (ADR-055, Q-20). Burning wrapped on the
//! destination produces the mirror certificate for the native
//! release. A deterministic in-process `Relayer` stub carries
//! certificates between the chains; it has no network, no fees,
//! and no incentives (ADR-042).
//!
//! The supply invariant is enforced in the state machine
//! (`minted <= locked`, `released <= ever locked`), and
//! `BridgePair::reconcile` reports the cross-chain books. The
//! split of duties is deliberate and documented (ADR-041,
//! ADR-055): the state machine verifies inclusion, accounting,
//! and — since Phase 10 — finality itself, through the light
//! client that tracks the source validator set in destination
//! state; the orchestrator runs the same verification before
//! submitting. Q-20 is closed by this design: a mint is
//! provably backed by a finalized lock no matter who submits it.

pub mod chain;
pub mod pair;
pub mod relayer;

pub use chain::SimChain;
pub use pair::{BridgeCertificate, BridgeError, BridgePair, Reconciliation};
pub use relayer::{DeliveryMode, Relayer};
