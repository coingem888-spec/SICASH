//! The relayer stub: a deterministic, in-process carrier of
//! bridge certificates between the two simulated chains.
//!
//! A production bridge needs a relayer network with incentives
//! (who pays to carry a message, what happens when a relayer
//! censors or delays one, how fraud is proven). The fee half of
//! that now exists in the pair (Phase D, W6): the locker/burner
//! escrows a fee at lock/burn time, the first successful
//! delivery pays the relayer, and the payer reclaims it after a
//! timeout with no delivery — see `BridgePair` and the
//! relayer-incentives ADR. What this struct still does NOT model
//! is the network itself: the relayer here is a queue with a
//! delivery order, run by the test. What it DOES model —
//! honestly — is the relayer's power over delivery: which
//! certificates arrive, in which order, and how often. The
//! adversarial tests use that power (duplicates, reordering,
//! interleaving) to prove the accounting does not depend on it.
//!
//! The relayer cannot mint beyond the certificates it carries:
//! every delivery still passes the pair's finality gate and the
//! state machine's certificate + replay + supply checks. What
//! it can do is withhold a certificate (the mint simply never
//! happens — the lock stays locked, which is safe but
//! illiquid), deliver it late, or deliver it twice (the second
//! delivery is rejected as a replay). Withholding is now
//! priced by the fee path (the withholder earns nothing and
//! the payer reclaims after the timeout), but liveness across
//! MANY relayers — the race that buys it in production —
//! remains unmodelled (B6): this simulation has one relayer.

use std::collections::VecDeque;

use sicash_core::{BridgeMessageKind, Hash};

use crate::pair::{BridgeCertificate, BridgeError, BridgePair};

/// How the relayer drains its queue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeliveryMode {
    /// First enqueued, first delivered.
    #[default]
    Fifo,
    /// Last enqueued, first delivered (adversarial reordering).
    Lifo,
    /// Every certificate is delivered twice in a row (the second
    /// delivery must be rejected as a replay).
    DuplicateEach,
}

/// One delivery outcome: the message id and whether the mint or
/// release it triggered applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    /// The message id that was delivered.
    pub message_id: Hash,
    /// Whether the delivery was the first for this message.
    pub first_delivery: bool,
    /// The result of the mint/release it triggered.
    pub result: Result<Hash, BridgeError>,
}

/// A deterministic in-process relayer: a queue of certificates
/// plus a delivery mode. No network, no fees, no incentives, no
/// clock — delivery happens only when the test calls `drain`.
#[derive(Debug, Default)]
pub struct Relayer {
    queue: VecDeque<BridgeCertificate>,
    mode: DeliveryMode,
    /// Message ids already delivered once (for the duplicate
    /// count in reports; the replay rejection itself lives in
    /// the state machine).
    delivered: Vec<Hash>,
}

impl Relayer {
    /// A relayer with the default mode (`Fifo`).
    pub fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            mode: DeliveryMode::Fifo,
            delivered: Vec::new(),
        }
    }

    /// A relayer with an explicit delivery mode.
    pub fn with_mode(mode: DeliveryMode) -> Self {
        Self {
            queue: VecDeque::new(),
            mode,
            delivered: Vec::new(),
        }
    }

    /// Enqueue a certificate for delivery.
    pub fn enqueue(&mut self, cert: BridgeCertificate) {
        self.queue.push_back(cert);
    }

    /// Certificates waiting to be delivered.
    pub fn pending(&self) -> usize {
        self.queue.len()
    }

    /// Deliver one certificate: a lock certificate mints on the
    /// destination chain, a burn certificate releases on the
    /// source chain. Returns the delivery outcome, or `None`
    /// when the queue is empty.
    pub fn deliver_next(&mut self, pair: &mut BridgePair) -> Option<Delivery> {
        let cert = match self.mode {
            DeliveryMode::Fifo => self.queue.pop_front()?,
            DeliveryMode::Lifo => self.queue.pop_back()?,
            DeliveryMode::DuplicateEach => self.queue.pop_front()?,
        };
        let message_id = cert.message.id();
        let first_delivery = !self.delivered.contains(&message_id);
        self.delivered.push(message_id);
        let result = match cert.message.kind {
            BridgeMessageKind::Lock => pair.mint(&cert),
            BridgeMessageKind::Burn => pair.release(&cert),
        };
        // In DuplicateEach mode the same certificate is delivered
        // a second time immediately: the second delivery must be
        // rejected as a replay by the state machine.
        if self.mode == DeliveryMode::DuplicateEach {
            let second = match cert.message.kind {
                BridgeMessageKind::Lock => pair.mint(&cert),
                BridgeMessageKind::Burn => pair.release(&cert),
            };
            return Some(Delivery {
                message_id,
                first_delivery,
                result: match (result, second) {
                    // The first delivery applied; the second must
                    // have failed as a replay. Report the second
                    // (the interesting one) — the test asserts on
                    // it.
                    (Ok(_), Err(e)) => Err(e),
                    (Ok(id), Ok(_)) => Ok(id),
                    (Err(e), _) => Err(e),
                },
            });
        }
        Some(Delivery {
            message_id,
            first_delivery,
            result,
        })
    }

    /// Drain the whole queue, in the relayer's mode. Returns one
    /// outcome per delivered certificate.
    pub fn drain(&mut self, pair: &mut BridgePair) -> Vec<Delivery> {
        let mut out = Vec::new();
        while let Some(d) = self.deliver_next(pair) {
            out.push(d);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sicash_core::DEV_CHAIN_ID;

    const SRC: u64 = DEV_CHAIN_ID;
    const DST: u64 = DEV_CHAIN_ID + 1;

    fn pair() -> BridgePair {
        BridgePair::new(SRC, DST, 1_000, 1_000).expect("pair builds")
    }

    #[test]
    fn fifo_relayer_delivers_in_order() {
        let mut p = pair();
        let relayer = p.relayer;
        let c1 = p.lock(relayer, 100).expect("lock 1");
        let c2 = p.lock(relayer, 200).expect("lock 2");
        let c3 = p.lock(relayer, 300).expect("lock 3");
        let mut r = Relayer::new();
        r.enqueue(c1.clone());
        r.enqueue(c2.clone());
        r.enqueue(c3.clone());
        assert_eq!(r.pending(), 3);
        let out = r.drain(&mut p);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].message_id, c1.message.id());
        assert_eq!(out[1].message_id, c2.message.id());
        assert_eq!(out[2].message_id, c3.message.id());
        assert!(out.iter().all(|d| d.result.is_ok()));
        assert_eq!(p.dest.state.bridge.minted_total.0, 600);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn lifo_relayer_reorders_without_breaking_supply() {
        let mut p = pair();
        let relayer = p.relayer;
        let c1 = p.lock(relayer, 100).expect("lock 1");
        let c2 = p.lock(relayer, 200).expect("lock 2");
        let c3 = p.lock(relayer, 300).expect("lock 3");
        let mut r = Relayer::with_mode(DeliveryMode::Lifo);
        r.enqueue(c1.clone());
        r.enqueue(c2.clone());
        r.enqueue(c3.clone());
        let out = r.drain(&mut p);
        // Last in, first out: c3, c2, c1.
        assert_eq!(out[0].message_id, c3.message.id());
        assert_eq!(out[1].message_id, c2.message.id());
        assert_eq!(out[2].message_id, c1.message.id());
        assert!(out.iter().all(|d| d.result.is_ok()));
        assert_eq!(p.dest.state.bridge.minted_total.0, 600);
        assert_eq!(p.dest.state.bridge.locked_seen.0, 600);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn duplicate_each_relayer_replays_are_rejected() {
        let mut p = pair();
        let relayer = p.relayer;
        let c1 = p.lock(relayer, 100).expect("lock 1");
        let c2 = p.lock(relayer, 200).expect("lock 2");
        let mut r = Relayer::with_mode(DeliveryMode::DuplicateEach);
        r.enqueue(c1.clone());
        r.enqueue(c2.clone());
        let out = r.drain(&mut p);
        assert_eq!(out.len(), 2);
        // Each entry reports the second (duplicate) delivery,
        // which must be a replay rejection.
        for d in &out {
            assert!(
                matches!(
                    d.result,
                    Err(BridgeError::State(
                        sicash_core::StateError::BridgeMessageAlreadyProcessed { .. }
                    ))
                ),
                "duplicate delivery must be rejected, got {:?}",
                d.result
            );
        }
        // But the first deliveries applied: exactly 300 minted.
        assert_eq!(p.dest.state.bridge.minted_total.0, 300);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn relayer_interleaves_mints_and_releases() {
        let mut p = pair();
        let relayer = p.relayer;
        let locker = p.locker_address();
        let c1 = p.lock(relayer, 500).expect("lock");
        let mut r = Relayer::new();
        r.enqueue(c1);
        let out = r.drain(&mut p);
        assert!(out.iter().all(|d| d.result.is_ok()));
        // Burn half the wrapped and release it, interleaved with
        // a second lock/mint.
        let b1 = p.burn(locker, 200).expect("burn");
        let c2 = p.lock(relayer, 100).expect("lock 2");
        r.enqueue(b1);
        r.enqueue(c2);
        let out = r.drain(&mut p);
        assert!(out.iter().all(|d| d.result.is_ok()));
        assert_eq!(p.dest.state.bridge.minted_total.0, 400);
        assert_eq!(p.source.state.bridge.locked_total.0, 400);
        assert_eq!(p.source.state.bridge.released_total.0, 200);
        assert!(p.reconcile().balanced);
    }
}
