//! The operator / agent RPC interface (Phase 6, ADR-033).
//!
//! A minimal JSON-over-HTTP server on localhost only, plus the
//! client the CLI uses to talk to it. The protocol is
//! deliberately small: one `POST /` with a JSON body
//! `{"method": "...", "params": {...}}`, and a JSON reply
//! `{"ok": true, "result": {...}}` or
//! `{"ok": false, "error": "..."}`. No JSON-RPC `id` field, no
//! batching, no streaming — the operator interface needs none of
//! that, and every feature is a parsing surface.
//!
//! # Trust model (read this before exposing the port)
//!
//! - The server binds **loopback only** (`127.0.0.1` or `::1`).
//!   A non-loopback `rpc_addr` is refused at startup. The RPC
//!   is reachable only from the machine the node runs on.
//! - There is **no authentication** in Phase 6. Anyone who can
//!   run code on this machine — any local user, any local
//!   process — can submit transactions and read chain state
//!   through the RPC. That is the localhost trust model: the
//!   machine boundary is the access control, exactly as the
//!   early Bitcoin RPC worked. Do not forward this port, do not
//!   put it behind a proxy, and do not run the node on a
//!   multi-user machine you do not trust. Authentication is
//!   recorded as open question Q-18, for Phase 9.
//! - **Phase 10 (ADR-050):** the RPC can instead bind a Unix
//!   socket (`rpc_socket` in the config, or `--rpc-socket` on
//!   `run`). The socket file is mode 0600 (owner-only), so the
//!   filesystem — not the bind address — is the boundary: only
//!   the node's user can connect. When a socket is configured
//!   the TCP listener is not started at all, and there is still
//!   no token file: a token sitting next to the key files adds
//!   nothing (ADR-044), and the socket's permissions already
//!   say who may call. The HTTP/JSON protocol and the dispatch
//!   are identical on both transports; only the listener and
//!   the client dial differ.
//! - The RPC **never signs anything and never sees a private
//!   key**. `submit_tx` accepts pre-signed transactions only.
//!   Signing is the operator's CLI (which loads the key file)
//!   or the agent runtime's signer handle. A compromised RPC
//!   client can submit transactions it signed itself — it
//!   cannot sign for someone else, and it cannot extract keys
//!   through the RPC.
//! - Every submitted transaction is validated by the mempool
//!   (signature, nonce, sender) before acceptance, and again by
//!   the state machine before inclusion in a block. The RPC
//!   cannot inject an invalid transaction into the chain.
//! - Queries read a snapshot of the finalized state (updated
//!   after every finalized block). They never see unfinalized
//!   mempool state except through the `pending` count in
//!   `get_account` and the pending branch of `get_tx`. The
//!   snapshot also carries the finalized blocks themselves
//!   (extended by the node loop after every finalized block),
//!   which is what `get_tx` / `get_block` scan.
//!
//! # Methods
//!
//! - `node_status` — chain id, height, state root, epoch, peer
//!   count, mempool size, node id/address/listen address.
//! - `health` — the same plus uptime, seconds since the last
//!   finalized block, and a `healthy` flag (Phase 9, ADR-048).
//!   The flag is a local liveness observation, not consensus.
//! - `get_account` `{address}` — balance (decimal string;
//!   128-bit values are strings, never JSON numbers), nonce,
//!   pending mempool transactions, points, exists.
//! - `get_points` `{address}` — total points and per-epoch
//!   points.
//! - `get_task` `{task_id}` / `list_tasks` `{status?}` — task
//!   records (at most 100).
//! - `get_claim` `{claim_id}` / `list_claims` `{task_id?}` —
//!   claim records (at most 100).
//! - `get_difficulty` — the current puzzle target, its bit
//!   length, solutions this epoch, target solutions per epoch.
//! - `submit_tx` `{tx}` — submit a hex-encoded signed
//!   transaction to the mempool.
//! - `get_validator` `{address}` — a validator's record:
//!   public key, bonded/unbonding stake (decimal strings),
//!   unbonding maturity epoch, bonded epoch, derived status
//!   (Phase 10, ADR-051).
//! - `get_tx` `{hash}` — look up a transaction by its
//!   signed-transaction hash: `found`, and when found its
//!   `status` (`finalized` with block height/hash/index, or
//!   `pending` when it is only in this node's mempool), kind,
//!   sender, nonce, and the kind's fields. An unknown hash is
//!   `found: false`, not an error (like `get_account`'s
//!   `exists`). The finalized branch is a linear scan over the
//!   snapshot's blocks — there is no transaction index yet
//!   (ADR-120); at testnet scale (thousands of mostly-empty
//!   blocks) the scan is milliseconds.
//! - `get_block` `{height}` or `{hash}` — a finalized block's
//!   header fields plus its transaction hashes. Unknown
//!   height/hash is `found: false`, not an error.
//! - `agent_status` — the agent runtime's counters and last
//!   action (error when the agent loop is not enabled).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sicash_consensus::FinalizedBlock;
use sicash_core::{
    from_hex, to_hex, Address, BridgeOp, ClaimRecord, DisputeReason, Hash, SignedTransaction,
    State, TaskParams, TaskRecord, TaskStatus, TxBody, ValidatorStatus, VcrOp,
    TARGET_SOLUTIONS_PER_EPOCH,
};
use sicash_mempool::Mempool;

use crate::agent::AgentStatusSnapshot;
use crate::json::Json;

/// The node's shared view for the RPC thread: a snapshot of the
/// finalized state (cloned after every finalized block), the
/// height, the peer count, and the agent runtime's status.
/// The node loop owns the live state; the RPC thread only ever
/// reads this snapshot, so no consensus state is ever touched
/// from a network thread.
#[derive(Debug)]
pub struct SharedView {
    pub state: State,
    pub height: u64,
    /// Finalized blocks in height order (index = height), the
    /// snapshot copy of the node loop's finalized list. The
    /// node loop extends it by the newly finalized tail in
    /// `refresh_shared_view` — finalized blocks are immutable
    /// and append-only, so the copy never needs rewriting.
    /// This is what `get_tx` / `get_block` scan (ADR-120). It
    /// doubles the in-memory block storage; at testnet scale
    /// that is a few megabytes, and pruning/indexing is future
    /// work recorded in ADR-120.
    pub blocks: Vec<FinalizedBlock>,
    pub peer_count: usize,
    pub agent_status: Option<AgentStatusSnapshot>,
    /// Unix seconds the node process started (Phase 9, ADR-048).
    pub started_at_unix: u64,
    /// Unix seconds the last finalized block arrived (Phase 9).
    /// The node loop updates it whenever the height changes;
    /// the health check compares it against now.
    pub last_finalized_at_unix: u64,
}

/// Seconds without a new finalized block before the node
/// reports itself unhealthy (Phase 9, ADR-048). A healthy
/// testnet finalizes blocks continuously; 120 s is far above
/// the normal inter-block time and far below "stuck for an
/// hour". The threshold is a monitoring convention, not a
/// consensus rule — no node behaviour changes at 120 s.
pub const HEALTH_STALL_SECS: u64 = 120;

/// Unix seconds now (wall clock), for the health fields.
fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl SharedView {
    pub fn new(state: State) -> Self {
        let now = unix_now_secs();
        Self {
            state,
            height: 0,
            blocks: Vec::new(),
            peer_count: 0,
            agent_status: None,
            started_at_unix: now,
            last_finalized_at_unix: now,
        }
    }
}

/// Static node identity for RPC responses.
#[derive(Clone, Debug)]
pub struct RpcInfo {
    pub chain_id: u64,
    pub node_id: String,
    pub address: String,
    pub listen_addr: String,
    pub rpc_addr: String,
}

/// Everything the RPC dispatcher needs.
#[derive(Clone)]
pub struct RpcContext {
    pub info: RpcInfo,
    pub shared: Arc<Mutex<SharedView>>,
    pub mempool: Arc<Mutex<Mempool>>,
}

/// Maximum HTTP request body (a signed transaction is a few KiB;
/// 1 MiB is far above anything legal).
pub const MAX_RPC_BODY_BYTES: usize = 1024 * 1024;
/// Maximum HTTP headers (the request line plus a few headers).
pub const MAX_RPC_HEADERS_BYTES: usize = 64 * 1024;

/// Whether `addr` (`host:port`) is a loopback address. Only
/// `127.0.0.1` and `::1` are accepted; anything else (including
/// `localhost`, whose resolution is ambiguous) is refused.
pub fn is_loopback_addr(addr: &str) -> bool {
    let host = match addr.rfind(':') {
        Some(i) => &addr[..i],
        None => return false,
    };
    // Strip IPv6 brackets, if present.
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    host == "127.0.0.1" || host == "::1"
}

/// Whether an HTTP `Host` header value names a loopback
/// host (audit R3): `127.0.0.1`, `::1`, or `localhost`,
/// each with an optional `:port` (IPv6 bracketed). Unlike
/// `is_loopback_addr` (which validates a *bind* address and
/// refuses the ambiguous `localhost` name), this validates
/// what a client *claims* to be talking to: a rebinding
/// site's hostname is rejected, while this node's own
/// clients (`127.0.0.1:<port>` over TCP, `localhost` over
/// the Unix socket) pass.
fn host_header_is_loopback(host: &str) -> bool {
    let host = host.trim();
    // Bracketed IPv6: [::1] or [::1]:9443.
    if let Some(rest) = host.strip_prefix('[') {
        return match rest.split_once(']') {
            Some((inside, tail)) => {
                inside == "::1"
                    && (tail.is_empty()
                        || tail
                            .strip_prefix(':')
                            .map(|p| p.parse::<u16>().is_ok())
                            .unwrap_or(false))
            }
            None => false,
        };
    }
    let name = match host.rsplit_once(':') {
        Some((name, port)) => {
            if port.parse::<u16>().is_err() {
                return false;
            }
            name
        }
        None => host,
    };
    name == "127.0.0.1" || name == "::1" || name.eq_ignore_ascii_case("localhost")
}

/// Whether a `Content-Type` header value is
/// `application/json` (parameters such as `; charset=utf-8`
/// allowed). See the R3 note in `handle_stream`: requiring
/// the JSON media type forces a CORS preflight on browser
/// fetches, which this server never approves.
fn is_json_content_type(content_type: &str) -> bool {
    let media = content_type.split(';').next().unwrap_or("").trim();
    media.eq_ignore_ascii_case("application/json")
}

/// Whether an `Origin` header value is a loopback origin
/// (`http://127.0.0.1:8080`, `https://[::1]`, ...). A
/// malformed or non-loopback origin is rejected.
fn origin_is_loopback(origin: &str) -> bool {
    let rest = match origin.trim().split_once("://") {
        Some((_, rest)) => rest,
        None => return false,
    };
    // Authority ends at the first path separator; userinfo
    // (`user@host`) is not expected but stripped if present.
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or("");
    host_header_is_loopback(authority)
}

/// Serve RPC requests on `listener` forever (one thread per
/// connection). This function never returns under normal
/// operation; the node process exiting ends it.
pub fn serve(listener: TcpListener, ctx: RpcContext) {
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                let ctx = ctx.clone();
                std::thread::Builder::new()
                    .name("sicash-rpc-conn".to_string())
                    .spawn(move || {
                        if let Err(e) = handle_stream(stream, &ctx) {
                            eprintln!("rpc connection error: {e}");
                        }
                    })
                    .ok();
            }
            Err(e) => {
                eprintln!("rpc accept error: {e}");
            }
        }
    }
}

/// Serve RPC requests on a Unix socket listener (Phase 10,
/// ADR-050). The protocol and the dispatch are identical to
/// the TCP server — only the transport differs.
pub fn serve_unix(listener: UnixListener, ctx: RpcContext) {
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                let ctx = ctx.clone();
                std::thread::Builder::new()
                    .name("sicash-rpc-conn".to_string())
                    .spawn(move || {
                        if let Err(e) = handle_stream(stream, &ctx) {
                            eprintln!("rpc connection error: {e}");
                        }
                    })
                    .ok();
            }
            Err(e) => {
                eprintln!("rpc accept error: {e}");
            }
        }
    }
}

/// Bind the RPC Unix socket at `path` (Phase 10, ADR-050).
///
/// - A live server is never displaced: if something answers a
///   connect on the path, binding is refused.
/// - A stale socket file — left behind when a previous node was
///   killed before it could remove the file — is reclaimed:
///   nothing answers the probe connect, so the file is
///   unlinked and the bind proceeds. Nodes are routinely
///   killed (Ctrl-C, the testnet script), so refusing on any
///   pre-existing file would make every restart manual.
/// - The socket file is mode 0600 immediately after the bind,
///   before any connection is accepted: only the node's owner
///   may connect. (The bind itself creates the file with the
///   process umask, which is not 0600 by default.)
pub fn bind_unix_socket(path: &Path) -> std::io::Result<UnixListener> {
    if path.exists() {
        match UnixStream::connect(path) {
            Ok(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AddrInUse,
                    format!(
                        "RPC socket {} is already in use by a live node; refusing to replace it",
                        path.display()
                    ),
                ));
            }
            Err(_) => {
                // Stale: no listener answers. Reclaim the path.
                std::fs::remove_file(path)?;
            }
        }
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Handle one RPC connection over any byte stream (TCP or Unix
/// socket): read one HTTP request, dispatch it, write the
/// reply, close. The transport only delivers bytes; the
/// protocol above it is shared.
fn handle_stream<S: Read + Write>(mut stream: S, ctx: &RpcContext) -> Result<(), String> {
    // Read headers: until the blank line, capped.
    let mut buf: Vec<u8> = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        let n = stream
            .read(&mut byte)
            .map_err(|e| format!("rpc read: {e}"))?;
        if n == 0 {
            if buf.is_empty() {
                // A connect with no bytes is a probe (a liveness
                // check, or the stale-socket probe in
                // `bind_unix_socket`): close silently instead of
                // logging an error.
                return Ok(());
            }
            return Err("rpc: client closed the connection".to_string());
        }
        buf.push(byte[0]);
        if buf.len() > MAX_RPC_HEADERS_BYTES {
            return Err("rpc: headers too large".to_string());
        }
        if buf.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let headers = String::from_utf8_lossy(&buf).into_owned();
    let mut lines = headers.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let _path = parts.next().unwrap_or("");
    if method != "POST" {
        return write_response(&mut stream, 405, &err_json("only POST is supported"));
    }
    let mut content_length: usize = 0;
    let mut host: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut origin: Option<String> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim();
            let value = value.trim();
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value
                    .parse::<usize>()
                    .map_err(|_| "rpc: bad Content-Length".to_string())?;
            } else if name.eq_ignore_ascii_case("host") {
                host = Some(value.to_string());
            } else if name.eq_ignore_ascii_case("content-type") {
                content_type = Some(value.to_string());
            } else if name.eq_ignore_ascii_case("origin") {
                origin = Some(value.to_string());
            }
        }
    }
    if content_length > MAX_RPC_BODY_BYTES {
        return write_response(&mut stream, 413, &err_json("request body too large"));
    }
    // Read (and thereby consume) the body BEFORE the R3
    // rejections below: closing a socket with unread received
    // data makes the kernel send RST, which can discard the
    // rejection response before the client reads it.
    let mut body = vec![0u8; content_length];
    stream
        .read_exact(&mut body)
        .map_err(|e| format!("rpc read body: {e}"))?;
    // Audit R3: the RPC binds loopback with no
    // authentication, so a browser must not be able to drive
    // it. Three checks, cheapest first:
    // - `Host` must name a loopback host. A DNS-rebinding
    //   site arrives with its own hostname in `Host` even
    //   though the socket landed on 127.0.0.1.
    // - `Content-Type` must be `application/json`. A
    //   cross-origin browser fetch with a JSON content type
    //   is not a "simple request": the browser sends a CORS
    //   preflight first, which this server never approves,
    //   so the real request is never sent. (A `text/plain`
    //   simple request would skip the preflight — that was
    //   the CSRF vector.)
    // - An `Origin` header, when present, must be loopback:
    //   browsers always send it on POST fetches, and this
    //   node's own clients never do.
    match &host {
        Some(h) if host_header_is_loopback(h) => {}
        _ => {
            return write_response(
                &mut stream,
                403,
                &err_json("rpc: Host header must be a loopback host"),
            );
        }
    }
    match &content_type {
        Some(ct) if is_json_content_type(ct) => {}
        _ => {
            return write_response(
                &mut stream,
                415,
                &err_json("rpc: Content-Type must be application/json"),
            );
        }
    }
    if let Some(o) = &origin {
        if !origin_is_loopback(o) {
            return write_response(
                &mut stream,
                403,
                &err_json("rpc: cross-origin requests are not accepted"),
            );
        }
    }
    let text = String::from_utf8(body).map_err(|_| "rpc: request body is not UTF-8".to_string())?;
    let req = match Json::parse(&text) {
        Ok(v) => v,
        Err(e) => {
            return write_response(&mut stream, 400, &err_json(&format!("invalid JSON: {e}")));
        }
    };
    let reply = dispatch(&req, ctx);
    write_response(&mut stream, 200, &reply)
}

fn write_response<W: Write>(stream: &mut W, status: u16, body: &Json) -> Result<(), String> {
    let text = body.to_string();
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        _ => "OK",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        text.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(text.as_bytes()))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("rpc write: {e}"))
}

fn ok_json(result: Json) -> Json {
    Json::obj(vec![("ok", Json::Bool(true)), ("result", result)])
}

fn err_json(message: &str) -> Json {
    Json::obj(vec![
        ("ok", Json::Bool(false)),
        ("error", Json::Str(message.to_string())),
    ])
}

fn hex_param(params: &Json, key: &str) -> Result<Vec<u8>, String> {
    let s = params
        .get(key)
        .and_then(Json::as_str)
        .ok_or_else(|| format!("missing or invalid string parameter '{key}'"))?;
    from_hex(s).map_err(|e| format!("parameter '{key}' is not hex: {e}"))
}

fn hash_param(params: &Json, key: &str) -> Result<Hash, String> {
    let bytes = hex_param(params, key)?;
    if bytes.len() != 32 {
        return Err(format!(
            "parameter '{key}' must be 32 bytes, found {}",
            bytes.len()
        ));
    }
    Ok(Hash(bytes.try_into().unwrap()))
}

fn address_param(params: &Json, key: &str) -> Result<Address, String> {
    let bytes = hex_param(params, key)?;
    if bytes.len() != 32 {
        return Err(format!(
            "parameter '{key}' must be 32 bytes, found {}",
            bytes.len()
        ));
    }
    Ok(Address(bytes.try_into().unwrap()))
}

/// Dispatch one RPC request (`{"method", "params"}`) and return
/// the reply envelope. Pure except for the shared-view and
/// mempool locks; testable without a socket.
pub fn dispatch(req: &Json, ctx: &RpcContext) -> Json {
    let method = match req.get("method").and_then(Json::as_str) {
        Some(m) => m.to_string(),
        None => return err_json("missing string field 'method'"),
    };
    let params = req.get("params").cloned().unwrap_or(Json::Obj(vec![]));
    match handle_method(&method, &params, ctx) {
        Ok(result) => ok_json(result),
        Err(e) => err_json(&e),
    }
}

fn handle_method(method: &str, params: &Json, ctx: &RpcContext) -> Result<Json, String> {
    match method {
        "node_status" => {
            let view = ctx
                .shared
                .lock()
                .map_err(|_| "shared view lock poisoned".to_string())?;
            let mempool = ctx
                .mempool
                .lock()
                .map_err(|_| "mempool lock poisoned".to_string())?;
            Ok(Json::obj(vec![
                ("chain_id", Json::Num(ctx.info.chain_id as i64)),
                ("height", Json::Num(view.height as i64)),
                ("state_root", Json::Str(view.state.state_root().to_hex())),
                ("epoch", Json::Num(view.state.current_epoch as i64)),
                // Phase 12 (ADR-063/080): total bonded stake, the
                // S half of the hybrid PoW→PoS transition trigger.
                // A decimal string (u128 does not fit JSON i64).
                (
                    "bonded_stake_total",
                    Json::Str(view.state.total_bonded_stake().0.to_string()),
                ),
                // Phase D (W6): the cumulative supply ledgers, as
                // decimal strings (u128 does not fit JSON i64).
                // `slashed_total` (ADR-060) is the stake destroyed
                // by slashes; `issued_total` is the native supply
                // created by settlement minting and PoW block
                // rewards. Tooling (`scripts/supply-reconcile.sh`)
                // reads both from state instead of taking them
                // from the operator.
                (
                    "slashed_total",
                    Json::Str(view.state.slashed_total.0.to_string()),
                ),
                (
                    "issued_total",
                    Json::Str(view.state.issued_total.0.to_string()),
                ),
                // Phase 12 (ADR-088): the chain's genesis
                // parameters, as carried by the state — the CLI
                // needs them to display the epoch length and the
                // scheduled pool for THIS chain (a test chain's
                // params differ from the decided values).
                (
                    "epoch_length_blocks",
                    Json::Num(view.state.epoch_length_blocks as i64),
                ),
                (
                    "halving_interval_epochs",
                    Json::Num(view.state.halving_interval_epochs as i64),
                ),
                (
                    "initial_pool_per_epoch",
                    Json::Num(view.state.initial_pool_per_epoch as i64),
                ),
                // Phase 13: the node's live mode at the current
                // height, the fired transition height (or null),
                // and the block reward for the current height
                // (5 in PoW, 0 in PoS, ADR-089). All three derive
                // from the snapshot state — the mode is the
                // state machine's phase (`State::
                // transition_height`, replayed from the chain
                // log), never a second copy.
                (
                    "mode",
                    Json::Str(
                        match crate::node::mode_at_height(&view.state, view.height) {
                            crate::node::ChainMode::Pow => "pow".to_string(),
                            crate::node::ChainMode::Pos => "pos".to_string(),
                        },
                    ),
                ),
                (
                    "transition_height",
                    match view.state.transition_height {
                        Some(t) => Json::Num(t as i64),
                        None => Json::Null,
                    },
                ),
                (
                    "block_reward",
                    Json::Num(crate::node::block_reward_at_height(&view.state, view.height) as i64),
                ),
                ("peers", Json::Num(view.peer_count as i64)),
                ("mempool_txs", Json::Num(mempool.len() as i64)),
                ("mempool_bytes", Json::Num(mempool.bytes_used() as i64)),
                ("finalized", Json::Num(view.height as i64)),
                ("node_id", Json::Str(ctx.info.node_id.clone())),
                ("address", Json::Str(ctx.info.address.clone())),
                ("listen_addr", Json::Str(ctx.info.listen_addr.clone())),
                ("rpc_addr", Json::Str(ctx.info.rpc_addr.clone())),
            ]))
        }
        "get_account" => {
            let address = address_param(params, "address")?;
            let view = ctx
                .shared
                .lock()
                .map_err(|_| "shared view lock poisoned".to_string())?;
            let state_nonce = view.state.nonce(&address);
            let (pending, next_nonce) = ctx
                .mempool
                .lock()
                .map(|m| {
                    (
                        m.pending_count_for(&address),
                        m.next_nonce_for(&address, state_nonce),
                    )
                })
                .unwrap_or((0, state_nonce));
            let exists = view.state.accounts.contains_key(&address);
            Ok(Json::obj(vec![
                ("address", Json::Str(address.to_hex())),
                ("exists", Json::Bool(exists)),
                (
                    "balance",
                    Json::Str(view.state.balance(&address).0.to_string()),
                ),
                ("nonce", Json::Num(state_nonce as i64)),
                ("pending", Json::Num(pending as i64)),
                // The nonce the next transaction from this
                // address should use: the state nonce plus the
                // pending transactions, with a gap left by a
                // pruned transaction filled (see
                // `Mempool::next_nonce_for`, ADR-032).
                ("next_nonce", Json::Num(next_nonce as i64)),
                ("points", Json::Num(view.state.points(&address) as i64)),
            ]))
        }
        "get_points" => {
            let address = address_param(params, "address")?;
            let view = ctx
                .shared
                .lock()
                .map_err(|_| "shared view lock poisoned".to_string())?;
            let mut by_epoch = Vec::new();
            for ((epoch, addr), points) in &view.state.epoch_points {
                if *addr == address {
                    by_epoch.push(Json::obj(vec![
                        ("epoch", Json::Num(*epoch as i64)),
                        ("points", Json::Num(*points as i64)),
                    ]));
                }
            }
            Ok(Json::obj(vec![
                ("address", Json::Str(address.to_hex())),
                ("total", Json::Num(view.state.points(&address) as i64)),
                ("by_epoch", Json::Arr(by_epoch)),
            ]))
        }
        "get_task" => {
            let id = hash_param(params, "task_id")?;
            let view = ctx
                .shared
                .lock()
                .map_err(|_| "shared view lock poisoned".to_string())?;
            match view.state.tasks.get(&id) {
                Some(task) => Ok(task_json(task)),
                None => Err(format!("unknown task {}", id.to_hex())),
            }
        }
        "list_tasks" => {
            let status = params.get("status").and_then(Json::as_str);
            let view = ctx
                .shared
                .lock()
                .map_err(|_| "shared view lock poisoned".to_string())?;
            let mut out = Vec::new();
            for task in view.state.tasks.values() {
                if let Some(want) = status {
                    let is_open = task.status == TaskStatus::Open;
                    if (want == "open") != is_open {
                        continue;
                    }
                    if want != "open" && want != "closed" {
                        return Err("status must be 'open' or 'closed'".to_string());
                    }
                }
                out.push(task_json(task));
                if out.len() >= 100 {
                    break;
                }
            }
            Ok(Json::Arr(out))
        }
        "get_claim" => {
            let id = hash_param(params, "claim_id")?;
            let view = ctx
                .shared
                .lock()
                .map_err(|_| "shared view lock poisoned".to_string())?;
            match view.state.claims.get(&id) {
                Some(claim) => Ok(claim_json(claim)),
                None => Err(format!("unknown claim {}", id.to_hex())),
            }
        }
        "list_claims" => {
            let task_filter = params
                .get("task_id")
                .and_then(Json::as_str)
                .map(|s| {
                    let bytes = from_hex(s).map_err(|e| format!("task_id is not hex: {e}"))?;
                    if bytes.len() != 32 {
                        return Err("task_id must be 32 bytes".to_string());
                    }
                    Ok(Hash(bytes.try_into().unwrap()))
                })
                .transpose()?;
            let view = ctx
                .shared
                .lock()
                .map_err(|_| "shared view lock poisoned".to_string())?;
            let mut out = Vec::new();
            for claim in view.state.claims.values() {
                if let Some(want) = task_filter {
                    if claim.task_id != want {
                        continue;
                    }
                }
                out.push(claim_json(claim));
                if out.len() >= 100 {
                    break;
                }
            }
            Ok(Json::Arr(out))
        }
        "get_difficulty" => {
            let view = ctx
                .shared
                .lock()
                .map_err(|_| "shared view lock poisoned".to_string())?;
            let target = view.state.difficulty_target;
            Ok(Json::obj(vec![
                ("target", Json::Str(to_hex(&target))),
                (
                    "bits",
                    Json::Num(sicash_core::difficulty_bits(&target) as i64),
                ),
                (
                    "solutions_in_epoch",
                    Json::Num(view.state.solutions_in_epoch as i64),
                ),
                (
                    "target_solutions_per_epoch",
                    Json::Num(TARGET_SOLUTIONS_PER_EPOCH as i64),
                ),
            ]))
        }
        "submit_tx" => {
            let bytes = hex_param(params, "tx")?;
            let stx = SignedTransaction::decode(&bytes)
                .map_err(|e| format!("cannot decode signed transaction: {e}"))?;
            // Clone the state snapshot for validation, then drop
            // the lock before submitting (the mempool lock is
            // taken inside `submit`; the two locks are never
            // held at once, so no lock ordering exists to get
            // wrong).
            let state = {
                let view = ctx
                    .shared
                    .lock()
                    .map_err(|_| "shared view lock poisoned".to_string())?;
                view.state.clone()
            };
            let mut pool = ctx
                .mempool
                .lock()
                .map_err(|_| "mempool lock poisoned".to_string())?;
            let hash = pool
                .submit(stx, ctx.info.chain_id, &state)
                .map_err(|e| format!("mempool rejected transaction: {e}"))?;
            Ok(Json::obj(vec![
                ("tx_hash", Json::Str(hash.to_hex())),
                ("status", Json::Str("accepted".to_string())),
            ]))
        }
        "get_validator" => {
            // Phase 10 (ADR-051): the operator's view of a
            // validator record — what `bond` created or topped
            // up. Amounts are decimal strings (128-bit values
            // are strings, never JSON numbers), like balances.
            let address = address_param(params, "address")?;
            let view = ctx
                .shared
                .lock()
                .map_err(|_| "shared view lock poisoned".to_string())?;
            match view.state.validators.get(&address) {
                Some(rec) => Ok(Json::obj(vec![
                    ("address", Json::Str(address.to_hex())),
                    ("pubkey", Json::Str(to_hex(&rec.pubkey))),
                    ("bonded_stake", Json::Str(rec.bonded_stake.0.to_string())),
                    (
                        "unbonding_stake",
                        Json::Str(rec.unbonding_stake.0.to_string()),
                    ),
                    (
                        "unbonding_complete_epoch",
                        match rec.unbonding_complete_epoch {
                            Some(e) => Json::Num(e as i64),
                            None => Json::Null,
                        },
                    ),
                    ("bonded_epoch", Json::Num(rec.bonded_epoch as i64)),
                    (
                        "status",
                        Json::Str(
                            match rec.status() {
                                ValidatorStatus::Bonded => "bonded",
                                ValidatorStatus::Unbonding => "unbonding",
                                ValidatorStatus::Unbonded => "unbonded",
                            }
                            .to_string(),
                        ),
                    ),
                ])),
                None => Err(format!("unknown validator {}", address.to_hex())),
            }
        }
        "get_tx" => {
            // ADR-120: look a transaction up by its
            // signed-transaction hash — the hash `transfer` /
            // `bond` / `submit-tx` print. Finalized first (a
            // linear scan over the snapshot's blocks; there is
            // no transaction index yet), then this node's
            // mempool (pending). An unknown hash is
            // `found: false`, not an error — absence is a
            // normal answer here, like `get_account`'s
            // `exists: false`. Note the pending branch is
            // node-local: there is no mempool gossip
            // (ADR-036), so a transaction pending on another
            // node reads as not found here until it finalizes.
            let hash = hash_param(params, "hash")?;
            let found = {
                let view = ctx
                    .shared
                    .lock()
                    .map_err(|_| "shared view lock poisoned".to_string())?;
                let mut hit = None;
                for fin in &view.blocks {
                    if let Some((index, stx)) = fin
                        .block
                        .transactions
                        .iter()
                        .enumerate()
                        .find(|(_, stx)| stx.hash() == hash)
                    {
                        hit = Some(tx_json(
                            &hash,
                            "finalized",
                            stx,
                            Some((
                                fin.block.header.height,
                                fin.block.header.hash(),
                                index,
                            )),
                        ));
                        break;
                    }
                }
                hit
            };
            if let Some(tx) = found {
                return Ok(tx);
            }
            let pending = {
                let pool = ctx
                    .mempool
                    .lock()
                    .map_err(|_| "mempool lock poisoned".to_string())?;
                pool.get(&hash)
                    .map(|stx| tx_json(&hash, "pending", stx, None))
            };
            match pending {
                Some(tx) => Ok(tx),
                None => Ok(Json::obj(vec![
                    ("found", Json::Bool(false)),
                    ("status", Json::Str("not_found".to_string())),
                    ("tx_hash", Json::Str(hash.to_hex())),
                ])),
            }
        }
        "get_block" => {
            // ADR-120: a finalized block by height or by header
            // hash — the same snapshot scan as `get_tx`. Give
            // exactly one of `height` / `hash`. Unknown is
            // `found: false`, not an error.
            let by_height = params.get("height").and_then(Json::as_u64);
            let by_hash = match params.get("hash") {
                Some(_) => Some(hash_param(params, "hash")?),
                None => None,
            };
            let view = ctx
                .shared
                .lock()
                .map_err(|_| "shared view lock poisoned".to_string())?;
            let fin = match (by_height, by_hash) {
                (Some(height), None) => view
                    .blocks
                    .get(height as usize)
                    .filter(|fin| fin.block.header.height == height),
                (None, Some(hash)) => view
                    .blocks
                    .iter()
                    .find(|fin| fin.block.header.hash() == hash),
                _ => {
                    return Err(
                        "get_block requires exactly one of 'height' or 'hash'".to_string()
                    )
                }
            };
            match fin {
                Some(fin) => Ok(block_json(fin)),
                None => Ok(Json::obj(vec![("found", Json::Bool(false))])),
            }
        }
        "health" => {
            // Phase 9 (ADR-048): operator health, for the
            // testnet monitoring checklist (docs/testnet/
            // MONITORING.md). All fields are local observations
            // of this node only — they are not consensus data and
            // must never be compared across nodes except for
            // height/state_root agreement (checked separately).
            let view = ctx
                .shared
                .lock()
                .map_err(|_| "shared view lock poisoned".to_string())?;
            let mempool = ctx
                .mempool
                .lock()
                .map_err(|_| "mempool lock poisoned".to_string())?;
            let now = unix_now_secs();
            let uptime = now.saturating_sub(view.started_at_unix);
            let since_block = now.saturating_sub(view.last_finalized_at_unix);
            Ok(Json::obj(vec![
                ("chain_id", Json::Num(ctx.info.chain_id as i64)),
                ("height", Json::Num(view.height as i64)),
                ("state_root", Json::Str(view.state.state_root().to_hex())),
                ("epoch", Json::Num(view.state.current_epoch as i64)),
                ("peers", Json::Num(view.peer_count as i64)),
                ("mempool_txs", Json::Num(mempool.len() as i64)),
                ("uptime_secs", Json::Num(uptime as i64)),
                ("seconds_since_last_block", Json::Num(since_block as i64)),
                ("healthy", Json::Bool(since_block <= HEALTH_STALL_SECS)),
                ("node_id", Json::Str(ctx.info.node_id.clone())),
                ("listen_addr", Json::Str(ctx.info.listen_addr.clone())),
            ]))
        }
        "agent_status" => {
            let view = ctx
                .shared
                .lock()
                .map_err(|_| "shared view lock poisoned".to_string())?;
            match &view.agent_status {
                Some(s) => Ok(Json::obj(vec![
                    ("agent_id", Json::Str(s.agent_id.clone())),
                    ("address", Json::Str(s.address.clone())),
                    ("payout_address", Json::Str(s.payout_address.clone())),
                    ("enabled", Json::Bool(s.enabled)),
                    (
                        "permissions",
                        Json::Arr(s.permissions.iter().map(|p| Json::Str(p.clone())).collect()),
                    ),
                    (
                        "hash_budget_per_tick",
                        Json::Num(s.hash_budget_per_tick as i64),
                    ),
                    ("tasks_created", Json::Num(s.tasks_created as i64)),
                    ("claims_submitted", Json::Num(s.claims_submitted as i64)),
                    ("claims_verified", Json::Num(s.claims_verified as i64)),
                    ("points_earned", Json::Num(s.points_earned as i64)),
                    ("hashes_computed", Json::Num(s.hashes_computed as i64)),
                    ("actions", Json::Num(s.actions as i64)),
                    ("last_action", Json::Str(s.last_action.clone())),
                    ("last_action_at", Json::Num(s.last_action_at as i64)),
                ])),
                None => Err("agent loop is not enabled on this node".to_string()),
            }
        }
        other => Err(format!("unknown method '{other}'")),
    }
}

fn task_params_json(params: &TaskParams) -> Json {
    match params {
        TaskParams::HashPuzzle { target } => Json::obj(vec![
            ("kind", Json::Str("hash-puzzle".to_string())),
            ("target", Json::Str(target.to_hex())),
        ]),
        TaskParams::KnownAnswer {
            function,
            input,
            expected_output_hash,
        } => Json::obj(vec![
            ("kind", Json::Str("known-answer".to_string())),
            ("function", Json::Num(*function as i64)),
            ("input", Json::Str(to_hex(input))),
            (
                "expected_output_hash",
                Json::Str(expected_output_hash.to_hex()),
            ),
        ]),
        TaskParams::Benchmark {
            benchmark_id,
            workload_hash,
            expected_score_hash,
        } => Json::obj(vec![
            ("kind", Json::Str("benchmark".to_string())),
            ("benchmark_id", Json::Num(*benchmark_id as i64)),
            ("workload_hash", Json::Str(workload_hash.to_hex())),
            (
                "expected_score_hash",
                Json::Str(expected_score_hash.to_hex()),
            ),
        ]),
        TaskParams::DataTransform {
            input_hash,
            expected_output_hash,
        } => Json::obj(vec![
            ("kind", Json::Str("data-transform".to_string())),
            ("input_hash", Json::Str(input_hash.to_hex())),
            (
                "expected_output_hash",
                Json::Str(expected_output_hash.to_hex()),
            ),
        ]),
        TaskParams::StorageRetrieve { data_hash, size } => Json::obj(vec![
            ("kind", Json::Str("storage-retrieve".to_string())),
            ("data_hash", Json::Str(data_hash.to_hex())),
            ("size", Json::Num(*size as i64)),
        ]),
        TaskParams::Relay => Json::obj(vec![("kind", Json::Str("relay".to_string()))]),
        TaskParams::AiInference {
            model_hash,
            prompt_hash,
            expected_output_hash,
            seed,
        } => Json::obj(vec![
            ("kind", Json::Str("ai-inference".to_string())),
            ("model_hash", Json::Str(model_hash.to_hex())),
            ("prompt_hash", Json::Str(prompt_hash.to_hex())),
            (
                "expected_output_hash",
                Json::Str(expected_output_hash.to_hex()),
            ),
            ("seed", Json::Num(*seed as i64)),
        ]),
    }
}

fn task_json(task: &TaskRecord) -> Json {
    Json::obj(vec![
        ("id", Json::Str(task.id.to_hex())),
        ("kind", Json::Str(task.spec.kind().name().to_string())),
        ("creator", Json::Str(task.creator.to_hex())),
        (
            "status",
            Json::Str(
                if task.status == TaskStatus::Open {
                    "open"
                } else {
                    "closed"
                }
                .to_string(),
            ),
        ),
        ("created_epoch", Json::Num(task.created_epoch as i64)),
        ("params", task_params_json(&task.spec.params)),
    ])
}

fn claim_json(claim: &ClaimRecord) -> Json {
    let status = match claim.status {
        sicash_core::ClaimStatus::Submitted => "submitted",
        sicash_core::ClaimStatus::Verified => "verified",
        sicash_core::ClaimStatus::Rejected => "rejected",
    };
    Json::obj(vec![
        ("id", Json::Str(claim.id.to_hex())),
        ("task_id", Json::Str(claim.task_id.to_hex())),
        ("claimant", Json::Str(claim.claimant.to_hex())),
        ("evidence", Json::Str(to_hex(&claim.evidence))),
        ("status", Json::Str(status.to_string())),
        (
            "reject_reason",
            match &claim.reject_reason {
                Some(r) => Json::Str(format!("{r:?}")),
                None => Json::Null,
            },
        ),
        ("points_awarded", Json::Num(claim.points_awarded as i64)),
        (
            "verified_by",
            match &claim.verified_by {
                Some(a) => Json::Str(a.to_hex()),
                None => Json::Null,
            },
        ),
        ("dispute_count", Json::Num(claim.dispute_count as i64)),
        ("created_epoch", Json::Num(claim.created_epoch as i64)),
        (
            "verified_epoch",
            match claim.verified_epoch {
                Some(e) => Json::Num(e as i64),
                None => Json::Null,
            },
        ),
    ])
}

/// The `get_tx` result for one found transaction (ADR-120).
/// `status` is `finalized` (with `block` = height, block hash,
/// index in the block) or `pending` (mempool only, no block).
/// Amounts are decimal strings, like balances everywhere else
/// in this RPC. Kind names match the CLI command names
/// (`transfer`, `bond`, `task-create`, …) so the output of
/// `sicash-node tx` reads in the same vocabulary as the
/// commands that created the transaction.
fn tx_json(
    hash: &Hash,
    status: &str,
    stx: &SignedTransaction,
    block: Option<(u64, Hash, usize)>,
) -> Json {
    let tx = &stx.tx;
    let mut fields = vec![
        ("found", Json::Bool(true)),
        ("status", Json::Str(status.to_string())),
        ("tx_hash", Json::Str(hash.to_hex())),
        ("sender", Json::Str(tx.sender.to_hex())),
        ("nonce", Json::Num(tx.nonce as i64)),
        ("memo", Json::Str(to_hex(&tx.memo))),
    ];
    if let Some((height, block_hash, index)) = block {
        fields.push(("block_height", Json::Num(height as i64)));
        fields.push(("block_hash", Json::Str(block_hash.to_hex())));
        fields.push(("tx_index", Json::Num(index as i64)));
    }
    match &tx.body {
        TxBody::Transfer { recipient, amount } => {
            fields.push(("kind", Json::Str("transfer".to_string())));
            fields.push(("recipient", Json::Str(recipient.to_hex())));
            fields.push(("amount", Json::Str(amount.0.to_string())));
        }
        TxBody::Bond { pubkey, amount } => {
            fields.push(("kind", Json::Str("bond".to_string())));
            fields.push(("pubkey", Json::Str(to_hex(pubkey))));
            fields.push(("amount", Json::Str(amount.0.to_string())));
        }
        TxBody::Unbond { amount } => {
            fields.push(("kind", Json::Str("unbond".to_string())));
            fields.push(("amount", Json::Str(amount.0.to_string())));
        }
        TxBody::CompleteUnbond => {
            fields.push(("kind", Json::Str("complete-unbond".to_string())));
        }
        TxBody::Vcr(VcrOp::TaskCreate { spec }) => {
            fields.push(("kind", Json::Str("task-create".to_string())));
            fields.push(("task_kind", Json::Str(spec.kind().name().to_string())));
            fields.push(("params", task_params_json(&spec.params)));
        }
        TxBody::Vcr(VcrOp::ClaimSubmit { task_id, evidence }) => {
            fields.push(("kind", Json::Str("claim-submit".to_string())));
            fields.push(("task_id", Json::Str(task_id.to_hex())));
            fields.push(("evidence", Json::Str(to_hex(evidence))));
        }
        TxBody::Vcr(VcrOp::ClaimVerify { claim_id }) => {
            fields.push(("kind", Json::Str("claim-verify".to_string())));
            fields.push(("claim_id", Json::Str(claim_id.to_hex())));
        }
        TxBody::Vcr(VcrOp::ClaimDispute { claim_id, reason }) => {
            fields.push(("kind", Json::Str("claim-dispute".to_string())));
            fields.push(("claim_id", Json::Str(claim_id.to_hex())));
            fields.push((
                "reason",
                Json::Str(
                    match reason {
                        DisputeReason::Reverification => "reverification",
                        DisputeReason::CopiedEvidence => "copied",
                    }
                    .to_string(),
                ),
            ));
        }
        TxBody::Bridge(BridgeOp::Lock {
            src_chain_id,
            dest_chain_id,
            recipient,
            amount,
        }) => {
            fields.push(("kind", Json::Str("bridge-lock".to_string())));
            fields.push(("src_chain_id", Json::Num(*src_chain_id as i64)));
            fields.push(("dest_chain_id", Json::Num(*dest_chain_id as i64)));
            fields.push(("recipient", Json::Str(recipient.to_hex())));
            fields.push(("amount", Json::Str(amount.0.to_string())));
        }
        TxBody::Bridge(BridgeOp::Burn {
            src_chain_id,
            dest_chain_id,
            recipient,
            amount,
        }) => {
            fields.push(("kind", Json::Str("bridge-burn".to_string())));
            fields.push(("src_chain_id", Json::Num(*src_chain_id as i64)));
            fields.push(("dest_chain_id", Json::Num(*dest_chain_id as i64)));
            fields.push(("recipient", Json::Str(recipient.to_hex())));
            fields.push(("amount", Json::Str(amount.0.to_string())));
        }
        TxBody::Bridge(BridgeOp::Mint {
            message,
            source_header,
            source_tx,
            ..
        }) => {
            fields.push(("kind", Json::Str("bridge-mint".to_string())));
            fields.push(("src_chain_id", Json::Num(message.src_chain_id as i64)));
            fields.push(("dest_chain_id", Json::Num(message.dest_chain_id as i64)));
            fields.push(("recipient", Json::Str(message.recipient.to_hex())));
            fields.push(("amount", Json::Str(message.amount.0.to_string())));
            fields.push((
                "source_block_height",
                Json::Num(source_header.height as i64),
            ));
            fields.push((
                "source_block_hash",
                Json::Str(source_header.hash().to_hex()),
            ));
            fields.push(("source_tx_hash", Json::Str(source_tx.hash().to_hex())));
        }
        TxBody::Bridge(BridgeOp::Release {
            message,
            source_header,
            source_tx,
            ..
        }) => {
            fields.push(("kind", Json::Str("bridge-release".to_string())));
            fields.push(("src_chain_id", Json::Num(message.src_chain_id as i64)));
            fields.push(("dest_chain_id", Json::Num(message.dest_chain_id as i64)));
            fields.push(("recipient", Json::Str(message.recipient.to_hex())));
            fields.push(("amount", Json::Str(message.amount.0.to_string())));
            fields.push((
                "source_block_height",
                Json::Num(source_header.height as i64),
            ));
            fields.push((
                "source_block_hash",
                Json::Str(source_header.hash().to_hex()),
            ));
            fields.push(("source_tx_hash", Json::Str(source_tx.hash().to_hex())));
        }
        TxBody::Bridge(BridgeOp::SetUpdate {
            src_chain_id,
            header,
            ..
        }) => {
            fields.push(("kind", Json::Str("bridge-set-update".to_string())));
            fields.push(("src_chain_id", Json::Num(*src_chain_id as i64)));
            fields.push(("source_block_height", Json::Num(header.height as i64)));
            fields.push(("source_block_hash", Json::Str(header.hash().to_hex())));
        }
    }
    Json::obj(fields)
}

/// The `get_block` result for one finalized block (ADR-120):
/// header fields plus the transaction hashes in block order
/// (each one is then a `get_tx` lookup away).
fn block_json(fin: &FinalizedBlock) -> Json {
    let header = &fin.block.header;
    Json::obj(vec![
        ("found", Json::Bool(true)),
        ("height", Json::Num(header.height as i64)),
        ("hash", Json::Str(header.hash().to_hex())),
        ("prev_hash", Json::Str(header.prev_hash.to_hex())),
        ("state_root", Json::Str(header.state_root.to_hex())),
        ("tx_root", Json::Str(header.tx_root.to_hex())),
        ("timestamp", Json::Num(header.timestamp as i64)),
        ("proposer", Json::Str(header.proposer.to_hex())),
        (
            "tx_count",
            Json::Num(fin.block.transactions.len() as i64),
        ),
        (
            "tx_hashes",
            Json::Arr(
                fin.block
                    .transactions
                    .iter()
                    .map(|stx| Json::Str(stx.hash().to_hex()))
                    .collect(),
            ),
        ),
    ])
}

/// Where the RPC lives: loopback TCP (the Phase 6 default) or
/// a Unix socket (Phase 10, ADR-050). The CLI takes either
/// `--rpc <host:port>` or `--rpc-socket <path>`; giving both to
/// one command is refused as ambiguous (the caller must say
/// which target it means).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RpcTarget {
    Tcp(String),
    Unix(PathBuf),
}

impl RpcTarget {
    /// The default target: loopback TCP.
    pub fn tcp(addr: &str) -> Self {
        RpcTarget::Tcp(addr.to_string())
    }

    /// A Unix socket target.
    pub fn unix(path: &Path) -> Self {
        RpcTarget::Unix(path.to_path_buf())
    }
}

/// Call an RPC method on a node at `target` and return the
/// `result` value, or the error string. This is the client the
/// CLI uses; it dials TCP or a Unix socket as the target says.
pub fn rpc_call_target(target: &RpcTarget, method: &str, params: Json) -> Result<Json, String> {
    match target {
        RpcTarget::Tcp(addr) => rpc_call(addr, method, params),
        RpcTarget::Unix(path) => rpc_call_unix(path, method, params),
    }
}

/// Build the HTTP request body for one RPC call.
fn rpc_request_body(method: &str, params: Json) -> String {
    Json::obj(vec![
        ("method", Json::Str(method.to_string())),
        ("params", params),
    ])
    .to_string()
}

/// Parse one RPC reply (the bytes after the HTTP headers) into
/// its `result` value, or the error string. `desc` names the
/// target in error messages.
fn parse_rpc_reply(text: &str, desc: &str) -> Result<Json, String> {
    let reply = Json::parse(text).map_err(|e| format!("RPC reply is not JSON: {e}"))?;
    match reply.get("ok").and_then(Json::as_bool) {
        Some(true) => reply
            .get("result")
            .cloned()
            .ok_or_else(|| "RPC reply has no result".to_string()),
        Some(false) => Err(reply
            .get("error")
            .and_then(Json::as_str)
            .unwrap_or("RPC error")
            .to_string()),
        None => Err(format!("malformed RPC reply from {desc} (no ok field)")),
    }
}

/// Read one HTTP reply (headers + body) from `stream` and
/// return the RPC `result` value, or the error string.
fn read_rpc_reply<S: Read>(mut stream: S, desc: &str) -> Result<Json, String> {
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("cannot read RPC reply: {e}"))?;
    let text = String::from_utf8_lossy(&raw);
    let (_head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("malformed RPC reply from {desc}"))?;
    parse_rpc_reply(body, desc)
}

/// Call an RPC method on a node at `addr` (`host:port`) and
/// return the `result` value, or the error string. This is the
/// client the CLI uses.
pub fn rpc_call(addr: &str, method: &str, params: Json) -> Result<Json, String> {
    let body = rpc_request_body(method, params);
    let mut stream = TcpStream::connect(addr).map_err(|e| {
        format!("cannot connect to RPC at {addr}: {e} (is the node running with RPC enabled?)")
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let request = format!(
        "POST / HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("cannot write RPC request: {e}"))?;
    read_rpc_reply(stream, addr)
}

/// Call an RPC method on a node through its Unix socket at
/// `path` (Phase 10, ADR-050). The protocol is identical to
/// the TCP client; only the dial differs.
pub fn rpc_call_unix(path: &Path, method: &str, params: Json) -> Result<Json, String> {
    let body = rpc_request_body(method, params);
    let mut stream = UnixStream::connect(path).map_err(|e| {
        format!(
            "cannot connect to RPC socket at {}: {e} (is the node running with rpc_socket set?)",
            path.display()
        )
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let request = format!(
        "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("cannot write RPC request: {e}"))?;
    read_rpc_reply(stream, &path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use sicash_core::{Amount, Genesis, Transaction, TxBody, DEV_CHAIN_ID};

    fn test_ctx() -> RpcContext {
        let mut genesis = Genesis::empty(DEV_CHAIN_ID);
        let ka = SigningKey::from_bytes(&[0x11; 32]);
        let addr = Address::from_pubkey(&ka.verifying_key().to_bytes());
        genesis.initial_balances.insert(addr, Amount(1_000_000));
        let state = genesis.into_state();
        RpcContext {
            info: RpcInfo {
                chain_id: DEV_CHAIN_ID,
                node_id: "test-node".to_string(),
                address: addr.to_hex(),
                listen_addr: "127.0.0.1:9333".to_string(),
                rpc_addr: "127.0.0.1:9443".to_string(),
            },
            shared: Arc::new(Mutex::new(SharedView::new(state))),
            mempool: Arc::new(Mutex::new(Mempool::with_defaults())),
        }
    }

    fn call(ctx: &RpcContext, method: &str, params: Json) -> Json {
        let req = Json::obj(vec![
            ("method", Json::Str(method.to_string())),
            ("params", params),
        ]);
        dispatch(&req, ctx)
    }

    fn ok(result: Json) -> Json {
        assert_eq!(result.get("ok").and_then(Json::as_bool), Some(true));
        result.get("result").unwrap().clone()
    }

    fn err(result: Json) -> String {
        assert_eq!(result.get("ok").and_then(Json::as_bool), Some(false));
        result
            .get("error")
            .and_then(Json::as_str)
            .unwrap()
            .to_string()
    }

    #[test]
    fn loopback_check() {
        assert!(is_loopback_addr("127.0.0.1:9443"));
        assert!(is_loopback_addr("[::1]:9443"));
        assert!(!is_loopback_addr("0.0.0.0:9443"));
        assert!(!is_loopback_addr("192.168.1.2:9443"));
        assert!(!is_loopback_addr("localhost:9443"));
        assert!(!is_loopback_addr("9443"));
    }

    #[test]
    fn health_reports_uptime_and_liveness() {
        // Phase 9 (ADR-048): a fresh node is healthy — the last
        // finalized block is "now" at startup — and reports its
        // uptime and peer count.
        let ctx = test_ctx();
        let h = ok(call(&ctx, "health", Json::Obj(vec![])));
        assert_eq!(h.get("chain_id").and_then(Json::as_u64), Some(DEV_CHAIN_ID));
        assert_eq!(h.get("height").and_then(Json::as_u64), Some(0));
        assert_eq!(h.get("healthy").and_then(Json::as_bool), Some(true));
        assert!(
            h.get("seconds_since_last_block")
                .and_then(Json::as_u64)
                .unwrap()
                <= 1,
            "a fresh node finalised 'just now'"
        );
        assert!(h.get("uptime_secs").and_then(Json::as_u64).is_some());
        // A node whose last block was long ago is unhealthy.
        // (Simulate by moving the timestamp back in the view.)
        {
            let mut view = ctx.shared.lock().unwrap();
            view.last_finalized_at_unix = view
                .last_finalized_at_unix
                .saturating_sub(HEALTH_STALL_SECS + 1);
        }
        let h = ok(call(&ctx, "health", Json::Obj(vec![])));
        assert_eq!(h.get("healthy").and_then(Json::as_bool), Some(false));
        assert!(
            h.get("seconds_since_last_block")
                .and_then(Json::as_u64)
                .unwrap()
                > HEALTH_STALL_SECS
        );
    }

    #[test]
    fn node_status_and_account_queries() {
        let ctx = test_ctx();
        let status = ok(call(&ctx, "node_status", Json::Obj(vec![])));
        assert_eq!(
            status.get("chain_id").and_then(Json::as_u64),
            Some(DEV_CHAIN_ID)
        );
        assert_eq!(status.get("mempool_txs").and_then(Json::as_u64), Some(0));
        let ka = SigningKey::from_bytes(&[0x11; 32]);
        let addr = Address::from_pubkey(&ka.verifying_key().to_bytes());
        let acc = ok(call(
            &ctx,
            "get_account",
            Json::obj(vec![("address", Json::Str(addr.to_hex()))]),
        ));
        assert_eq!(acc.get("exists").and_then(Json::as_bool), Some(true));
        assert_eq!(acc.get("balance").and_then(Json::as_str), Some("1000000"));
        assert_eq!(acc.get("nonce").and_then(Json::as_u64), Some(0));
        assert_eq!(acc.get("pending").and_then(Json::as_u64), Some(0));
        // An unknown address: exists=false, zero balance/nonce.
        let stranger = Address::from_pubkey(&[0x99; 32]);
        let acc = ok(call(
            &ctx,
            "get_account",
            Json::obj(vec![("address", Json::Str(stranger.to_hex()))]),
        ));
        assert_eq!(acc.get("exists").and_then(Json::as_bool), Some(false));
        assert_eq!(acc.get("balance").and_then(Json::as_str), Some("0"));
    }

    #[test]
    fn submit_tx_roundtrip_through_dispatch() {
        let ctx = test_ctx();
        let ka = SigningKey::from_bytes(&[0x11; 32]);
        let addr = Address::from_pubkey(&ka.verifying_key().to_bytes());
        let other = Address::from_pubkey(&[0x22; 32]);
        let tx = Transaction {
            sender: addr,
            nonce: 0,
            memo: Vec::new(),
            body: TxBody::Transfer {
                recipient: other,
                amount: Amount(100),
            },
        };
        let stx = SignedTransaction::sign(DEV_CHAIN_ID, tx, &ka);
        let result = ok(call(
            &ctx,
            "submit_tx",
            Json::obj(vec![("tx", Json::Str(to_hex(&stx.encode())))]),
        ));
        assert_eq!(
            result.get("status").and_then(Json::as_str),
            Some("accepted")
        );
        assert_eq!(
            result.get("tx_hash").and_then(Json::as_str),
            Some(stx.hash().to_hex()).as_deref()
        );
        // The same transaction again is a duplicate.
        let dup = call(
            &ctx,
            "submit_tx",
            Json::obj(vec![("tx", Json::Str(to_hex(&stx.encode())))]),
        );
        assert!(err(dup).contains("duplicate"));
        // node_status now shows one mempool transaction.
        let status = ok(call(&ctx, "node_status", Json::Obj(vec![])));
        assert_eq!(status.get("mempool_txs").and_then(Json::as_u64), Some(1));
    }

    #[test]
    fn submit_tx_rejects_bad_signature_and_garbage() {
        let ctx = test_ctx();
        // Not hex.
        let bad = call(
            &ctx,
            "submit_tx",
            Json::obj(vec![("tx", Json::Str("zz".to_string()))]),
        );
        assert!(err(bad).contains("not hex"));
        // Hex, but not a signed transaction.
        let bad = call(
            &ctx,
            "submit_tx",
            Json::obj(vec![("tx", Json::Str("00".to_string()))]),
        );
        assert!(err(bad).contains("cannot decode"));
        // A transaction signed for the wrong chain.
        let ka = SigningKey::from_bytes(&[0x11; 32]);
        let addr = Address::from_pubkey(&ka.verifying_key().to_bytes());
        let tx = Transaction {
            sender: addr,
            nonce: 0,
            memo: Vec::new(),
            body: TxBody::Transfer {
                recipient: addr,
                amount: Amount(1),
            },
        };
        let stx = SignedTransaction::sign(DEV_CHAIN_ID + 1, tx, &ka);
        let bad = call(
            &ctx,
            "submit_tx",
            Json::obj(vec![("tx", Json::Str(to_hex(&stx.encode())))]),
        );
        assert!(err(bad).contains("mempool rejected"));
    }

    #[test]
    fn unknown_method_and_missing_params_are_errors() {
        let ctx = test_ctx();
        assert!(err(call(&ctx, "nope", Json::Obj(vec![]))).contains("unknown method"));
        assert!(err(call(
            &ctx,
            "get_account",
            Json::obj(vec![("address", Json::Str("short".to_string()))])
        ))
        .contains("not hex"));
        assert!(err(call(&ctx, "get_account", Json::Obj(vec![]))).contains("missing"));
        // agent_status errors when the agent loop is off.
        assert!(err(call(&ctx, "agent_status", Json::Obj(vec![]))).contains("not enabled"));
    }

    #[test]
    fn rpc_over_a_real_socket() {
        // The full path: bind a listener on an ephemeral
        // loopback port, serve in a background thread, and call
        // it with the real client.
        let ctx = test_ctx();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        std::thread::Builder::new()
            .name("sicash-test-rpc".to_string())
            .spawn(move || serve(listener, ctx))
            .unwrap();
        // Give the server a moment to start accepting.
        std::thread::sleep(std::time::Duration::from_millis(50));
        let status = rpc_call(&addr, "node_status", Json::Obj(vec![])).unwrap();
        assert_eq!(
            status.get("chain_id").and_then(Json::as_u64),
            Some(DEV_CHAIN_ID)
        );
        let e = rpc_call(&addr, "nope", Json::Obj(vec![])).unwrap_err();
        assert!(e.contains("unknown method"));
    }

    #[test]
    fn rpc_rejects_non_loopback_host_and_browser_csrf_shapes() {
        // Audit R3: the loopback RPC must not be drivable by
        // a browser. A DNS-rebinding Host, a `text/plain`
        // simple-request Content-Type (the CSRF shape that
        // skips CORS preflight), and a non-loopback Origin
        // are all refused before dispatch; the node's own
        // client shape still works.
        assert!(host_header_is_loopback("127.0.0.1:9443"));
        assert!(host_header_is_loopback("127.0.0.1"));
        assert!(host_header_is_loopback("[::1]:9443"));
        assert!(host_header_is_loopback("localhost"));
        assert!(!host_header_is_loopback("evil.example:9443"));
        assert!(!host_header_is_loopback("127.0.0.1.evil.example"));
        assert!(!host_header_is_loopback("0.0.0.0:9443"));
        assert!(is_json_content_type("application/json"));
        assert!(is_json_content_type("application/json; charset=utf-8"));
        assert!(!is_json_content_type("text/plain"));
        assert!(origin_is_loopback("http://127.0.0.1:8080"));
        assert!(!origin_is_loopback("https://evil.example"));
        assert!(!origin_is_loopback("null"));

        let ctx = test_ctx();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        std::thread::Builder::new()
            .name("sicash-test-rpc-r3".to_string())
            .spawn(move || serve(listener, ctx))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let body = "{\"method\":\"node_status\",\"params\":{}}";
        let raw = |request: String| -> String {
            let mut s = TcpStream::connect(&addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            s.write_all(request.as_bytes()).unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        };
        let mk = |host: &str, ctype: &str, origin: Option<&str>| -> String {
            let origin_line = origin
                .map(|o| format!("Origin: {o}\r\n"))
                .unwrap_or_default();
            format!(
                "POST / HTTP/1.1\r\nHost: {host}\r\nContent-Type: {ctype}\r\n{origin_line}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        };
        // Rebinding Host: refused, method never dispatched.
        let r = raw(mk("evil.example", "application/json", None));
        assert!(r.contains("403"), "{r}");
        assert!(!r.contains("chain_id"), "{r}");
        // CSRF simple-request shape: refused.
        let r = raw(mk(&addr, "text/plain", None));
        assert!(r.contains("415"), "{r}");
        // Browser fetch from a web origin: refused.
        let r = raw(mk(&addr, "application/json", Some("https://evil.example")));
        assert!(r.contains("403"), "{r}");
        // Missing Host: refused.
        let r = raw(format!(
            "POST / HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ));
        assert!(r.contains("403"), "{r}");
        // The node's own client shape still works.
        let status = rpc_call(&addr, "node_status", Json::Obj(vec![])).unwrap();
        assert_eq!(
            status.get("chain_id").and_then(Json::as_u64),
            Some(DEV_CHAIN_ID)
        );
    }

    fn test_sock_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sicash-test-rpc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rpc_over_a_unix_socket() {
        // Phase 10 (ADR-050): the same dispatch, the same
        // client shape, over a Unix socket — submit a
        // transaction and read state through it.
        let ctx = test_ctx();
        let dir = test_sock_dir("unix");
        let path = dir.join("sicash.sock");
        let listener = bind_unix_socket(&path).unwrap();
        // The socket file is owner-only from the bind.
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        std::thread::Builder::new()
            .name("sicash-test-rpc-unix".to_string())
            .spawn(move || serve_unix(listener, ctx))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let status = rpc_call_unix(&path, "node_status", Json::Obj(vec![])).unwrap();
        assert_eq!(
            status.get("chain_id").and_then(Json::as_u64),
            Some(DEV_CHAIN_ID)
        );
        // The target wrapper dials the socket too.
        let target = RpcTarget::unix(&path);
        let status = rpc_call_target(&target, "node_status", Json::Obj(vec![])).unwrap();
        assert_eq!(status.get("height").and_then(Json::as_u64), Some(0));
        // Submit a transaction through the socket.
        let ka = SigningKey::from_bytes(&[0x11; 32]);
        let addr = Address::from_pubkey(&ka.verifying_key().to_bytes());
        let other = Address::from_pubkey(&[0x22; 32]);
        let tx = Transaction {
            sender: addr,
            nonce: 0,
            memo: Vec::new(),
            body: TxBody::Transfer {
                recipient: other,
                amount: Amount(100),
            },
        };
        let stx = SignedTransaction::sign(DEV_CHAIN_ID, tx, &ka);
        let result = rpc_call_unix(
            &path,
            "submit_tx",
            Json::obj(vec![("tx", Json::Str(to_hex(&stx.encode())))]),
        )
        .unwrap();
        assert_eq!(
            result.get("status").and_then(Json::as_str),
            Some("accepted")
        );
        let status = rpc_call_unix(&path, "node_status", Json::Obj(vec![])).unwrap();
        assert_eq!(status.get("mempool_txs").and_then(Json::as_u64), Some(1));
        // An unknown method errors the same way over the socket.
        let e = rpc_call_unix(&path, "nope", Json::Obj(vec![])).unwrap_err();
        assert!(e.contains("unknown method"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn get_validator_reports_the_record() {
        // Phase 10 (ADR-051): the RPC view of a validator
        // record, and the error for a non-validator.
        let ctx = test_ctx();
        let ka = SigningKey::from_bytes(&[0x11; 32]);
        let pubkey = ka.verifying_key().to_bytes();
        let addr = Address::from_pubkey(&pubkey);
        let stranger = Address::from_pubkey(&[0x99; 32]);
        let missing = call(
            &ctx,
            "get_validator",
            Json::obj(vec![("address", Json::Str(stranger.to_hex()))]),
        );
        assert!(err(missing).contains("unknown validator"));
        {
            let mut view = ctx.shared.lock().unwrap();
            view.state.bond(&addr, &pubkey, Amount(250)).unwrap();
        }
        let v = ok(call(
            &ctx,
            "get_validator",
            Json::obj(vec![("address", Json::Str(addr.to_hex()))]),
        ));
        assert_eq!(v.get("bonded_stake").and_then(Json::as_str), Some("250"));
        assert_eq!(v.get("unbonding_stake").and_then(Json::as_str), Some("0"));
        assert_eq!(v.get("status").and_then(Json::as_str), Some("bonded"));
        assert_eq!(v.get("bonded_epoch").and_then(Json::as_u64), Some(0));
        assert_eq!(
            v.get("pubkey").and_then(Json::as_str),
            Some(to_hex(&pubkey)).as_deref()
        );
    }

    #[test]
    fn unix_socket_stale_file_is_reclaimed_but_live_is_not_stolen() {
        // Phase 10 (ADR-050): a stale socket file (a previous
        // node killed before removing it) is reclaimed; a
        // socket with a live listener behind it is refused.
        let dir = test_sock_dir("stale");
        let path = dir.join("sicash.sock");
        // Stale: bind, then drop the listener without removing
        // the file (what a killed node leaves behind).
        {
            let listener = bind_unix_socket(&path).unwrap();
            drop(listener);
        }
        assert!(path.exists());
        // Nothing answers the probe connect, so the rebind
        // succeeds and reclaims the path.
        let listener = bind_unix_socket(&path).unwrap();
        // Live: serve on it, and a second bind is refused.
        let ctx = test_ctx();
        std::thread::Builder::new()
            .name("sicash-test-rpc-stale".to_string())
            .spawn(move || serve_unix(listener, ctx))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let refused = bind_unix_socket(&path);
        assert!(refused.is_err());
        assert!(refused.unwrap_err().to_string().contains("already in use"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A finalized block at `height` carrying `txs`, for the
    /// ADR-120 lookup tests. The header fields other than
    /// height/tx_root are inert: the lookup never applies the
    /// block, it only reads it.
    fn fin_block(height: u64, txs: Vec<SignedTransaction>) -> FinalizedBlock {
        use sicash_core::{Block, BlockHeader, PROTOCOL_VERSION};
        let ka = SigningKey::from_bytes(&[0x11; 32]);
        let pubkey = ka.verifying_key().to_bytes();
        FinalizedBlock {
            block: Block {
                header: BlockHeader {
                    protocol_version: PROTOCOL_VERSION,
                    chain_id: DEV_CHAIN_ID,
                    height,
                    prev_hash: Hash::zero(),
                    tx_root: Block::compute_tx_root(&txs),
                    state_root: Hash::zero(),
                    timestamp: 1_800_000_000 + height,
                    proposer: Address::from_pubkey(&pubkey),
                    proposer_pubkey: pubkey,
                    nonce: 0,
                    target: [0xFF; 32],
                },
                transactions: txs,
            },
            precommits: vec![],
            evidence: vec![],
        }
    }

    #[test]
    fn get_tx_finalized_pending_and_unknown() {
        // ADR-120: a transaction in a finalized block reports
        // its block; one only in the mempool reports pending;
        // an unknown hash is found=false, not an error.
        let ctx = test_ctx();
        let ka = SigningKey::from_bytes(&[0x11; 32]);
        let addr = Address::from_pubkey(&ka.verifying_key().to_bytes());
        let other = Address::from_pubkey(&[0x22; 32]);
        let transfer = SignedTransaction::sign(
            DEV_CHAIN_ID,
            Transaction {
                sender: addr,
                nonce: 0,
                memo: Vec::new(),
                body: TxBody::Transfer {
                    recipient: other,
                    amount: Amount(100),
                },
            },
            &ka,
        );
        let bond = SignedTransaction::sign(
            DEV_CHAIN_ID,
            Transaction {
                sender: addr,
                nonce: 1,
                memo: Vec::new(),
                body: TxBody::Bond {
                    pubkey: ka.verifying_key().to_bytes(),
                    amount: Amount(1_000),
                },
            },
            &ka,
        );
        let block = fin_block(1, vec![transfer.clone(), bond.clone()]);
        let block_hash = block.block.header.hash();
        {
            let mut view = ctx.shared.lock().unwrap();
            view.blocks = vec![fin_block(0, vec![]), block];
            view.height = 1;
        }
        // Finalized transfer, index 0.
        let tx = ok(call(
            &ctx,
            "get_tx",
            Json::obj(vec![("hash", Json::Str(transfer.hash().to_hex()))]),
        ));
        assert_eq!(tx.get("found").and_then(Json::as_bool), Some(true));
        assert_eq!(tx.get("status").and_then(Json::as_str), Some("finalized"));
        assert_eq!(tx.get("kind").and_then(Json::as_str), Some("transfer"));
        assert_eq!(
            tx.get("sender").and_then(Json::as_str),
            Some(addr.to_hex()).as_deref()
        );
        assert_eq!(
            tx.get("recipient").and_then(Json::as_str),
            Some(other.to_hex()).as_deref()
        );
        assert_eq!(tx.get("amount").and_then(Json::as_str), Some("100"));
        assert_eq!(tx.get("nonce").and_then(Json::as_u64), Some(0));
        assert_eq!(tx.get("block_height").and_then(Json::as_u64), Some(1));
        assert_eq!(
            tx.get("block_hash").and_then(Json::as_str),
            Some(block_hash.to_hex()).as_deref()
        );
        assert_eq!(tx.get("tx_index").and_then(Json::as_u64), Some(0));
        // Finalized bond, index 1.
        let tx = ok(call(
            &ctx,
            "get_tx",
            Json::obj(vec![("hash", Json::Str(bond.hash().to_hex()))]),
        ));
        assert_eq!(tx.get("kind").and_then(Json::as_str), Some("bond"));
        assert_eq!(tx.get("amount").and_then(Json::as_str), Some("1000"));
        assert_eq!(tx.get("tx_index").and_then(Json::as_u64), Some(1));
        // Unknown hash: found=false, not an error.
        let tx = ok(call(
            &ctx,
            "get_tx",
            Json::obj(vec![("hash", Json::Str(Hash::zero().to_hex()))]),
        ));
        assert_eq!(tx.get("found").and_then(Json::as_bool), Some(false));
        assert_eq!(tx.get("status").and_then(Json::as_str), Some("not_found"));
        // Pending: submit a fresh transfer (the snapshot state
        // nonce is still 0 — the fake block above was never
        // applied to it) and look it up before it finalizes.
        let pending = SignedTransaction::sign(
            DEV_CHAIN_ID,
            Transaction {
                sender: addr,
                nonce: 0,
                memo: Vec::new(),
                body: TxBody::Transfer {
                    recipient: other,
                    amount: Amount(55),
                },
            },
            &ka,
        );
        let submitted = ok(call(
            &ctx,
            "submit_tx",
            Json::obj(vec![("tx", Json::Str(to_hex(&pending.encode())))]),
        ));
        assert_eq!(
            submitted.get("tx_hash").and_then(Json::as_str),
            Some(pending.hash().to_hex()).as_deref()
        );
        let tx = ok(call(
            &ctx,
            "get_tx",
            Json::obj(vec![("hash", Json::Str(pending.hash().to_hex()))]),
        ));
        assert_eq!(tx.get("found").and_then(Json::as_bool), Some(true));
        assert_eq!(tx.get("status").and_then(Json::as_str), Some("pending"));
        assert_eq!(tx.get("amount").and_then(Json::as_str), Some("55"));
        assert!(tx.get("block_height").is_none());
        // A malformed hash is an error, not a silent not-found.
        assert!(err(call(
            &ctx,
            "get_tx",
            Json::obj(vec![("hash", Json::Str("zz".to_string()))])
        ))
        .contains("not hex"));
    }

    #[test]
    fn get_block_by_height_and_hash() {
        // ADR-120: block lookup by height or header hash;
        // unknown is found=false; both/neither params error.
        let ctx = test_ctx();
        let ka = SigningKey::from_bytes(&[0x11; 32]);
        let addr = Address::from_pubkey(&ka.verifying_key().to_bytes());
        let transfer = SignedTransaction::sign(
            DEV_CHAIN_ID,
            Transaction {
                sender: addr,
                nonce: 0,
                memo: Vec::new(),
                body: TxBody::Transfer {
                    recipient: addr,
                    amount: Amount(7),
                },
            },
            &ka,
        );
        let block = fin_block(1, vec![transfer.clone()]);
        let block_hash = block.block.header.hash();
        {
            let mut view = ctx.shared.lock().unwrap();
            view.blocks = vec![fin_block(0, vec![]), block];
            view.height = 1;
        }
        let by_height = ok(call(
            &ctx,
            "get_block",
            Json::obj(vec![("height", Json::Num(1))]),
        ));
        assert_eq!(by_height.get("found").and_then(Json::as_bool), Some(true));
        assert_eq!(by_height.get("height").and_then(Json::as_u64), Some(1));
        assert_eq!(
            by_height.get("hash").and_then(Json::as_str),
            Some(block_hash.to_hex()).as_deref()
        );
        assert_eq!(by_height.get("tx_count").and_then(Json::as_u64), Some(1));
        let hashes = by_height.get("tx_hashes").and_then(Json::as_arr).unwrap();
        assert_eq!(hashes.len(), 1);
        assert_eq!(
            hashes[0].as_str(),
            Some(transfer.hash().to_hex()).as_deref()
        );
        let by_hash = ok(call(
            &ctx,
            "get_block",
            Json::obj(vec![("hash", Json::Str(block_hash.to_hex()))]),
        ));
        assert_eq!(by_hash.get("height").and_then(Json::as_u64), Some(1));
        // Genesis (height 0) is a real block with no txs.
        let genesis = ok(call(
            &ctx,
            "get_block",
            Json::obj(vec![("height", Json::Num(0))]),
        ));
        assert_eq!(genesis.get("found").and_then(Json::as_bool), Some(true));
        assert_eq!(genesis.get("tx_count").and_then(Json::as_u64), Some(0));
        // Unknown height / hash: found=false, not an error.
        let missing = ok(call(
            &ctx,
            "get_block",
            Json::obj(vec![("height", Json::Num(99))]),
        ));
        assert_eq!(missing.get("found").and_then(Json::as_bool), Some(false));
        let missing = ok(call(
            &ctx,
            "get_block",
            Json::obj(vec![("hash", Json::Str(Hash::zero().to_hex()))]),
        ));
        assert_eq!(missing.get("found").and_then(Json::as_bool), Some(false));
        // Exactly one of height/hash.
        assert!(err(call(&ctx, "get_block", Json::Obj(vec![]))).contains("exactly one"));
        assert!(err(call(
            &ctx,
            "get_block",
            Json::obj(vec![
                ("height", Json::Num(1)),
                ("hash", Json::Str(block_hash.to_hex())),
            ])
        ))
        .contains("exactly one"));
    }
}
