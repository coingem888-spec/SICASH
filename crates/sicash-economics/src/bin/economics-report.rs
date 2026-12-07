//! Print the Phase 5 economic simulation report: every scenario,
//! its headline numbers, and the acceptance invariants.
//!
//! Simulation only — nothing here issues tokens or moves real
//! balances. Run with: `cargo run -p sicash-economics --bin
//! economics-report`.

use sicash_economics::scenarios;

fn main() {
    println!("SICASH Phase 5 — economic simulation report");
    println!("(simulation only: modelled pools, no issuance, no real balances)");
    println!();
    println!(
        "{:<24} {:>6} {:>8} {:>8} {:>8} {:>7} {:>7} {:>5}",
        "scenario", "epochs", "points", "issued", "burned", "top-1%", "top-10%", "bits"
    );
    for r in scenarios::all() {
        println!(
            "{:<24} {:>6} {:>8} {:>8} {:>8} {:>6}.{}% {:>6}.{}% {:>5}",
            r.scenario,
            r.epochs.len(),
            r.total_points,
            r.total_issued,
            r.total_burned,
            r.top1_reward_share_per_mille / 10,
            r.top1_reward_share_per_mille % 10,
            r.top_decile_reward_share_per_mille / 10,
            r.top_decile_reward_share_per_mille % 10,
            r.final_difficulty_bits,
        );
    }
    println!();
    println!("Notes:");
    println!("- points: 1 verified solution = 1 point; issued: simulated rewards");
    println!("  distributed from the modelled epoch pools (supply reconciles");
    println!("  per settled epoch: issued + unissued == pool).");
    println!("- top-1% / top-10%: cumulative reward share of the largest earner");
    println!("  / top decile, in percent. bits: final difficulty (leading-zero bits).");
    println!("- See the crate tests for the acceptance invariants (supply");
    println!("  accounting, burn earns nothing, idle nodes cannot move");
    println!("  difficulty, bootstrap first-miner, dispute settlement).");
}
