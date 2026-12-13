//! `sicash-node` — the SICASH node command line.
//!
//! Phase 3 commands:
//! - `sicash-node --version` — print the version.
//! - `sicash-node init --datadir <path> [--genesis <file>]` —
//!   create a data directory, generate an Ed25519 node keypair,
//!   write a default config, and (if `--genesis` is given) copy
//!   the shared testnet genesis file into the data directory.
//! - `sicash-node run --datadir <path> [--config <path>]
//!   [--bootstrap <addr>]... [--run-secs <n>]
//!   [--until-height <n>] [--agent] [--rpc-addr <addr>]` — start
//!   the node: bind the listener, replay the chain log, drive
//!   the consensus engine, gossip with peers, finalize blocks,
//!   serve the operator RPC, and (with `--agent`) run the agent
//!   loop. Runs until killed, until `--run-secs` elapses, or
//!   until `--until-height` is reached.
//!
//! Phase 6 commands (the operator interface):
//! - `sicash-node signer --datadir <path> [--socket <path>]
//!   [--key-file <name>]` — run the external signer process:
//!   it holds the agent key and signs payloads for the local
//!   node/agent over a Unix socket. Runs until killed.
//! - `sicash-node transfer --datadir <path> --rpc <addr>
//!   --to <address-hex> --amount <n>` — sign and submit a
//!   transfer through the node's RPC.
//! - `sicash-node task-create --datadir <path> --rpc <addr>
//!   --kind <kind> [kind parameters]` — create a VCR task.
//! - `sicash-node claim-submit --datadir <path> --rpc <addr>
//!   --task <id-hex> (--evidence <hex> | --evidence-text <s>)`
//! - `sicash-node claim-verify --datadir <path> --rpc <addr>
//!   --claim <id-hex>`
//! - `sicash-node claim-dispute --datadir <path> --rpc <addr>
//!   --claim <id-hex> --reason reverification|copied`
//! - `sicash-node submit-tx --rpc <addr> --tx <signed-tx-hex>`
//!   — submit an already-signed transaction.
//! - `sicash-node status --rpc <addr>` — node status.
//! - `sicash-node account --rpc <addr> --address <hex>`
//! - `sicash-node points --rpc <addr> --address <hex>`
//! - `sicash-node task --rpc <addr> --id <hex>`
//! - `sicash-node task-list --rpc <addr> [--status open|closed]`
//! - `sicash-node claim --rpc <addr> --id <hex>`
//! - `sicash-node agent status --rpc <addr>` — agent runtime
//!   status (counters, last action, payout address).
//!
//! Phase 9 commands (the public testnet):
//! - `sicash-node faucet --datadir <path> --rpc <addr>
//!   --to <address-hex> [--amount <n>]` — drip TEST tokens
//!   from the faucet key (rate-limited, test-only; ADR-046).
//! - `sicash-node health --rpc <addr>` — node health: height,
//!   peers, uptime, seconds since the last block, healthy flag.
//!
//! Phase 10 commands:
//! - `sicash-node bond --datadir <path> [--key-file <name>]
//!   --rpc <addr> --amount <n>` — bond stake with the node's
//!   own key (the node key IS the validator identity) and join
//!   the validator set at the next height boundary (ADR-051).
//! - `sicash-node unbond --datadir <path> [--key-file <name>]
//!   --rpc <addr> --amount <n>` — start unbonding stake: it
//!   leaves voting power at once and matures after the
//!   unbonding delay (audit fix E-05).
//! - `sicash-node complete-unbond --datadir <path>
//!   [--key-file <name>] --rpc <addr>` — complete a matured
//!   unbond, returning the stake to the spendable balance
//!   (audit fix E-05).
//! - `sicash-node validator --rpc <addr> --address <hex>` —
//!   a validator's record: bonded stake and status.
//! - Every `--rpc <addr>` command also accepts
//!   `--rpc-socket <path>` to talk to a node whose RPC is
//!   bound to a Unix socket instead of TCP (ADR-050); giving
//!   both is refused. `run` accepts `--rpc-socket <path>` as
//!   well (it wins over the config's `rpc_socket`, and it is
//!   refused together with `--rpc-addr`).
//!
//! Phase 12 commands:
//! - `sicash-node mine --datadir <path> --rpc <addr>
//!   [--address <hex>] [--threads <n>] [--run-secs <n>]
//!   [--until-height <n>]` — the PoW mining surface
//!   (RandomX, ADR-061). `mine` is a DEMO by design (Phase 13):
//!   it validates its arguments, prints the mining
//!   configuration, and mines + verifies ONE solution for a
//!   candidate header — it never submits. The production
//!   mining path is `run` with mining enabled (ADR-081).
//! - `sicash-node status` additionally shows the epoch
//!   reward pool (scheduled, ADR-069/070/071), the
//!   transition height H and stake threshold S (ADR-080),
//!   and the PoW/PoS transition state as far as the RPC
//!   exposes it (ADR-081).
//!
//! Signing commands load a key from the data directory
//! (`--key-file`, default `node_key`) and sign locally; the RPC
//! itself never sees a private key (ADR-033). The nonce is read
//! from the RPC (`get_account` → `next_nonce`), so a command run
//! twice in a row uses consecutive nonces.
//!
//! Argument parsing is hand-rolled (no CLI dependency) to keep the
//! dependency set minimal; see ADR-005.

mod agent;
mod config;
mod faucet;
mod fork;
mod genesis;
mod gossip;
mod json;
mod keys;
mod node;
mod rpc;
mod signer;
mod store;
mod tiebreak;

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use agent::AgentConfig;
use config::{Config, ConfigError};
use genesis::{GenesisParams, TestnetGenesis};
use json::Json;
use keys::KeyError;
use node::{NodeError, RealNode};
use rpc::{rpc_call_target, RpcTarget};
use sicash_core::{
    from_hex, to_hex, Address, Amount, BlockHeader, DisputeReason, Hash, SignedTransaction,
    TaskParams, TaskSpec, Transaction, TxBody, VcrOp, DEV_CHAIN_ID, PROTOCOL_VERSION,
    PUBLIC_TESTNET_CHAIN_ID_4,
};
use sicash_networking::PeerAddress;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Default RPC address when `--rpc` is not given.
const DEFAULT_RPC_ADDR: &str = "127.0.0.1:9443";

fn print_usage() {
    println!(
        "sicash-node {VERSION} — SICASH node CLI (Phase 9)\n\
         \n\
         USAGE:\n\
         \x20   sicash-node --version\n\
         \x20   sicash-node init --datadir <path> [--chain-id <n>] [--genesis <file>] [--faucet]\n\
         \x20   sicash-node run --datadir <path> [--config <path>]\n\
         \x20       [--bootstrap <addr>]... [--run-secs <n>] [--until-height <n>]\n\
         \x20       [--agent] [--rpc-addr <addr>] [--rpc-socket <path>]\n\
         \x20   sicash-node signer --datadir <path> [--socket <path>] [--key-file <name>]\n\
         \x20   sicash-node faucet --datadir <path> [--key-file <name>] --rpc <addr>\n\
         \x20       --to <address-hex> [--amount <n>]\n\
         \x20   sicash-node health --rpc <addr>\n\
         \x20   sicash-node export-state --datadir <path> --height <n> --out <file>\n\
         \x20   sicash-node make-fork-genesis --snapshot <file> --chain-id <n> --out <file>\n\
         \x20   sicash-node verify-fork-genesis --genesis <file> --state-root <hex>\n\
         \x20       [--snapshot <file>]\n\
         \x20   sicash-node mine --datadir <path> --rpc <addr>\n\
         \x20       [--address <hex>] [--threads <n>] [--run-secs <n>]\n\
         \x20       [--until-height <n>]\n\
         \x20   sicash-node bond --datadir <path> [--key-file <name>] --rpc <addr>\n\
         \x20       --amount <n>\n\
         \x20   sicash-node unbond --datadir <path> [--key-file <name>] --rpc <addr>\n\
         \x20       --amount <n>\n\
         \x20   sicash-node complete-unbond --datadir <path> [--key-file <name>]\n\
         \x20       --rpc <addr>\n\
         \x20   sicash-node validator --rpc <addr> --address <hex>\n\
         \x20   sicash-node transfer --datadir <path> [--key-file <name>] --rpc <addr>\n\
         \x20       --to <address-hex> --amount <n>\n\
         \x20   sicash-node task-create --datadir <path> [--key-file <name>] --rpc <addr>\n\
         \x20       --kind <kind> [kind parameters]\n\
         \x20   sicash-node claim-submit --datadir <path> [--key-file <name>] --rpc <addr>\n\
         \x20       --task <id-hex> (--evidence <hex> | --evidence-text <text>)\n\
         \x20   sicash-node claim-verify --datadir <path> [--key-file <name>] --rpc <addr>\n\
         \x20       --claim <id-hex>\n\
         \x20   sicash-node claim-dispute --datadir <path> [--key-file <name>] --rpc <addr>\n\
         \x20       --claim <id-hex> --reason reverification|copied\n\
         \x20   sicash-node submit-tx --rpc <addr> --tx <signed-tx-hex>\n\
         \x20   sicash-node status --rpc <addr>\n\
         \x20   sicash-node account --rpc <addr> --address <hex>\n\
         \x20   sicash-node points --rpc <addr> --address <hex>\n\
         \x20   sicash-node task --rpc <addr> --id <hex>\n\
         \x20   sicash-node task-list --rpc <addr> [--status open|closed]\n\
         \x20   sicash-node claim --rpc <addr> --id <hex>\n\
         \x20   sicash-node tx --rpc <addr> --hash <hex>\n\
         \x20   sicash-node block --rpc <addr> (--height <n> | --hash <hex>)\n\
         \x20   sicash-node agent status --rpc <addr>\n\
         \x20   Every --rpc command also accepts --rpc-socket <path>\n\
         \x20   (Unix-socket RPC, ADR-050); giving both is refused.\n\
         \n\
         Task kinds for task-create:\n\
         \x20   hash-puzzle --target <hash-hex>\n\
         \x20   known-answer --function iter-hash|sum-squares|fibonacci --input-dec <n>\n\
         \x20       --expected-output <text>\n\
         \x20   benchmark --benchmark-id <n> --workload-hash <hex> --expected-score-hash <hex>\n\
         \x20   data-transform --input-hash <hex> --expected-output-hash <hex>\n\
         \x20   storage-retrieve --data-hash <hex> --size <n>\n\
         \x20   relay\n\
         \x20   ai-inference --model-hash <hex> --prompt-hash <hex>\n\
         \x20       --expected-output-hash <hex> --seed <n>\n\
         \n\
         Phase 6: `run` serves the operator RPC (loopback only,\n\
         no authentication — the machine boundary is the access\n\
         control, ADR-033) and, with `--agent`, runs the agent\n\
         loop. `--bootstrap` addresses are starting points only,\n\
         never authorities. `--run-secs` / `--until-height` are\n\
         for testing (the local testnet script uses them).\n\
         Signing commands load the key from the data directory;\n\
         the RPC never sees a private key.\n\
         \n\
         Phase 9: `init --chain-id` selects the chain (default\n\
         is the local dev chain). The public testnet chain id is\n\
         PUBLIC_TESTNET_CHAIN_ID_4 (see docs/testnet/JOIN.md);\n\
         `init --faucet` also generates a faucet keypair, and\n\
         `faucet` drips TEST tokens only, rate-limited (ADR-046).\n\
         `health` reports node liveness for monitoring (ADR-048).\n\
         \n\
         Phase 10: `bond` bonds stake with the node's own key;\n\
         the validator joins the active set at the next height\n\
         boundary (ADR-051). `run --rpc-socket <path>` (or\n\
         `rpc_socket` in the config) binds the RPC to a Unix\n\
         socket, mode 0600, instead of loopback TCP — the\n\
         socket's filesystem permissions are the boundary, and\n\
         there is no token file (ADR-050).\n\
         \n\
         Phase 12: `mine` is the PoW mining surface (RandomX,\n\
         ADR-061) — a DEMO by design (Phase 13): it mines and\n\
         verifies ONE solution for a candidate header and never\n\
         submits; the production mining path is `run` with\n\
         mining enabled (ADR-081). `status`\n\
         also shows the scheduled epoch reward pool\n\
         (ADR-069/070/071), the transition height H = 43,200\n\
         and stake threshold S = 100,000 (ADR-080), and the\n\
         PoW/PoS transition state as far as the RPC exposes\n\
         it; the bonded-stake total is shown as unknown until\n\
         the RPC exposes it (ADR-081).\n\
         \n\
         Phase D (ADR-095, fork tooling): `export-state` replays\n\
         a STOPPED node's chain log and writes a snapshot of the\n\
         state at a finalized height; `make-fork-genesis` builds\n\
         a fork genesis from that snapshot under a NEW chain id\n\
         (reusing the source chain id is refused); `verify-\n\
         fork-genesis` checks a genesis builds to exactly the\n\
         agreed state root. A fork is a community decision\n\
         (ADR-056) executed by operators, never by this binary\n\
         on a live chain: no command here starts a node, talks\n\
         to a peer, or touches a running chain."
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        None | Some("--help") | Some("-h") | Some("help") => {
            print_usage();
            ExitCode::SUCCESS
        }
        Some("--version") | Some("-V") => {
            println!("sicash-node {VERSION}");
            ExitCode::SUCCESS
        }
        Some("init") => match cmd_init(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("run") => match cmd_run(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        // Hidden subcommand (Q-19, ADR-054): the isolated-module
        // worker. The node re-executes itself with this subcommand
        // to run one foreign-module call in a separate process
        // (stdio IPC, parent-side budget enforcement). It reads
        // one framed request on stdin, runs one adapter call
        // against the builtin registry, writes one framed response
        // on stdout, and exits. Not a user command: it takes no
        // arguments and is only ever invoked by `IsolatedRunner`.
        Some("module-worker") => {
            sicash_core::modules::module_worker_main(sicash_core::modules::builtin_registry())
        }
        Some("signer") => match cmd_signer(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("transfer") => match cmd_transfer(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("faucet") => match cmd_faucet(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("health") => match cmd_health(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("export-state") => match cmd_export_state(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("make-fork-genesis") => match cmd_make_fork_genesis(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("verify-fork-genesis") => match cmd_verify_fork_genesis(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("mine") => match cmd_mine(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("bond") => match cmd_bond(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("unbond") => match cmd_unbond(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("complete-unbond") => match cmd_complete_unbond(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("validator") => match cmd_validator(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("task-create") => match cmd_task_create(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("claim-submit") => match cmd_claim_submit(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("claim-verify") => match cmd_claim_verify(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("claim-dispute") => match cmd_claim_dispute(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("submit-tx") => match cmd_submit_tx(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("status") => match cmd_status(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("account") => match cmd_account(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("points") => match cmd_points(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("task") => match cmd_task(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("task-list") => match cmd_task_list(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("claim") => match cmd_claim(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("tx") => match cmd_tx(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("block") => match cmd_block(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("agent") => match cmd_agent(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some(other) => {
            eprintln!("error: unknown command '{other}'");
            print_usage();
            ExitCode::from(2)
        }
    }
}

/// Errors that abort a command with a message on stderr.
#[derive(Debug)]
enum CmdError {
    Usage(String),
    Failure(String),
}

impl std::fmt::Display for CmdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CmdError::Usage(m) | CmdError::Failure(m) => f.write_str(m),
        }
    }
}

impl From<ConfigError> for CmdError {
    fn from(e: ConfigError) -> Self {
        CmdError::Failure(e.to_string())
    }
}

impl From<KeyError> for CmdError {
    fn from(e: KeyError) -> Self {
        CmdError::Failure(e.to_string())
    }
}

impl From<NodeError> for CmdError {
    fn from(e: NodeError) -> Self {
        CmdError::Failure(e.to_string())
    }
}

impl From<std::io::Error> for CmdError {
    fn from(e: std::io::Error) -> Self {
        CmdError::Failure(e.to_string())
    }
}

impl From<agent::AgentConfigError> for CmdError {
    fn from(e: agent::AgentConfigError) -> Self {
        CmdError::Failure(e.to_string())
    }
}

impl From<signer::SignerError> for CmdError {
    fn from(e: signer::SignerError) -> Self {
        CmdError::Failure(e.to_string())
    }
}

/// Parse `--name value` flags from `args`. Unknown flags are errors.
/// A flag may appear more than once (e.g. `--bootstrap`); use
/// `flags_all` to collect every value.
fn parse_flags(args: &[String], allowed: &[&str]) -> Result<Vec<(String, String)>, CmdError> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let flag = &args[i];
        let name = flag
            .strip_prefix("--")
            .ok_or_else(|| CmdError::Usage(format!("expected a --flag, got '{flag}'")))?;
        if !allowed.contains(&name) {
            return Err(CmdError::Usage(format!("unknown flag '--{name}'")));
        }
        let value = args
            .get(i + 1)
            .ok_or_else(|| CmdError::Usage(format!("flag '--{name}' needs a value")))?;
        out.push((name.to_string(), value.clone()));
        i += 2;
    }
    Ok(out)
}

fn flag<'a>(flags: &'a [(String, String)], name: &str) -> Option<&'a str> {
    flags
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

fn flags_all<'a>(flags: &'a [(String, String)], name: &str) -> Vec<&'a str> {
    flags
        .iter()
        .filter(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
        .collect()
}

/// Split out a boolean `--name` flag (present or not) from
/// `args`, returning the flag's presence and the remaining args
/// (for `parse_flags`, which only handles `--name value` pairs).
fn take_bool_flag(args: &[String], name: &str) -> (bool, Vec<String>) {
    let mut present = false;
    let mut rest = Vec::new();
    for a in args {
        if a == &format!("--{name}") {
            present = true;
        } else {
            rest.push(a.clone());
        }
    }
    (present, rest)
}

/// Parse a 32-byte hex value (address, hash, task/claim id).
fn parse_hex32(value: &str, what: &str) -> Result<[u8; 32], CmdError> {
    let bytes = from_hex(value).map_err(|e| CmdError::Usage(format!("{what} is not hex: {e}")))?;
    if bytes.len() != 32 {
        return Err(CmdError::Usage(format!(
            "{what} must be 32 bytes, found {}",
            bytes.len()
        )));
    }
    Ok(bytes.try_into().unwrap())
}

/// `init`: create the data directory, generate keys, write config,
/// and (optionally) install a shared genesis file.
fn cmd_init(args: &[String]) -> Result<(), CmdError> {
    let (faucet_enabled, args) = take_bool_flag(args, "faucet");
    let flags = parse_flags(&args, &["datadir", "genesis", "chain-id"])?;
    let datadir = flag(&flags, "datadir")
        .ok_or_else(|| CmdError::Usage("init requires --datadir <path>".to_string()))?;
    let datadir = PathBuf::from(datadir);
    // Phase 9: `--chain-id` selects the chain (default: the local
    // dev chain). The public testnet uses
    // `PUBLIC_TESTNET_CHAIN_ID_4`; see docs/testnet/JOIN.md.
    let chain_id = match flag(&flags, "chain-id") {
        Some(v) => v.parse::<u64>().map_err(|_| {
            CmdError::Usage(format!("--chain-id '{v}' is not a non-negative integer"))
        })?,
        None => DEV_CHAIN_ID,
    };
    if chain_id == 0 {
        return Err(CmdError::Usage(
            "init requires a nonzero --chain-id".to_string(),
        ));
    }

    let config_path = datadir.join("config.toml");
    let key_path = datadir.join("node_key");
    let pub_path = datadir.join("node_key.pub");
    let genesis_path = datadir.join("genesis.txt");
    let agent_key_path = datadir.join("agent_key");
    let agent_pub_path = datadir.join("agent_key.pub");
    let agent_cfg_path = datadir.join("agent.toml");
    let faucet_key_path = datadir.join("faucet_key");
    let faucet_pub_path = datadir.join("faucet_key.pub");
    if config_path.exists()
        || key_path.exists()
        || pub_path.exists()
        || genesis_path.exists()
        || agent_key_path.exists()
        || agent_pub_path.exists()
        || agent_cfg_path.exists()
        || (faucet_enabled && (faucet_key_path.exists() || faucet_pub_path.exists()))
    {
        return Err(CmdError::Failure(format!(
            "datadir {} is already initialized; refusing to overwrite",
            datadir.display()
        )));
    }
    fs::create_dir_all(&datadir)?;

    let kp = keys::generate_keypair()?;
    keys::write_secret_key(&key_path, &kp.secret_seed)?;
    keys::write_public_key(&pub_path, &kp.public_key)?;

    // Phase 6: the agent gets its own keypair and config. Node
    // identity, agent identity, and payout address are separate
    // (master plan §2.6); the agent key is never the node key.
    let akp = keys::generate_keypair()?;
    keys::write_secret_key(&agent_key_path, &akp.secret_seed)?;
    keys::write_public_key(&agent_pub_path, &akp.public_key)?;
    AgentConfig::default_for().save(&agent_cfg_path)?;

    // Phase 9: the faucet gets its own keypair too. The faucet
    // key is never the node key or the agent key; the faucet
    // account is an ordinary account funded in the testnet
    // genesis (ADR-046), with no protocol privilege.
    let faucet_address = if faucet_enabled {
        let fkp = keys::generate_keypair()?;
        keys::write_secret_key(&faucet_key_path, &fkp.secret_seed)?;
        keys::write_public_key(&faucet_pub_path, &fkp.public_key)?;
        Some(keys::address_from_pubkey(&fkp.public_key))
    } else {
        None
    };

    let cfg = Config::default_for(chain_id);
    cfg.save(&config_path)?;

    // A shared genesis file, if given, is validated now (it must
    // match the config chain id and must build a state) and copied
    // into the data directory. Every node of one testnet installs
    // the same file, so every node builds the identical initial
    // state.
    if let Some(genesis_src) = flag(&flags, "genesis") {
        let (g, params) = TestnetGenesis::load_with_params(&PathBuf::from(genesis_src))
            .map_err(|e| CmdError::Failure(format!("genesis file: {e}")))?;
        if g.chain_id != cfg.chain_id {
            return Err(CmdError::Failure(format!(
                "genesis chain_id {} does not match config chain_id {}",
                g.chain_id, cfg.chain_id
            )));
        }
        g.into_state()
            .map_err(|e| CmdError::Failure(format!("genesis does not build: {e}")))?;
        fs::copy(genesis_src, &genesis_path)?;
        println!(
            "genesis:   {} ({} validators)",
            genesis_path.display(),
            g.validators.len()
        );
        // Phase 12 (ADR-081): the genesis file records the
        // decided parameters (epoch, emission, transition,
        // burn, windows). They are recorded here, not yet
        // applied by the state machine — see genesis.rs.
        println!(
            "genesis params: epoch {} blocks, pool {}/epoch, halving {} epochs, burn {}/solution, transition H={} / S={}, min bond {}, cap {}",
            params.epoch_length_blocks,
            params.initial_pool_per_epoch,
            params.halving_interval_epochs,
            params.burn_per_solution,
            params.transition_height,
            params.transition_stake_threshold,
            params.minimum_bond,
            params.validator_cap,
        );
    }

    let node_id = keys::node_id(&kp.public_key);
    let address = keys::address_from_pubkey(&kp.public_key);
    let agent_address = keys::address_from_pubkey(&akp.public_key);
    println!(
        "initialized SICASH node data directory: {}",
        datadir.display()
    );
    println!("node id:   {}", node_id.to_hex());
    println!("address:   {}", address.to_hex());
    println!("public key: {}", to_hex(&kp.public_key));
    println!("agent address: {}", agent_address.to_hex());
    if let Some(faucet) = faucet_address {
        println!("faucet address: {}", faucet.to_hex());
        println!("faucet key:      {}", faucet_key_path.display());
        println!("NOTE: fund the faucet address in the testnet genesis before it can drip (see docs/testnet/FAUCET.md).");
    }
    println!("agent config:  {}", agent_cfg_path.display());
    println!("config:    {}", config_path.display());
    println!("chain_id:  {chain_id} (public testnet: {PUBLIC_TESTNET_CHAIN_ID_4})");
    println!("NOTE: the secret keys are stored in 'node_key' and 'agent_key' (mode 0600). Never share them.");
    Ok(())
}

/// `run`: load configuration and keys, then start the node loop.
fn cmd_run(args: &[String]) -> Result<(), CmdError> {
    let (agent_enabled, args) = take_bool_flag(args, "agent");
    // Phase 13: mining is ON by default in PoW mode;
    // `--no-mine` disables it (the node still validates and
    // votes). The testnet script runs nodes 1–3 with it.
    let (no_mine, args) = take_bool_flag(&args, "no-mine");
    let flags = parse_flags(
        &args,
        &[
            "datadir",
            "config",
            "bootstrap",
            "run-secs",
            "until-height",
            "rpc-addr",
            "rpc-socket",
        ],
    )?;
    let datadir = flag(&flags, "datadir")
        .ok_or_else(|| CmdError::Usage("run requires --datadir <path>".to_string()))?;
    let datadir = PathBuf::from(datadir);
    let config_path = match flag(&flags, "config") {
        Some(p) => PathBuf::from(p),
        None => datadir.join("config.toml"),
    };

    if !config_path.exists() {
        return Err(CmdError::Failure(format!(
            "config file not found: {} (run `sicash-node init --datadir {}` first)",
            config_path.display(),
            datadir.display()
        )));
    }
    let cfg = Config::load(&config_path)?;
    cfg.validate()?;

    // Validate the listen address format via the networking crate's
    // parser (single source of truth for address syntax).
    sicash_networking::PeerAddress::parse(&cfg.listen_addr).map_err(|e| {
        CmdError::Failure(format!("invalid listen_addr '{}': {e}", cfg.listen_addr))
    })?;

    // RPC transport (Phase 10, ADR-050): a Unix socket or
    // loopback TCP, never both at once.
    // - `--rpc-socket <path>` (flag) wins over the config's
    //   `rpc_socket`; `--rpc-addr <addr>` (flag) wins over the
    //   config's `rpc_addr`.
    // - Giving both flags is refused as ambiguous: the operator
    //   must say which transport the node serves.
    // - A socket means the TCP listener is not started at all:
    //   the socket's filesystem permissions (0600) are the
    //   boundary, and the loopback check below is skipped.
    if flag(&flags, "rpc-addr").is_some() && flag(&flags, "rpc-socket").is_some() {
        return Err(CmdError::Usage(
            "--rpc-addr and --rpc-socket are alternatives; give one".to_string(),
        ));
    }
    let rpc_socket: Option<PathBuf> = match flag(&flags, "rpc-socket") {
        Some(p) => Some(PathBuf::from(p)),
        None => {
            if flag(&flags, "rpc-addr").is_some() {
                None
            } else {
                cfg.rpc_socket.clone().map(PathBuf::from)
            }
        }
    };
    let rpc_addr = match &rpc_socket {
        Some(_) => cfg.rpc_addr.clone(),
        None => {
            // RPC address: the flag wins over the config. It must
            // be loopback-only (ADR-033) — a non-loopback address
            // is refused, not silently bound.
            let rpc_addr = flag(&flags, "rpc-addr")
                .unwrap_or(&cfg.rpc_addr)
                .to_string();
            sicash_networking::PeerAddress::parse(&rpc_addr)
                .map_err(|e| CmdError::Failure(format!("invalid rpc-addr '{rpc_addr}': {e}")))?;
            if !rpc::is_loopback_addr(&rpc_addr) {
                return Err(CmdError::Failure(format!(
                    "rpc-addr '{rpc_addr}' is not loopback-only (127.0.0.1 or ::1); refusing to expose the unauthenticated RPC (ADR-033)"
                )));
            }
            rpc_addr
        }
    };

    let key_path = cfg.key_path(&datadir);
    if !key_path.exists() {
        return Err(CmdError::Failure(format!(
            "node key file not found: {}",
            key_path.display()
        )));
    }
    let seed = keys::read_secret_key(&key_path)?;
    let signing = ed25519_dalek::SigningKey::from_bytes(&seed);

    // Bootstrap addresses: config file first, then CLI flags
    // (dedup, in order). They are starting points only.
    let mut bootstrap: Vec<PeerAddress> = Vec::new();
    for addr in cfg
        .bootstrap
        .iter()
        .map(|s| s.as_str())
        .chain(flags_all(&flags, "bootstrap"))
    {
        let parsed = PeerAddress::parse(addr)
            .map_err(|e| CmdError::Failure(format!("invalid bootstrap address '{addr}': {e}")))?;
        if !bootstrap.contains(&parsed) {
            bootstrap.push(parsed);
        }
    }

    let run_secs = match flag(&flags, "run-secs") {
        Some(v) => Some(v.parse::<u64>().map_err(|_| {
            CmdError::Usage(format!("--run-secs '{v}' is not a non-negative integer"))
        })?),
        None => None,
    };
    let until_height = match flag(&flags, "until-height") {
        Some(v) => Some(v.parse::<u64>().map_err(|_| {
            CmdError::Usage(format!(
                "--until-height '{v}' is not a non-negative integer"
            ))
        })?),
        None => None,
    };

    let mut node = RealNode::open(
        datadir,
        &cfg,
        signing,
        bootstrap,
        until_height,
        run_secs,
        rpc_addr,
        rpc_socket,
        agent_enabled,
        // Phase 13: mining is ON by default; `--no-mine`
        // disables it.
        !no_mine,
    )?;
    node.run()?;
    Ok(())
}

/// `signer`: run the external signer process (Phase 6, ADR-034).
/// Loads the key file and serves signing requests on a Unix
/// socket until killed.
fn cmd_signer(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["datadir", "socket", "key-file"])?;
    let datadir = flag(&flags, "datadir")
        .ok_or_else(|| CmdError::Usage("signer requires --datadir <path>".to_string()))?;
    let datadir = PathBuf::from(datadir);
    let key_file = flag(&flags, "key-file").unwrap_or("agent_key");
    let socket = match flag(&flags, "socket") {
        Some(p) => PathBuf::from(p),
        None => datadir.join("signer.sock"),
    };
    signer::run_signer_server(&datadir.join(key_file), &socket)?;
    Ok(())
}

// --- RPC helpers for the signing commands -------------------------

/// The RPC target for a command (Phase 10, ADR-050): `--rpc`
/// (loopback TCP, the default) or `--rpc-socket` (a Unix
/// socket). Giving both is refused as ambiguous.
fn rpc_target(flags: &[(String, String)]) -> Result<RpcTarget, CmdError> {
    match (flag(flags, "rpc"), flag(flags, "rpc-socket")) {
        (Some(_), Some(_)) => Err(CmdError::Usage(
            "--rpc and --rpc-socket are alternatives; give one".to_string(),
        )),
        (_, Some(path)) => Ok(RpcTarget::unix(&PathBuf::from(path))),
        (Some(addr), None) => Ok(RpcTarget::tcp(addr)),
        (None, None) => Ok(RpcTarget::tcp(DEFAULT_RPC_ADDR)),
    }
}

/// The chain id of the node at `rpc` (from `node_status`).
fn rpc_chain_id(rpc: &RpcTarget) -> Result<u64, CmdError> {
    let status =
        rpc_call_target(rpc, "node_status", Json::Obj(vec![])).map_err(CmdError::Failure)?;
    status
        .get("chain_id")
        .and_then(Json::as_u64)
        .ok_or_else(|| CmdError::Failure("node_status returned no chain_id".to_string()))
}

/// The next nonce for `address` at `rpc` (from `get_account` →
/// `next_nonce`, which fills a gap left by a pruned transaction).
fn rpc_next_nonce(rpc: &RpcTarget, address: &Address) -> Result<u64, CmdError> {
    let acc = rpc_call_target(
        rpc,
        "get_account",
        Json::obj(vec![("address", Json::Str(address.to_hex()))]),
    )
    .map_err(CmdError::Failure)?;
    if acc.get("exists").and_then(Json::as_bool) != Some(true) {
        return Err(CmdError::Failure(format!(
            "account {address} does not exist on this chain (it must be funded first)"
        )));
    }
    acc.get("next_nonce")
        .and_then(Json::as_u64)
        .ok_or_else(|| CmdError::Failure("get_account returned no next_nonce".to_string()))
}

/// Load the signing key for a command from the data directory.
fn load_signing_key(
    datadir: &PathBuf,
    key_file: &str,
) -> Result<ed25519_dalek::SigningKey, CmdError> {
    let key_path = datadir.join(key_file);
    if !key_path.exists() {
        return Err(CmdError::Failure(format!(
            "key file not found: {}",
            key_path.display()
        )));
    }
    let seed = keys::read_secret_key(&key_path)?;
    Ok(ed25519_dalek::SigningKey::from_bytes(&seed))
}

/// Build a transaction, sign it with the data directory's key,
/// and submit it through the RPC. Prints the transaction hash.
fn sign_and_submit(
    datadir: &PathBuf,
    key_file: &str,
    rpc: &RpcTarget,
    body: TxBody,
) -> Result<Hash, CmdError> {
    sign_and_submit_with_pubkey(datadir, key_file, rpc, |_| body)
}

/// Like `sign_and_submit`, but the body is built from the
/// signing key's public key — for transactions whose body
/// carries the key itself (the `bond` transaction, ADR-051).
fn sign_and_submit_with_pubkey(
    datadir: &PathBuf,
    key_file: &str,
    rpc: &RpcTarget,
    build: impl FnOnce(&[u8; 32]) -> TxBody,
) -> Result<Hash, CmdError> {
    let signing = load_signing_key(datadir, key_file)?;
    let public_key = signing.verifying_key().to_bytes();
    let sender = Address::from_pubkey(&public_key);
    let chain_id = rpc_chain_id(rpc)?;
    let nonce = rpc_next_nonce(rpc, &sender)?;
    let tx = Transaction {
        sender,
        nonce,
        memo: Vec::new(),
        body: build(&public_key),
    };
    let stx = SignedTransaction::sign(chain_id, tx, &signing);
    let hash = stx.hash();
    let result = rpc_call_target(
        rpc,
        "submit_tx",
        Json::obj(vec![("tx", Json::Str(to_hex(&stx.encode())))]),
    )
    .map_err(CmdError::Failure)?;
    println!("tx_hash: {}", hash.to_hex());
    println!(
        "status:  {}",
        result
            .get("status")
            .and_then(Json::as_str)
            .unwrap_or("accepted")
    );
    Ok(hash)
}

/// Common flags for the signing commands: datadir, key-file,
/// rpc, rpc-socket.
fn signing_flags(args: &[String], extra: &[&str]) -> Result<Vec<(String, String)>, CmdError> {
    let mut allowed = vec!["datadir", "key-file", "rpc", "rpc-socket"];
    allowed.extend_from_slice(extra);
    parse_flags(args, &allowed)
}

fn signing_datadir(flags: &[(String, String)]) -> Result<PathBuf, CmdError> {
    flag(flags, "datadir")
        .map(PathBuf::from)
        .ok_or_else(|| CmdError::Usage("this command requires --datadir <path>".to_string()))
}

fn signing_key_file(flags: &[(String, String)]) -> &str {
    flag(flags, "key-file").unwrap_or("node_key")
}

/// `transfer`: sign and submit a value transfer.
fn cmd_transfer(args: &[String]) -> Result<(), CmdError> {
    let flags = signing_flags(args, &["to", "amount"])?;
    let datadir = signing_datadir(&flags)?;
    let rpc = rpc_target(&flags)?;
    let to = flag(&flags, "to")
        .ok_or_else(|| CmdError::Usage("transfer requires --to <address-hex>".to_string()))?;
    let to = Address(parse_hex32(to, "recipient address")?);
    let amount = flag(&flags, "amount")
        .ok_or_else(|| CmdError::Usage("transfer requires --amount <n>".to_string()))?;
    let amount = amount.parse::<u128>().map_err(|_| {
        CmdError::Usage(format!("--amount '{amount}' is not a non-negative integer"))
    })?;
    sign_and_submit(
        &datadir,
        signing_key_file(&flags),
        &rpc,
        TxBody::Transfer {
            recipient: to,
            amount: Amount(amount),
        },
    )?;
    Ok(())
}

/// `faucet`: drip TEST tokens from the faucet key to an
/// address (Phase 9, ADR-046). The transfer is an ordinary
/// signed transfer through the RPC — the same path any
/// operator uses — and is recorded in `faucet-state.txt` only
/// after the mempool accepts it, so a failed submit never
/// consumes the recipient's cooldown. The whole load → decide
/// → submit → record → save sequence runs under the exclusive
/// faucet file lock (ADR-118), so concurrent drips — the
/// faucet service plus a manual operator drip — serialise
/// instead of both passing `decide` against the same state.
/// No `--json` flag: `sign_and_submit` already prints
/// `tx_hash: <hex>` and `status: <…>` lines (ADR-118), which
/// the faucet service parses.
fn cmd_faucet(args: &[String]) -> Result<(), CmdError> {
    let flags = signing_flags(args, &["to", "amount"])?;
    let datadir = signing_datadir(&flags)?;
    let rpc = rpc_target(&flags)?;
    let to = flag(&flags, "to")
        .ok_or_else(|| CmdError::Usage("faucet requires --to <address-hex>".to_string()))?;
    let to_addr = Address(parse_hex32(to, "recipient address")?);
    let amount = match flag(&flags, "amount") {
        Some(v) => v.parse::<u128>().map_err(|_| {
            CmdError::Usage(format!("--amount '{v}' is not a non-negative integer"))
        })?,
        None => faucet::FAUCET_DEFAULT_AMOUNT,
    };
    let key_file = flag(&flags, "key-file").unwrap_or("faucet_key");
    let state_path = faucet::FaucetState::path_in(&datadir);
    // ADR-118: hold the exclusive faucet lock from here until
    // the function returns, so load → decide → submit →
    // record → save is one serialised sequence across processes.
    let _faucet_lock = faucet::FaucetLock::acquire(&datadir)
        .map_err(|e| CmdError::Failure(format!("faucet lock: {e}")))?;
    let mut state = faucet::FaucetState::load(&state_path)
        .map_err(|e| CmdError::Failure(format!("faucet state: {e}")))?;
    let now = node::unix_now();
    state
        .decide(&to_addr.to_hex(), amount, now)
        .map_err(|e| CmdError::Failure(e.to_string()))?;
    sign_and_submit(
        &datadir,
        key_file,
        &rpc,
        TxBody::Transfer {
            recipient: to_addr,
            amount: Amount(amount),
        },
    )?;
    // Only a mempool-accepted drip consumes the cooldown.
    state.record(&to_addr.to_hex(), amount, now);
    state
        .save(&state_path, now)
        .map_err(|e| CmdError::Failure(format!("faucet state: {e}")))?;
    println!(
        "faucet: dripped {amount} TEST tokens to {}",
        to_addr.to_hex()
    );
    println!("faucet: TEST tokens are worthless by design; see docs/testnet/FAUCET.md");
    Ok(())
}

/// `bond`: bond stake with the node's own key (Phase 10,
/// ADR-051). The bond transaction is signed locally (the node
/// key IS the validator identity: its public key derives the
/// validator address) and submitted through the RPC. Submit to
/// a proposing node: a bond sent to a node that never proposes
/// is never included — there is no mempool gossip (ADR-036) —
/// so `--rpc` may point at any node, not just the local one.
/// The validator joins the active set at the next height
/// boundary (ADR-014); check with `validator`.
fn cmd_bond(args: &[String]) -> Result<(), CmdError> {
    let flags = signing_flags(args, &["amount"])?;
    let datadir = signing_datadir(&flags)?;
    let rpc = rpc_target(&flags)?;
    let amount = flag(&flags, "amount")
        .ok_or_else(|| CmdError::Usage("bond requires --amount <n>".to_string()))?;
    let amount = amount.parse::<u128>().map_err(|_| {
        CmdError::Usage(format!("--amount '{amount}' is not a non-negative integer"))
    })?;
    if amount == 0 {
        return Err(CmdError::Usage(
            "bond requires --amount <n> greater than zero".to_string(),
        ));
    }
    sign_and_submit_with_pubkey(&datadir, signing_key_file(&flags), &rpc, |pubkey| {
        TxBody::Bond {
            pubkey: *pubkey,
            amount: Amount(amount),
        }
    })?;
    println!("bonded: {amount}");
    println!("NOTE: the validator joins the active set at the next height boundary (ADR-014); check with `sicash-node validator --address <address>`.");
    Ok(())
}

/// `unbond`: start unbonding stake with the node's own key
/// (audit fix E-05). The unbond transaction is signed locally
/// and submitted through the RPC, like `bond`. The amount
/// leaves voting power as soon as the transaction applies and
/// matures after the unbonding delay (2 epochs, ADR-079);
/// only one unbond may be pending at a time. Submit to a
/// proposing node (no mempool gossip, ADR-036). A miner whose
/// rewards auto-bonded may hold no account yet — the unbond
/// transaction is admitted for a validator record alone and
/// creates the account.
fn cmd_unbond(args: &[String]) -> Result<(), CmdError> {
    let flags = signing_flags(args, &["amount"])?;
    let datadir = signing_datadir(&flags)?;
    let rpc = rpc_target(&flags)?;
    let amount = flag(&flags, "amount")
        .ok_or_else(|| CmdError::Usage("unbond requires --amount <n>".to_string()))?;
    let amount = amount.parse::<u128>().map_err(|_| {
        CmdError::Usage(format!("--amount '{amount}' is not a non-negative integer"))
    })?;
    if amount == 0 {
        return Err(CmdError::Usage(
            "unbond requires --amount <n> greater than zero".to_string(),
        ));
    }
    sign_and_submit(
        &datadir,
        signing_key_file(&flags),
        &rpc,
        TxBody::Unbond {
            amount: Amount(amount),
        },
    )?;
    println!("unbonding: {amount}");
    println!("NOTE: the amount leaves voting power when the transaction applies and matures after the unbonding delay (2 epochs, ADR-079); then run `sicash-node complete-unbond`. Check with `sicash-node validator --address <address>`.");
    Ok(())
}

/// `complete-unbond`: complete a matured unbond with the
/// node's own key (audit fix E-05), returning the locked
/// amount to the spendable balance. Signed locally and
/// submitted through the RPC, like `bond`. Fails in the state
/// machine when no unbond is pending or it has not matured
/// yet; check maturity with `sicash-node validator`.
fn cmd_complete_unbond(args: &[String]) -> Result<(), CmdError> {
    let flags = signing_flags(args, &[])?;
    let datadir = signing_datadir(&flags)?;
    let rpc = rpc_target(&flags)?;
    sign_and_submit(
        &datadir,
        signing_key_file(&flags),
        &rpc,
        TxBody::CompleteUnbond,
    )?;
    println!("unbond completed: the matured amount returns to the spendable balance when the transaction applies; check with `sicash-node account --address <address>`.");
    Ok(())
}

/// `validator`: print a validator's record (Phase 10,
/// ADR-051) — bonded/unbonding stake and derived status.
fn cmd_validator(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["rpc", "rpc-socket", "address"])?;
    let rpc = rpc_target(&flags)?;
    let address = flag(&flags, "address")
        .ok_or_else(|| CmdError::Usage("validator requires --address <hex>".to_string()))?;
    let address = Address(parse_hex32(address, "validator address")?);
    let v = rpc_call_target(
        &rpc,
        "get_validator",
        Json::obj(vec![("address", Json::Str(address.to_hex()))]),
    )
    .map_err(CmdError::Failure)?;
    print_kv(
        "address",
        v.get("address").and_then(Json::as_str).unwrap_or("?"),
    );
    print_kv(
        "pubkey",
        v.get("pubkey").and_then(Json::as_str).unwrap_or("?"),
    );
    print_kv(
        "bonded_stake",
        v.get("bonded_stake").and_then(Json::as_str).unwrap_or("?"),
    );
    print_kv(
        "unbonding_stake",
        v.get("unbonding_stake")
            .and_then(Json::as_str)
            .unwrap_or("?"),
    );
    print_kv(
        "unbonding_complete_epoch",
        &v.get("unbonding_complete_epoch")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "-".to_string()),
    );
    print_kv(
        "bonded_epoch",
        &v.get("bonded_epoch")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    print_kv(
        "status",
        v.get("status").and_then(Json::as_str).unwrap_or("?"),
    );
    Ok(())
}

/// The PoW→PoS transition state (ADR-063/080) as far as it
/// can be determined from the values the CLI actually has.
/// The hybrid trigger fires on the EARLIER of bonded stake
/// reaching S or height reaching H. With the bonded total
/// unknown (`None` — the RPC does not expose it yet), only
/// the height half can be decided; the stake half is reported
/// as unknown, never assumed to be below S.
fn transition_state(height: u64, bonded_stake: Option<u128>) -> String {
    let params = GenesisParams::decided();
    if height >= params.transition_height {
        return format!("pos (height H={} reached)", params.transition_height);
    }
    match bonded_stake {
        Some(b) if b >= params.transition_stake_threshold as u128 => format!(
            "pos (bonded stake {b} reached S={})",
            params.transition_stake_threshold
        ),
        Some(b) => format!(
            "pow (height {height}/{}; bonded {b}/{})",
            params.transition_height, params.transition_stake_threshold
        ),
        None => format!(
            "pow (height {height}/{}; bonded stake unknown)",
            params.transition_height
        ),
    }
}

/// Parsed `mine` arguments (Phase 12, ADR-081).
struct MineArgs {
    datadir: PathBuf,
    rpc: RpcTarget,
    /// Miner (payout / auto-bond) address. Defaults to the
    /// node key's address (ADR-064: PoW rewards auto-bond to
    /// the miner, so the miner IS the validator identity,
    /// exactly as `bond` uses the node key).
    address: Option<Address>,
    /// RandomX worker threads. Defaults to the machine's
    /// parallelism.
    threads: usize,
    /// Demo target in leading zero bits (Phase 12): the
    /// RandomX target is `2^(256 - target_bits)`. Default 8
    /// (~256 hashes expected at ~130 ms/hash light mode).
    /// A real block's target comes from the DAA, not this flag.
    target_bits: u32,
    run_secs: Option<u64>,
    until_height: Option<u64>,
}

fn parse_mine_args(args: &[String]) -> Result<MineArgs, CmdError> {
    let flags = parse_flags(
        args,
        &[
            "datadir",
            "rpc",
            "rpc-socket",
            "address",
            "threads",
            "target-bits",
            "run-secs",
            "until-height",
        ],
    )?;
    let datadir = signing_datadir(&flags)?;
    let rpc = rpc_target(&flags)?;
    let address = match flag(&flags, "address") {
        Some(hex) => Some(Address(parse_hex32(hex, "miner address")?)),
        None => None,
    };
    let threads = match flag(&flags, "threads") {
        Some(v) => {
            let n = v.parse::<usize>().map_err(|_| {
                CmdError::Usage(format!("--threads '{v}' is not a non-negative integer"))
            })?;
            if n == 0 {
                return Err(CmdError::Usage("--threads must be at least 1".to_string()));
            }
            n
        }
        None => std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1),
    };
    let target_bits = match flag(&flags, "target-bits") {
        Some(v) => {
            let n = v.parse::<u32>().map_err(|_| {
                CmdError::Usage(format!("--target-bits '{v}' is not a non-negative integer"))
            })?;
            if !(1..=32).contains(&n) {
                return Err(CmdError::Usage(
                    "--target-bits must be between 1 and 32".to_string(),
                ));
            }
            n
        }
        None => 8,
    };
    let run_secs = match flag(&flags, "run-secs") {
        Some(v) => Some(v.parse::<u64>().map_err(|_| {
            CmdError::Usage(format!("--run-secs '{v}' is not a non-negative integer"))
        })?),
        None => None,
    };
    let until_height = match flag(&flags, "until-height") {
        Some(v) => Some(v.parse::<u64>().map_err(|_| {
            CmdError::Usage(format!(
                "--until-height '{v}' is not a non-negative integer"
            ))
        })?),
        None => None,
    };
    Ok(MineArgs {
        datadir,
        rpc,
        address,
        threads,
        target_bits,
        run_secs,
        until_height,
    })
}

/// `mine`: the PoW mining surface (Phase 12, ADR-081).
/// Validates its arguments, resolves the miner address (the
/// `--address` flag, or the node key's address by default)
/// and the chain id from the RPC, prints the mining
/// configuration, then mines a DEMO solution with the real
/// RandomX implementation (`sicash-pow`) against a candidate
/// header for the tip+1 (ADR-061/081/088). The demo is honest
/// about its limits: the candidate header's `prev_hash` is
/// zero and its `tx_root` is empty (the RPC does not expose
/// the tip block hash), so the solution is NOT submittable.
/// It stays a DEMO in Phase 13: the production path is `run`
/// with mining enabled (the node prepares real jobs from its
/// tip and mempool and proposes mined blocks itself). A
/// separate process submitting would race the node's own
/// mining, so this command never submits. It MUST NOT print
/// anything about hashes or rewards beyond the demo it
/// actually ran.
fn cmd_mine(args: &[String]) -> Result<(), CmdError> {
    let m = parse_mine_args(args)?;
    let chain_id = rpc_chain_id(&m.rpc)?;
    let address = match m.address {
        Some(a) => a,
        None => {
            let signing = load_signing_key(&m.datadir, "node_key")?;
            Address::from_pubkey(&signing.verifying_key().to_bytes())
        }
    };
    let params = GenesisParams::decided();
    println!("mining: RandomX PoW (ADR-061), 60 s blocks (ADR-062)");
    println!("chain_id: {chain_id}");
    println!("miner address: {}", address.to_hex());
    println!("threads: {} (the demo miner is single-threaded; the flag is accepted for forward compatibility)", m.threads);
    println!("block target: 60 s; DAA F=600 s + ASERT-20m; genesis difficulty D=1 (ADR-062)");
    println!(
        "transition: H={} blocks / S={} bonded (ADR-080); rewards auto-bond (ADR-064)",
        params.transition_height, params.transition_stake_threshold
    );
    if let Some(secs) = m.run_secs {
        println!("run_secs: {secs}");
    }
    if let Some(h) = m.until_height {
        println!("until_height: {h} (accepted; the demo mines a single candidate — continuous mining needs the block-production path)");
    }
    // Phase 12 (ADR-081): the demo miner. It fetches the live tip
    // (height + state_root) from the RPC, builds a candidate header
    // for tip+1, mines one RandomX solution (light mode) at the
    // demo target, and verifies it with a fresh light verifier.
    // It does NOT submit the block: this command is a DEMO by
    // design (Phase 13) — the production mining path is `run`
    // with mining enabled, and a separate process submitting
    // would race the node's own mining. The candidate header is
    // a DEMO, not a submittable block: the RPC exposes no tip
    // block hash, so prev_hash is zero and tx_root is empty. A
    // real miner would fill both from the tip block and the
    // mempool. Its `proposer_pubkey` is zero for the same reason
    // (no key is available for an arbitrary `--address`); a real
    // block always carries the builder's key.
    let status = rpc_call_target(&m.rpc, "node_status", Json::Obj(vec![]))
        .map_err(CmdError::Failure)?;
    let tip_height = status
        .get("height")
        .and_then(Json::as_u64)
        .ok_or_else(|| CmdError::Failure("node_status returned no height".to_string()))?;
    let state_root_hex = status
        .get("state_root")
        .and_then(Json::as_str)
        .ok_or_else(|| CmdError::Failure("node_status returned no state_root".to_string()))?;
    let state_root_bytes = from_hex(state_root_hex)
        .map_err(|e| CmdError::Failure(format!("node_status state_root is not hex: {e}")))?;
    let state_root = Hash(state_root_bytes.try_into().map_err(|_| {
        CmdError::Failure("node_status state_root is not 32 bytes".to_string())
    })?);
    let height = tip_height + 1;
    let target = sicash_core::target_for_bits(m.target_bits);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| CmdError::Failure(format!("system clock is before the epoch: {e}")))?
        .as_secs();
    let header = BlockHeader {
        protocol_version: PROTOCOL_VERSION,
        chain_id,
        height,
        prev_hash: Hash::zero(),
        tx_root: Hash::zero(),
        state_root,
        timestamp: now,
        proposer: address,
        // Demo only (see above): zero pubkey, never submitted.
        proposer_pubkey: [0u8; 32],
        nonce: 0,
        target,
    };
    let header_bytes = header.encode_without_nonce();
    println!("candidate height: {height} (tip {tip_height} + 1)");
    println!("demo target: {} leading zero bits", m.target_bits);
    println!("demo header: prev_hash is zero and tx_root is empty (RPC exposes no tip block hash) — not a submittable block");
    let miner = sicash_pow::PowMiner::for_height_light(height)
        .map_err(|e| CmdError::Failure(format!("RandomX miner init failed: {e}")))?;
    // Mine in 1,024-nonce chunks, bounded by a deadline:
    // `--run-secs` when given, else 300 s. A light-mode hash costs
    // ~130 ms on this VM, so the default 8-bit target (~256 hashes
    // expected) normally finishes in well under a minute.
    let budget_secs = m.run_secs.unwrap_or(300);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(budget_secs);
    let started = std::time::Instant::now();
    let mut start_nonce = 0u64;
    let solution = loop {
        if std::time::Instant::now() >= deadline {
            return Err(CmdError::Failure(format!(
                "no solution within the time budget ({budget_secs} s); retry or lower --target-bits"
            )));
        }
        match miner.mine(&header_bytes, &target, start_nonce, 1_024) {
            Ok(Some(sol)) => break sol,
            Ok(None) => start_nonce += 1_024,
            Err(e) => {
                return Err(CmdError::Failure(format!("RandomX mining failed: {e}")));
            }
        }
    };
    let verifier = sicash_pow::PowVerifier::for_height(height)
        .map_err(|e| CmdError::Failure(format!("RandomX verifier init failed: {e}")))?;
    let verified = verifier
        .verify(&header_bytes, solution.nonce, &target)
        .map_err(|e| CmdError::Failure(format!("RandomX verification failed: {e}")))?;
    println!("nonce: {}", solution.nonce);
    println!("hash: {}", to_hex(&solution.hash));
    println!("verified: {verified}");
    println!("elapsed: {:?}", started.elapsed());
    if !verified {
        return Err(CmdError::Failure(
            "mined solution failed verification (this should not happen)".to_string(),
        ));
    }
    println!("note: solution is NOT submitted — `mine` is a demo; the production mining path is `run` with mining enabled");
    Ok(())
}

/// `health`: print the node's health (Phase 9, ADR-048).
fn cmd_health(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["rpc", "rpc-socket"])?;
    let rpc = rpc_target(&flags)?;
    let h = rpc_call_target(&rpc, "health", Json::Obj(vec![])).map_err(CmdError::Failure)?;
    print_kv(
        "chain_id",
        &h.get("chain_id")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    print_kv(
        "height",
        &h.get("height")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    print_kv(
        "state_root",
        h.get("state_root").and_then(Json::as_str).unwrap_or("?"),
    );
    print_kv(
        "peers",
        &h.get("peers")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    print_kv(
        "mempool_txs",
        &h.get("mempool_txs")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    print_kv(
        "uptime_secs",
        &h.get("uptime_secs")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    print_kv(
        "seconds_since_last_block",
        &h.get("seconds_since_last_block")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    print_kv(
        "healthy",
        &h.get("healthy")
            .and_then(Json::as_bool)
            .map(|b| b.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    Ok(())
}

/// `export-state`: replay a STOPPED node's chain log and write a
/// snapshot of the state at a finalized height (Phase D, ADR-095).
/// The node must be stopped first — there is no lock file, and
/// exporting from a live node can read a log mid-append. Prints
/// the source chain id, the height, the state root, and a summary
/// of what the snapshot holds. Refuses a height beyond the
/// finalized tip.
fn cmd_export_state(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["datadir", "height", "out"])?;
    let datadir = PathBuf::from(
        flag(&flags, "datadir")
            .ok_or_else(|| CmdError::Usage("export-state requires --datadir <path>".into()))?,
    );
    let height = flag(&flags, "height")
        .ok_or_else(|| CmdError::Usage("export-state requires --height <n>".into()))?;
    let height = height.parse::<u64>().map_err(|_| {
        CmdError::Usage(format!("--height '{height}' is not a non-negative integer"))
    })?;
    let out = PathBuf::from(
        flag(&flags, "out")
            .ok_or_else(|| CmdError::Usage("export-state requires --out <file>".into()))?,
    );
    let snapshot =
        fork::export_state_at(&datadir, height).map_err(|e| CmdError::Failure(e.to_string()))?;
    let state = snapshot
        .decode_state()
        .map_err(|e| CmdError::Failure(e.to_string()))?;
    fs::write(&out, snapshot.render())?;
    println!("source_chain_id: {}", snapshot.source_chain_id);
    println!("source_height:   {height}");
    println!("state_root:      {}", snapshot.state_root.to_hex());
    println!("state:           {}", fork::summarize(&state));
    println!("snapshot:        {}", out.display());
    println!("NOTE: export from a STOPPED node only; the height must be finalized on every operator's node before the fork is agreed.");
    Ok(())
}

/// `make-fork-genesis`: build a fork genesis from a snapshot
/// under a NEW chain id (Phase D, ADR-095). The new chain id is
/// an input, never the source chain's id (reusing it is refused:
/// a fork that reuses the old chain id is a silent split, not a
/// fork). The new protocol version is NOT stamped here — it is
/// carried by the fixed binary the fork announcement names
/// (ADR-056); the genesis carries the state, the binary carries
/// the rules.
fn cmd_make_fork_genesis(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["snapshot", "chain-id", "out"])?;
    let snapshot_path = flag(&flags, "snapshot").ok_or_else(|| {
        CmdError::Usage("make-fork-genesis requires --snapshot <file>".into())
    })?;
    let chain_id = flag(&flags, "chain-id").ok_or_else(|| {
        CmdError::Usage("make-fork-genesis requires --chain-id <n>".into())
    })?;
    let chain_id = chain_id.parse::<u64>().map_err(|_| {
        CmdError::Usage(format!("--chain-id '{chain_id}' is not a non-negative integer"))
    })?;
    let out = PathBuf::from(
        flag(&flags, "out")
            .ok_or_else(|| CmdError::Usage("make-fork-genesis requires --out <file>".into()))?,
    );
    let snapshot = fork::ForkSnapshot::load(&PathBuf::from(snapshot_path))
        .map_err(|e| CmdError::Failure(e.to_string()))?;
    let text = fork::render_fork_genesis(&snapshot, chain_id)
        .map_err(|e| CmdError::Failure(e.to_string()))?;
    fs::write(&out, &text)?;
    println!("source_chain_id: {}", snapshot.source_chain_id);
    println!("source_height:   {}", snapshot.source_height);
    println!("fork_chain_id:   {chain_id}");
    println!("state_root:      {}", snapshot.state_root.to_hex());
    println!("genesis:         {}", out.display());
    println!("NOTE: the fork's protocol version comes from the fixed binary named in the fork announcement, not from this file; verify it with `verify-fork-genesis` before any operator restarts on it.");
    Ok(())
}

/// `verify-fork-genesis`: check a genesis builds to exactly the
/// agreed state root (Phase D, ADR-095), and — with `--snapshot`
/// — that it carries exactly that snapshot's state. Prints PASS
/// on success; on any mismatch the error names the expected and
/// the got root, and the exit code is failure. Operators verify
/// each other's artifacts with this before restarting.
fn cmd_verify_fork_genesis(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["genesis", "state-root", "snapshot"])?;
    let genesis_path = flag(&flags, "genesis").ok_or_else(|| {
        CmdError::Usage("verify-fork-genesis requires --genesis <file>".into())
    })?;
    let expected = flag(&flags, "state-root").ok_or_else(|| {
        CmdError::Usage("verify-fork-genesis requires --state-root <hex>".into())
    })?;
    let expected_bytes = parse_hex32(expected, "state root")?;
    let expected_root = Hash(expected_bytes);
    let genesis = TestnetGenesis::load(&PathBuf::from(genesis_path))
        .map_err(|e| CmdError::Failure(format!("genesis file: {e}")))?;
    let snapshot = match flag(&flags, "snapshot") {
        Some(path) => Some(
            fork::ForkSnapshot::load(&PathBuf::from(path))
                .map_err(|e| CmdError::Failure(e.to_string()))?,
        ),
        None => None,
    };
    let root = fork::verify_fork_genesis(&genesis, &expected_root, snapshot.as_ref())
        .map_err(|e| CmdError::Failure(e.to_string()))?;
    println!("genesis:    {genesis_path}");
    println!("chain_id:   {}", genesis.chain_id);
    println!("state_root: {}", root.to_hex());
    println!("PASS: genesis builds to the agreed state root");
    Ok(())
}

/// Parse a task specification from `task-create` flags.
fn parse_task_spec(kind: &str, flags: &[(String, String)]) -> Result<TaskSpec, CmdError> {
    let need = |name: &str| -> Result<&str, CmdError> {
        flag(flags, name).ok_or_else(|| CmdError::Usage(format!("--kind {kind} requires --{name}")))
    };
    let hex32 = |name: &str| -> Result<[u8; 32], CmdError> { parse_hex32(need(name)?, name) };
    match kind {
        "hash-puzzle" => Ok(TaskSpec {
            params: TaskParams::HashPuzzle {
                target: Hash(hex32("target")?),
            },
        }),
        "known-answer" => {
            let function = match need("function")? {
                "iter-hash" => 0u8,
                "sum-squares" => 1u8,
                "fibonacci" => 2u8,
                other => {
                    return Err(CmdError::Usage(format!(
                        "unknown --function '{other}' (iter-hash|sum-squares|fibonacci)"
                    )))
                }
            };
            let input_n = need("input-dec")?
                .parse::<u64>()
                .map_err(|_| CmdError::Usage("--input-dec must be a non-negative integer".to_string()))?;
            let expected_output = need("expected-output")?;
            Ok(TaskSpec {
                params: TaskParams::KnownAnswer {
                    function,
                    input: input_n.to_be_bytes().to_vec(),
                    expected_output_hash: Hash(sicash_core::sha256(expected_output.as_bytes())),
                },
            })
        }
        "benchmark" => {
            let benchmark_id = need("benchmark-id")?
                .parse::<u32>()
                .map_err(|_| CmdError::Usage("--benchmark-id must be a non-negative integer".to_string()))?;
            Ok(TaskSpec {
                params: TaskParams::Benchmark {
                    benchmark_id,
                    workload_hash: Hash(hex32("workload-hash")?),
                    expected_score_hash: Hash(hex32("expected-score-hash")?),
                },
            })
        }
        "data-transform" => Ok(TaskSpec {
            params: TaskParams::DataTransform {
                input_hash: Hash(hex32("input-hash")?),
                expected_output_hash: Hash(hex32("expected-output-hash")?),
            },
        }),
        "storage-retrieve" => {
            let size = need("size")?
                .parse::<u64>()
                .map_err(|_| CmdError::Usage("--size must be a non-negative integer".to_string()))?;
            Ok(TaskSpec {
                params: TaskParams::StorageRetrieve {
                    data_hash: Hash(hex32("data-hash")?),
                    size,
                },
            })
        }
        "relay" => Ok(TaskSpec {
            params: TaskParams::Relay,
        }),
        "ai-inference" => {
            let seed = need("seed")?
                .parse::<u64>()
                .map_err(|_| CmdError::Usage("--seed must be a non-negative integer".to_string()))?;
            Ok(TaskSpec {
                params: TaskParams::AiInference {
                    model_hash: Hash(hex32("model-hash")?),
                    prompt_hash: Hash(hex32("prompt-hash")?),
                    expected_output_hash: Hash(hex32("expected-output-hash")?),
                    seed,
                },
            })
        }
        other => Err(CmdError::Usage(format!(
            "unknown --kind '{other}' (hash-puzzle|known-answer|benchmark|data-transform|storage-retrieve|relay|ai-inference)"
        ))),
    }
}

/// `task-create`: sign and submit a task creation. A hash puzzle
/// whose target is looser than the current difficulty target is
/// rejected early with a clear message (the chain would reject
/// it with `PuzzleTargetTooEasy`).
fn cmd_task_create(args: &[String]) -> Result<(), CmdError> {
    let flags = signing_flags(
        args,
        &[
            "kind",
            "target",
            "function",
            "input-dec",
            "expected-output",
            "benchmark-id",
            "workload-hash",
            "expected-score-hash",
            "input-hash",
            "expected-output-hash",
            "data-hash",
            "size",
            "model-hash",
            "prompt-hash",
            "seed",
        ],
    )?;
    let datadir = signing_datadir(&flags)?;
    let rpc = rpc_target(&flags)?;
    let kind = flag(&flags, "kind")
        .ok_or_else(|| CmdError::Usage("task-create requires --kind <kind>".to_string()))?;
    let spec = parse_task_spec(kind, &flags)?;
    if let TaskParams::HashPuzzle { target } = &spec.params {
        let difficulty = rpc_call_target(&rpc, "get_difficulty", Json::Obj(vec![]))
            .map_err(CmdError::Failure)?;
        let current = difficulty
            .get("target")
            .and_then(Json::as_str)
            .ok_or_else(|| CmdError::Failure("get_difficulty returned no target".to_string()))?;
        let current = parse_hex32(current, "difficulty target")?;
        if target.0.as_slice() > current.as_slice() {
            let bits = difficulty.get("bits").and_then(Json::as_u64).unwrap_or(0);
            return Err(CmdError::Failure(format!(
                "target is looser than the current difficulty target ({bits} bits): a hash puzzle below the difficulty floor earns nothing (ADR-026)"
            )));
        }
    }
    sign_and_submit(
        &datadir,
        signing_key_file(&flags),
        &rpc,
        TxBody::Vcr(VcrOp::TaskCreate { spec }),
    )?;
    Ok(())
}

/// `claim-submit`: sign and submit a claim (evidence for a task).
fn cmd_claim_submit(args: &[String]) -> Result<(), CmdError> {
    let flags = signing_flags(args, &["task", "evidence", "evidence-text"])?;
    let datadir = signing_datadir(&flags)?;
    let rpc = rpc_target(&flags)?;
    let task_id = flag(&flags, "task")
        .ok_or_else(|| CmdError::Usage("claim-submit requires --task <id-hex>".to_string()))?;
    let task_id = Hash(parse_hex32(task_id, "task id")?);
    let evidence = match (flag(&flags, "evidence"), flag(&flags, "evidence-text")) {
        (Some(hex), None) => {
            from_hex(hex).map_err(|e| CmdError::Usage(format!("--evidence is not hex: {e}")))?
        }
        (None, Some(text)) => text.as_bytes().to_vec(),
        (Some(_), Some(_)) => {
            return Err(CmdError::Usage(
                "--evidence and --evidence-text are alternatives; give one".to_string(),
            ))
        }
        (None, None) => {
            return Err(CmdError::Usage(
                "claim-submit requires --evidence <hex> or --evidence-text <text>".to_string(),
            ))
        }
    };
    sign_and_submit(
        &datadir,
        signing_key_file(&flags),
        &rpc,
        TxBody::Vcr(VcrOp::ClaimSubmit { task_id, evidence }),
    )?;
    Ok(())
}

/// `claim-verify`: sign and submit a claim verification.
fn cmd_claim_verify(args: &[String]) -> Result<(), CmdError> {
    let flags = signing_flags(args, &["claim"])?;
    let datadir = signing_datadir(&flags)?;
    let rpc = rpc_target(&flags)?;
    let claim_id = flag(&flags, "claim")
        .ok_or_else(|| CmdError::Usage("claim-verify requires --claim <id-hex>".to_string()))?;
    let claim_id = Hash(parse_hex32(claim_id, "claim id")?);
    sign_and_submit(
        &datadir,
        signing_key_file(&flags),
        &rpc,
        TxBody::Vcr(VcrOp::ClaimVerify { claim_id }),
    )?;
    Ok(())
}

/// `claim-dispute`: sign and submit a claim dispute.
fn cmd_claim_dispute(args: &[String]) -> Result<(), CmdError> {
    let flags = signing_flags(args, &["claim", "reason"])?;
    let datadir = signing_datadir(&flags)?;
    let rpc = rpc_target(&flags)?;
    let claim_id = flag(&flags, "claim")
        .ok_or_else(|| CmdError::Usage("claim-dispute requires --claim <id-hex>".to_string()))?;
    let claim_id = Hash(parse_hex32(claim_id, "claim id")?);
    let reason = match flag(&flags, "reason") {
        Some("reverification") => DisputeReason::Reverification,
        Some("copied") => DisputeReason::CopiedEvidence,
        Some(other) => {
            return Err(CmdError::Usage(format!(
                "unknown --reason '{other}' (reverification|copied)"
            )))
        }
        None => {
            return Err(CmdError::Usage(
                "claim-dispute requires --reason reverification|copied".to_string(),
            ))
        }
    };
    sign_and_submit(
        &datadir,
        signing_key_file(&flags),
        &rpc,
        TxBody::Vcr(VcrOp::ClaimDispute { claim_id, reason }),
    )?;
    Ok(())
}

/// `submit-tx`: submit an already-signed transaction (hex).
fn cmd_submit_tx(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["rpc", "rpc-socket", "tx"])?;
    let rpc = rpc_target(&flags)?;
    let tx = flag(&flags, "tx")
        .ok_or_else(|| CmdError::Usage("submit-tx requires --tx <signed-tx-hex>".to_string()))?;
    let result = rpc_call_target(
        &rpc,
        "submit_tx",
        Json::obj(vec![("tx", Json::Str(tx.to_string()))]),
    )
    .map_err(CmdError::Failure)?;
    println!(
        "tx_hash: {}",
        result.get("tx_hash").and_then(Json::as_str).unwrap_or("?")
    );
    println!(
        "status:  {}",
        result
            .get("status")
            .and_then(Json::as_str)
            .unwrap_or("accepted")
    );
    Ok(())
}

// --- Read-only RPC commands ---------------------------------------

fn print_kv(key: &str, value: &str) {
    println!("{key}: {value}");
}

fn cmd_status(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["rpc", "rpc-socket"])?;
    let rpc = rpc_target(&flags)?;
    let s = rpc_call_target(&rpc, "node_status", Json::Obj(vec![])).map_err(CmdError::Failure)?;
    print_kv(
        "chain_id",
        &s.get("chain_id")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    print_kv(
        "height",
        &s.get("height")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    print_kv(
        "state_root",
        s.get("state_root").and_then(Json::as_str).unwrap_or("?"),
    );
    print_kv(
        "epoch",
        &s.get("epoch")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    // Phase 12 (ADR-081): the epoch / transition block. What
    // the CLI can show from RPC data today:
    // - current epoch and height: `node_status` already
    //   carries them.
    // - epoch reward pool: SCHEDULED, computed from the epoch
    //   by the decided halving rule (ADR-069/070/071) — the
    //   chain has no live pool value yet, so this is the
    //   schedule, labelled as such, not a balance.
    // - height vs H (43,200): computed from the height.
    // - bonded-stake total vs S (100,000): `node_status` now
    //   carries `bonded_stake_total` (Phase 12).
    // - the live PoW/PoS phase: `node_status` now carries
    //   `mode`, `transition_height`, and `block_reward`
    //   (Phase 13) — the node's own phase, from the state
    //   machine, not the trigger evaluation.
    // Phase 12 (ADR-088): the chain's actual parameters come
    // from the RPC (the state carries them). A test chain's
    // params differ from the decided values, so the scheduled
    // pool and the epoch length must use the chain's own
    // numbers, not the decided ones. An older node binary
    // that does not expose them falls back to the decided
    // values. The params are overridden on a copy of the
    // decided values, so the scheduled pool is computed by
    // the same rule (`scheduled_pool_for_epoch`) either way.
    let height = s.get("height").and_then(Json::as_u64).unwrap_or(0);
    let epoch = s.get("epoch").and_then(Json::as_u64).unwrap_or(0);
    let mut params = GenesisParams::decided();
    if let Some(v) = s.get("epoch_length_blocks").and_then(Json::as_u64) {
        params.epoch_length_blocks = v;
    }
    if let Some(v) = s
        .get("halving_interval_epochs")
        .and_then(Json::as_u64)
    {
        params.halving_interval_epochs = v;
    }
    if let Some(v) = s
        .get("initial_pool_per_epoch")
        .and_then(Json::as_u64)
    {
        params.initial_pool_per_epoch = v;
    }
    print_kv(
        "epoch_length_blocks",
        &params.epoch_length_blocks.to_string(),
    );
    print_kv(
        "epoch_reward_pool_scheduled",
        &params.scheduled_pool_for_epoch(epoch).to_string(),
    );
    print_kv("transition_height_H", &params.transition_height.to_string());
    print_kv(
        "height_to_transition",
        &params.transition_height.saturating_sub(height).to_string(),
    );
    print_kv(
        "stake_threshold_S",
        &params.transition_stake_threshold.to_string(),
    );
    print_kv("bootstrap_epochs", &params.bootstrap_epochs().to_string());
    // Phase 12: `node_status` now carries `bonded_stake_total`
    // (ADR-063/080). An older node binary without the field
    // still prints "unknown" instead of a guessed number.
    let bonded: Option<u128> = s
        .get("bonded_stake_total")
        .and_then(Json::as_str)
        .and_then(|v| v.parse().ok());
    match bonded {
        Some(b) => print_kv("bonded_stake_total", &b.to_string()),
        None => print_kv("bonded_stake_total", "unknown (not exposed by RPC yet)"),
    }
    // Phase 12: the transition state now uses both halves of
    // the hybrid trigger (ADR-063) — height from the tip, bonded
    // stake from the RPC. Phase 13: the mining-mode state
    // machine runs in the node, so `mode` below is the node's
    // own phase (from `State::transition_height`, replayed from
    // the chain log) — the `transition_state` line stays as the
    // independent trigger evaluation to cross-check it against.
    print_kv("transition_state", &transition_state(height, bonded));
    // Phase 13: the node's LIVE mode, fired transition height,
    // and block reward for the current height — from the RPC,
    // plain text like every other line here. An older node
    // binary without the fields prints "unknown" instead of a
    // guessed value. (The `transition_state` line above is the
    // trigger evaluation from height + bonded; `mode` is the
    // node's own phase — they agree once the state machine
    // runs, and disagreeing would be the bug to chase.)
    print_kv(
        "mode",
        s.get("mode").and_then(Json::as_str).unwrap_or("unknown (not exposed by RPC yet)"),
    );
    match s.get("transition_height") {
        Some(Json::Num(t)) => print_kv("transition_height", &t.to_string()),
        Some(Json::Null) | None => print_kv("transition_height", "none"),
        _ => print_kv("transition_height", "?"),
    }
    print_kv(
        "block_reward",
        &s.get("block_reward")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "unknown (not exposed by RPC yet)".to_string()),
    );
    print_kv(
        "peers",
        &s.get("peers")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    println!(
        "mempool: {} txs ({} bytes)",
        s.get("mempool_txs").and_then(Json::as_u64).unwrap_or(0),
        s.get("mempool_bytes").and_then(Json::as_u64).unwrap_or(0)
    );
    print_kv(
        "node_id",
        s.get("node_id").and_then(Json::as_str).unwrap_or("?"),
    );
    print_kv(
        "address",
        s.get("address").and_then(Json::as_str).unwrap_or("?"),
    );
    print_kv(
        "listen",
        s.get("listen_addr").and_then(Json::as_str).unwrap_or("?"),
    );
    print_kv(
        "rpc",
        s.get("rpc_addr").and_then(Json::as_str).unwrap_or("?"),
    );
    Ok(())
}

fn cmd_account(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["rpc", "rpc-socket", "address"])?;
    let rpc = rpc_target(&flags)?;
    let address = flag(&flags, "address")
        .ok_or_else(|| CmdError::Usage("account requires --address <hex>".to_string()))?;
    let address = Address(parse_hex32(address, "address")?);
    let acc = rpc_call_target(
        &rpc,
        "get_account",
        Json::obj(vec![("address", Json::Str(address.to_hex()))]),
    )
    .map_err(CmdError::Failure)?;
    print_kv("address", &address.to_hex());
    print_kv(
        "exists",
        &acc.get("exists")
            .and_then(Json::as_bool)
            .map(|b| b.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    print_kv(
        "balance",
        acc.get("balance").and_then(Json::as_str).unwrap_or("?"),
    );
    print_kv(
        "nonce",
        &acc.get("nonce")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    print_kv(
        "pending",
        &acc.get("pending")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    print_kv(
        "points",
        &acc.get("points")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    Ok(())
}

/// `tx`: look a transaction up by the hash the signing
/// commands print (ADR-120). Plain text, like `account`: an
/// unknown hash prints `found: false` and still succeeds —
/// absence is an answer, not an error. `pending` means the
/// transaction is in THIS node's mempool only (no mempool
/// gossip, ADR-036); `finalized` carries the block it landed
/// in.
fn cmd_tx(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["rpc", "rpc-socket", "hash"])?;
    let rpc = rpc_target(&flags)?;
    let hash = flag(&flags, "hash")
        .ok_or_else(|| CmdError::Usage("tx requires --hash <hex>".to_string()))?;
    let hash = Hash(parse_hex32(hash, "tx hash")?);
    let tx = rpc_call_target(
        &rpc,
        "get_tx",
        Json::obj(vec![("hash", Json::Str(hash.to_hex()))]),
    )
    .map_err(CmdError::Failure)?;
    print_kv("tx_hash", &hash.to_hex());
    print_kv(
        "found",
        &tx.get("found")
            .and_then(Json::as_bool)
            .map(|b| b.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    print_kv("status", tx.get("status").and_then(Json::as_str).unwrap_or("?"));
    if tx.get("found").and_then(Json::as_bool) != Some(true) {
        return Ok(());
    }
    // Fixed print order; a key the kind does not carry is
    // simply absent from the result and skipped.
    for key in [
        "kind",
        "sender",
        "recipient",
        "amount",
        "pubkey",
        "task_kind",
        "task_id",
        "claim_id",
        "reason",
        "src_chain_id",
        "dest_chain_id",
        "source_block_height",
        "source_block_hash",
        "source_tx_hash",
        "evidence",
    ] {
        if let Some(value) = tx.get(key) {
            let text = match value {
                Json::Str(s) => s.clone(),
                Json::Num(n) => n.to_string(),
                other => other.to_string(),
            };
            print_kv(key, &text);
        }
    }
    if let Some(params) = tx.get("params") {
        print_kv("params", &params.to_string());
    }
    print_kv(
        "nonce",
        &tx.get("nonce")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    if let Some(memo) = tx.get("memo").and_then(Json::as_str) {
        if !memo.is_empty() {
            print_kv("memo", memo);
        }
    }
    if let Some(height) = tx.get("block_height").and_then(Json::as_u64) {
        print_kv("block_height", &height.to_string());
        print_kv(
            "block_hash",
            tx.get("block_hash").and_then(Json::as_str).unwrap_or("?"),
        );
        print_kv(
            "tx_index",
            &tx.get("tx_index")
                .and_then(Json::as_u64)
                .map(|n| n.to_string())
                .unwrap_or_else(|| "?".to_string()),
        );
    }
    Ok(())
}

/// `block`: a finalized block by height or header hash
/// (ADR-120), plain text like `status`. The transaction
/// hashes listed are each a `tx --hash` lookup away.
fn cmd_block(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["rpc", "rpc-socket", "height", "hash"])?;
    let rpc = rpc_target(&flags)?;
    let params = match (flag(&flags, "height"), flag(&flags, "hash")) {
        (Some(height), None) => {
            let height = height.parse::<u64>().map_err(|_| {
                CmdError::Usage(format!("--height '{height}' is not a non-negative integer"))
            })?;
            Json::obj(vec![("height", Json::Num(height as i64))])
        }
        (None, Some(hash)) => {
            let hash = Hash(parse_hex32(hash, "block hash")?);
            Json::obj(vec![("hash", Json::Str(hash.to_hex()))])
        }
        _ => {
            return Err(CmdError::Usage(
                "block requires exactly one of --height <n> or --hash <hex>".to_string(),
            ))
        }
    };
    let block = rpc_call_target(&rpc, "get_block", params).map_err(CmdError::Failure)?;
    print_kv(
        "found",
        &block
            .get("found")
            .and_then(Json::as_bool)
            .map(|b| b.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    if block.get("found").and_then(Json::as_bool) != Some(true) {
        return Ok(());
    }
    print_kv(
        "height",
        &block
            .get("height")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    for key in ["hash", "prev_hash", "state_root", "tx_root", "proposer"] {
        print_kv(key, block.get(key).and_then(Json::as_str).unwrap_or("?"));
    }
    print_kv(
        "timestamp",
        &block
            .get("timestamp")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    print_kv(
        "tx_count",
        &block
            .get("tx_count")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
    );
    if let Some(hashes) = block.get("tx_hashes").and_then(Json::as_arr) {
        for (index, hash) in hashes.iter().enumerate() {
            println!("tx {index}: {}", hash.as_str().unwrap_or("?"));
        }
    }
    Ok(())
}

fn cmd_points(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["rpc", "rpc-socket", "address"])?;
    let rpc = rpc_target(&flags)?;
    let address = flag(&flags, "address")
        .ok_or_else(|| CmdError::Usage("points requires --address <hex>".to_string()))?;
    let address = Address(parse_hex32(address, "address")?);
    let p = rpc_call_target(
        &rpc,
        "get_points",
        Json::obj(vec![("address", Json::Str(address.to_hex()))]),
    )
    .map_err(CmdError::Failure)?;
    println!("address: {}", address.to_hex());
    println!(
        "total:   {}",
        p.get("total").and_then(Json::as_u64).unwrap_or(0)
    );
    if let Some(epochs) = p.get("by_epoch").and_then(Json::as_arr) {
        for e in epochs {
            println!(
                "epoch {}: {}",
                e.get("epoch").and_then(Json::as_u64).unwrap_or(0),
                e.get("points").and_then(Json::as_u64).unwrap_or(0)
            );
        }
    }
    Ok(())
}

fn print_task(t: &Json) {
    println!(
        "{} {} {} creator={}",
        t.get("id").and_then(Json::as_str).unwrap_or("?"),
        t.get("kind").and_then(Json::as_str).unwrap_or("?"),
        t.get("status").and_then(Json::as_str).unwrap_or("?"),
        t.get("creator").and_then(Json::as_str).unwrap_or("?"),
    );
    if let Some(params) = t.get("params") {
        println!("  params: {}", params.to_string());
    }
    println!(
        "  created_epoch: {}",
        t.get("created_epoch").and_then(Json::as_u64).unwrap_or(0)
    );
}

fn cmd_task(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["rpc", "rpc-socket", "id"])?;
    let rpc = rpc_target(&flags)?;
    let id = flag(&flags, "id")
        .ok_or_else(|| CmdError::Usage("task requires --id <hex>".to_string()))?;
    let id = Hash(parse_hex32(id, "task id")?);
    let t = rpc_call_target(
        &rpc,
        "get_task",
        Json::obj(vec![("task_id", Json::Str(id.to_hex()))]),
    )
    .map_err(CmdError::Failure)?;
    print_task(&t);
    Ok(())
}

fn cmd_task_list(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["rpc", "rpc-socket", "status"])?;
    let rpc = rpc_target(&flags)?;
    let mut params = vec![];
    if let Some(status) = flag(&flags, "status") {
        if status != "open" && status != "closed" {
            return Err(CmdError::Usage(
                "--status must be open or closed".to_string(),
            ));
        }
        params.push(("status", Json::Str(status.to_string())));
    }
    let tasks =
        rpc_call_target(&rpc, "list_tasks", Json::obj(params)).map_err(CmdError::Failure)?;
    let items = tasks.as_arr().map(|a| a.to_vec()).unwrap_or_default();
    if items.is_empty() {
        println!("(no tasks)");
    }
    for t in &items {
        print_task(t);
    }
    Ok(())
}

fn cmd_claim(args: &[String]) -> Result<(), CmdError> {
    let flags = parse_flags(args, &["rpc", "rpc-socket", "id"])?;
    let rpc = rpc_target(&flags)?;
    let id = flag(&flags, "id")
        .ok_or_else(|| CmdError::Usage("claim requires --id <hex>".to_string()))?;
    let id = Hash(parse_hex32(id, "claim id")?);
    let c = rpc_call_target(
        &rpc,
        "get_claim",
        Json::obj(vec![("claim_id", Json::Str(id.to_hex()))]),
    )
    .map_err(CmdError::Failure)?;
    println!("id: {}", c.get("id").and_then(Json::as_str).unwrap_or("?"));
    println!(
        "task_id: {}",
        c.get("task_id").and_then(Json::as_str).unwrap_or("?")
    );
    println!(
        "claimant: {}",
        c.get("claimant").and_then(Json::as_str).unwrap_or("?")
    );
    println!(
        "status: {}",
        c.get("status").and_then(Json::as_str).unwrap_or("?")
    );
    println!(
        "evidence: {}",
        c.get("evidence").and_then(Json::as_str).unwrap_or("?")
    );
    println!(
        "points_awarded: {}",
        c.get("points_awarded").and_then(Json::as_u64).unwrap_or(0)
    );
    println!(
        "verified_by: {}",
        c.get("verified_by").and_then(Json::as_str).unwrap_or("-")
    );
    println!(
        "dispute_count: {}",
        c.get("dispute_count").and_then(Json::as_u64).unwrap_or(0)
    );
    println!(
        "created_epoch: {}",
        c.get("created_epoch").and_then(Json::as_u64).unwrap_or(0)
    );
    println!(
        "verified_epoch: {}",
        c.get("verified_epoch")
            .and_then(Json::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "-".to_string())
    );
    Ok(())
}

/// `agent status`: the agent runtime's counters and last action.
fn cmd_agent(args: &[String]) -> Result<(), CmdError> {
    let sub = args.first().map(|s| s.as_str());
    if sub != Some("status") {
        return Err(CmdError::Usage(
            "usage: sicash-node agent status --rpc <addr>".to_string(),
        ));
    }
    let flags = parse_flags(&args[1..], &["rpc", "rpc-socket"])?;
    let rpc = rpc_target(&flags)?;
    let s = rpc_call_target(&rpc, "agent_status", Json::Obj(vec![])).map_err(CmdError::Failure)?;
    println!(
        "agent_id: {}",
        s.get("agent_id").and_then(Json::as_str).unwrap_or("?")
    );
    println!(
        "address: {}",
        s.get("address").and_then(Json::as_str).unwrap_or("?")
    );
    println!(
        "payout_address: {}",
        s.get("payout_address")
            .and_then(Json::as_str)
            .unwrap_or("?")
    );
    if let Some(perms) = s.get("permissions").and_then(Json::as_arr) {
        let names: Vec<&str> = perms.iter().filter_map(Json::as_str).collect();
        println!("permissions: {}", names.join(","));
    }
    println!(
        "hash_budget_per_tick: {}",
        s.get("hash_budget_per_tick")
            .and_then(Json::as_u64)
            .unwrap_or(0)
    );
    println!(
        "tasks_created: {}",
        s.get("tasks_created").and_then(Json::as_u64).unwrap_or(0)
    );
    println!(
        "claims_submitted: {}",
        s.get("claims_submitted")
            .and_then(Json::as_u64)
            .unwrap_or(0)
    );
    println!(
        "claims_verified: {}",
        s.get("claims_verified").and_then(Json::as_u64).unwrap_or(0)
    );
    println!(
        "points_earned: {}",
        s.get("points_earned").and_then(Json::as_u64).unwrap_or(0)
    );
    println!(
        "hashes_computed: {}",
        s.get("hashes_computed").and_then(Json::as_u64).unwrap_or(0)
    );
    println!(
        "actions: {}",
        s.get("actions").and_then(Json::as_u64).unwrap_or(0)
    );
    println!(
        "last_action: {}",
        s.get("last_action").and_then(Json::as_str).unwrap_or("?")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_task_spec_all_kinds() {
        let flags = vec![("target".to_string(), "ab".repeat(32))];
        let spec = parse_task_spec("hash-puzzle", &flags).unwrap();
        assert_eq!(spec.kind().name(), "hash-puzzle");

        let flags = vec![
            ("function".to_string(), "fibonacci".to_string()),
            ("input-dec".to_string(), "10".to_string()),
            ("expected-output".to_string(), "55".to_string()),
        ];
        let spec = parse_task_spec("known-answer", &flags).unwrap();
        assert_eq!(spec.kind().name(), "known-answer");
        if let TaskParams::KnownAnswer {
            function,
            input,
            expected_output_hash,
        } = &spec.params
        {
            assert_eq!(*function, 2);
            assert_eq!(input, &10u64.to_be_bytes().to_vec());
            assert_eq!(*expected_output_hash, Hash(sicash_core::sha256(b"55")));
        } else {
            panic!("wrong params");
        }

        let flags = vec![];
        assert!(parse_task_spec("relay", &flags).is_ok());
        assert!(parse_task_spec("nope", &flags).is_err());
        assert!(parse_task_spec("hash-puzzle", &flags).is_err());
    }

    #[test]
    fn bool_flag_splitting() {
        let args: Vec<String> = ["run", "--agent", "--datadir", "x"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (present, rest) = take_bool_flag(&args, "agent");
        assert!(present);
        assert_eq!(
            rest,
            vec!["run".to_string(), "--datadir".to_string(), "x".to_string()]
        );
        let (present, _) = take_bool_flag(&args, "nope");
        assert!(!present);
    }

    #[test]
    fn init_with_chain_id_and_faucet() {
        // Phase 9: init accepts an explicit chain id and
        // generates a separate faucet keypair. Phase 13: the
        // test uses the current (fresh-launch) public testnet
        // chain id, proving the new launch path through init.
        let dir = std::env::temp_dir().join(format!("sicash-test-init-p9-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let args: Vec<String> = vec![
            "--datadir".to_string(),
            dir.to_string_lossy().to_string(),
            "--chain-id".to_string(),
            PUBLIC_TESTNET_CHAIN_ID_4.to_string(),
            "--faucet".to_string(),
        ];
        cmd_init(&args).unwrap();
        let cfg = Config::load(&dir.join("config.toml")).unwrap();
        assert_eq!(cfg.chain_id, PUBLIC_TESTNET_CHAIN_ID_4);
        assert!(dir.join("faucet_key").exists());
        assert!(dir.join("faucet_key.pub").exists());
        // A second init refuses to overwrite.
        assert!(cmd_init(&args).is_err());
        // A zero chain id is refused.
        let dir2 =
            std::env::temp_dir().join(format!("sicash-test-init-p9b-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir2);
        let args2: Vec<String> = vec![
            "--datadir".to_string(),
            dir2.to_string_lossy().to_string(),
            "--chain-id".to_string(),
            "0".to_string(),
        ];
        assert!(cmd_init(&args2).is_err());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn hex32_parsing() {
        assert!(parse_hex32(&"ab".repeat(32), "x").is_ok());
        assert!(parse_hex32("ab", "x").is_err());
        assert!(parse_hex32("zz".repeat(32).as_str(), "x").is_err());
    }

    // Phase 12 (ADR-081): transition display and `mine`
    // argument parsing.

    #[test]
    fn transition_state_height_and_stake_halves() {
        // Height half: below H is PoW, at/above H is PoS.
        assert!(transition_state(0, None).starts_with("pow"));
        assert!(transition_state(43_199, None).starts_with("pow"));
        assert!(transition_state(43_200, None).starts_with("pos"));
        assert!(transition_state(100_000, None).starts_with("pos"));
        // Unknown bonded stake is reported, never assumed.
        assert!(transition_state(100, None).contains("unknown"));
        // Stake half (once the RPC exposes it): S reached
        // flips to PoS even below H; below S stays PoW.
        assert!(transition_state(100, Some(100_000)).starts_with("pos"));
        assert!(transition_state(100, Some(99_999)).starts_with("pow"));
        assert!(transition_state(100, Some(99_999)).contains("99999/100000"));
    }

    #[test]
    fn mine_args_parse_and_reject() {
        let args: Vec<String> = vec![
            "--datadir".to_string(),
            "/tmp/x".to_string(),
            "--rpc".to_string(),
            "127.0.0.1:9443".to_string(),
            "--threads".to_string(),
            "4".to_string(),
            "--until-height".to_string(),
            "100".to_string(),
        ];
        let m = parse_mine_args(&args).unwrap();
        assert_eq!(m.threads, 4);
        assert_eq!(m.until_height, Some(100));
        assert_eq!(m.run_secs, None);
        assert!(m.address.is_none());
        // Zero threads, bad numbers, unknown flags, and a
        // missing datadir are all usage errors.
        let bad_threads: Vec<String> = vec![
            "--datadir".to_string(),
            "/tmp/x".to_string(),
            "--threads".to_string(),
            "0".to_string(),
        ];
        assert!(parse_mine_args(&bad_threads).is_err());
        let bad_height: Vec<String> = vec![
            "--datadir".to_string(),
            "/tmp/x".to_string(),
            "--until-height".to_string(),
            "x".to_string(),
        ];
        assert!(parse_mine_args(&bad_height).is_err());
        let no_datadir: Vec<String> = vec!["--threads".to_string(), "2".to_string()];
        assert!(parse_mine_args(&no_datadir).is_err());
        let bad_flag: Vec<String> = vec![
            "--datadir".to_string(),
            "/tmp/x".to_string(),
            "--nope".to_string(),
            "1".to_string(),
        ];
        assert!(parse_mine_args(&bad_flag).is_err());
        // --rpc and --rpc-socket together are refused, like
        // every other RPC command (ADR-050).
        let both_rpc: Vec<String> = vec![
            "--datadir".to_string(),
            "/tmp/x".to_string(),
            "--rpc".to_string(),
            "127.0.0.1:9443".to_string(),
            "--rpc-socket".to_string(),
            "/tmp/s.sock".to_string(),
        ];
        assert!(parse_mine_args(&both_rpc).is_err());
    }
}
