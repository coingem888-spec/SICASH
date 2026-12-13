//! Minimal node configuration.
//!
//! Format is a tiny `key = value` file: one entry per line, `#`
//! comments, blank lines ignored. Values are either quoted strings
//! (`"..."`, no escape sequences) or bare integers. This is
//! deliberately NOT a full TOML parser: the file is written by
//! `sicash-node init` and read back by `sicash-node run`. A real
//! configuration format is a later-phase decision.
//!
//! Known keys:
//! - `chain_id` (integer, required): the chain this node joins.
//!   Must be nonzero.
//! - `listen_addr` (string, required): `host:port` the node will
//!   listen on.
//! - `key_file` (string, required): file name of the node secret
//!   key, relative to the data directory.
//! - `bootstrap` (string, optional): comma-separated `host:port`
//!   addresses to dial first. These are starting points only,
//!   never authorities (ADR-016). Missing in older configs means
//!   "no bootstrap addresses".
//! - `rpc_addr` (string, optional): `host:port` the operator RPC
//!   listens on (Phase 6). Must be loopback-only (ADR-033).
//!   Missing in older configs means the default
//!   `127.0.0.1:9443`.
//! - `rpc_socket` (string, optional): path of the Unix socket the
//!   operator RPC listens on instead of TCP (Phase 10, ADR-050).
//!   When set (and no `--rpc-addr` flag is given), the RPC binds
//!   the socket only — the loopback TCP listener is not started,
//!   so the socket's filesystem permissions (0600, owner-only)
//!   are the access boundary. Missing or empty means "no
//!   socket": the TCP behaviour is exactly as before.
//! - `advertise_addr` (string, optional): `host:port` this node
//!   advertises to peers in its Hellos instead of its bound
//!   listen address (ADR-113). Required when the node binds a
//!   wildcard (`0.0.0.0:9333`) or a loopback address peers cannot
//!   use: the bootstrap binds `0.0.0.0:9333` and must advertise
//!   its public address. Missing or empty means "advertise the
//!   bound address" (the old behaviour).
//!
//! Unknown keys are rejected so typos fail loudly instead of being
//! silently ignored.

use std::fs;
use std::path::{Path, PathBuf};

/// Node configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// Chain this node joins. Zero is never valid.
    pub chain_id: u64,
    /// `host:port` the node will listen on (reserved in Phase 0).
    pub listen_addr: String,
    /// Secret-key file name, relative to the data directory.
    pub key_file: String,
    /// Bootstrap peer addresses (comma-separated in the file).
    /// Starting points only, never authorities.
    pub bootstrap: Vec<String>,
    /// Operator RPC listen address (`host:port`). Loopback-only
    /// (ADR-033); validated by the CLI at startup.
    pub rpc_addr: String,
    /// Unix socket path for the operator RPC (Phase 10,
    /// ADR-050). `None` means the TCP listener on `rpc_addr`
    /// (the Phase 6 default). `Some(path)` means the RPC binds
    /// the socket only, mode 0600.
    pub rpc_socket: Option<String>,
    /// Address advertised to peers in Hellos instead of the
    /// bound listen address (ADR-113). `None` means "advertise
    /// the bound address".
    pub advertise_addr: Option<String>,
}

/// Default RPC listen address (loopback only, ADR-033).
pub const DEFAULT_RPC_ADDR: &str = "127.0.0.1:9443";

/// Default listening port for SICASH nodes (reserved; Phase 0 opens
/// no sockets).
pub const DEFAULT_LISTEN_PORT: u16 = 9333;

/// Configuration failures.
#[derive(Debug)]
pub enum ConfigError {
    /// Filesystem failure.
    Io(std::io::Error),
    /// A required key is absent.
    MissingKey(&'static str),
    /// A value could not be parsed.
    InvalidValue { key: String, reason: String },
    /// An unknown key was found.
    UnknownKey(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::Io(e) => write!(f, "config I/O error: {e}"),
            ConfigError::MissingKey(k) => write!(f, "missing required config key '{k}'"),
            ConfigError::InvalidValue { key, reason } => {
                write!(f, "invalid value for '{key}': {reason}")
            }
            ConfigError::UnknownKey(k) => write!(f, "unknown config key '{k}'"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl From<std::io::Error> for ConfigError {
    fn from(e: std::io::Error) -> Self {
        ConfigError::Io(e)
    }
}

impl Config {
    /// Defaults for a chain id.
    pub fn default_for(chain_id: u64) -> Self {
        Self {
            chain_id,
            listen_addr: format!("127.0.0.1:{DEFAULT_LISTEN_PORT}"),
            key_file: "node_key".to_string(),
            bootstrap: vec![],
            rpc_addr: DEFAULT_RPC_ADDR.to_string(),
            rpc_socket: None,
            advertise_addr: None,
        }
    }

    /// Render the file `init` writes. `rpc_socket` is written
    /// only when set, so older configs (without the key) still
    /// parse to `rpc_socket: None`.
    pub fn render(&self) -> String {
        let mut out = format!(
            "# SICASH node configuration (Phase 6).\n\
             # bootstrap is a comma-separated list of peer addresses to dial first;\n\
             # they are starting points only, never authorities (ADR-016).\n\
             # rpc_addr is the operator RPC listen address (Phase 6, ADR-033):\n\
             # it must be loopback-only (127.0.0.1 or ::1) — a non-loopback\n\
             # address is refused at startup. The RPC has no authentication;\n\
             # the machine boundary is the access control.\n\
             # rpc_socket (Phase 10, ADR-050) is an optional Unix socket\n\
             # path for the RPC instead of TCP: when set, the RPC binds\n\
             # the socket only (mode 0600), and rpc_addr is ignored.\n\
             # chain_id must be nonzero. key_file is relative to the data directory.\n\
             chain_id = {}\n\
             listen_addr = \"{}\"\n\
             key_file = \"{}\"\n\
             bootstrap = \"{}\"\n\
             rpc_addr = \"{}\"\n",
            self.chain_id,
            self.listen_addr,
            self.key_file,
            self.bootstrap.join(","),
            self.rpc_addr,
        );
        if let Some(socket) = &self.rpc_socket {
            out.push_str(&format!("rpc_socket = \"{socket}\"\n"));
        }
        if let Some(addr) = &self.advertise_addr {
            out.push_str(&format!("advertise_addr = \"{addr}\"\n"));
        }
        out
    }

    /// Parse configuration text.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let mut chain_id: Option<u64> = None;
        let mut listen_addr: Option<String> = None;
        let mut key_file: Option<String> = None;
        let mut bootstrap: Vec<String> = Vec::new();
        let mut rpc_addr: Option<String> = None;
        let mut rpc_socket: Option<String> = None;
        let mut advertise_addr: Option<String> = None;

        let mut seen_keys: Vec<&str> = Vec::new();
        for (lineno, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .ok_or_else(|| ConfigError::InvalidValue {
                    key: format!("line {}", lineno + 1),
                    reason: "expected `key = value`".to_string(),
                })?;
            let key = key.trim();
            let value = value.trim();
            // Audit R10: a duplicate key used to win silently
            // (last value kept). Two values for one key is
            // ambiguous — the file must say one thing.
            if seen_keys.contains(&key) {
                return Err(ConfigError::InvalidValue {
                    key: key.to_string(),
                    reason: format!("duplicate config key '{key}' (line {})", lineno + 1),
                });
            }
            seen_keys.push(key);
            match key {
                "chain_id" => {
                    chain_id =
                        Some(
                            value
                                .parse::<u64>()
                                .map_err(|_| ConfigError::InvalidValue {
                                    key: key.to_string(),
                                    reason: format!("'{value}' is not a non-negative integer"),
                                })?,
                        );
                }
                "listen_addr" | "key_file" | "bootstrap" | "rpc_addr" | "rpc_socket"
                | "advertise_addr" => {
                    let s = parse_quoted(value).ok_or_else(|| ConfigError::InvalidValue {
                        key: key.to_string(),
                        reason: "expected a quoted string".to_string(),
                    })?;
                    match key {
                        "listen_addr" => listen_addr = Some(s),
                        "key_file" => key_file = Some(s),
                        "rpc_addr" => rpc_addr = Some(s),
                        // An empty socket path means "no socket",
                        // like a missing key.
                        "rpc_socket" => {
                            if !s.is_empty() {
                                rpc_socket = Some(s);
                            }
                        }
                        // An empty advertise address means "no
                        // override", like a missing key.
                        "advertise_addr" => {
                            if !s.is_empty() {
                                advertise_addr = Some(s);
                            }
                        }
                        // Comma-separated; empty means none.
                        _ => {
                            bootstrap = s
                                .split(',')
                                .map(|a| a.trim().to_string())
                                .filter(|a| !a.is_empty())
                                .collect();
                        }
                    }
                }
                other => return Err(ConfigError::UnknownKey(other.to_string())),
            }
        }

        let cfg = Self {
            chain_id: chain_id.ok_or(ConfigError::MissingKey("chain_id"))?,
            listen_addr: listen_addr.ok_or(ConfigError::MissingKey("listen_addr"))?,
            key_file: key_file.ok_or(ConfigError::MissingKey("key_file"))?,
            bootstrap,
            // Older configs without the key still parse.
            rpc_addr: rpc_addr.unwrap_or_else(|| DEFAULT_RPC_ADDR.to_string()),
            rpc_socket,
            advertise_addr,
        };
        // Fail loudly at parse time (audit R10): a config
        // that parses but is semantically invalid (zero
        // chain id, escaping key path, unrenderable string)
        // must not reach `run`.
        cfg.validate()?;
        Ok(cfg)
    }

    /// Load configuration from a file.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path)?;
        Self::parse(&text)
    }

    /// Write configuration to a file. Refuses to overwrite.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        if path.exists() {
            return Err(ConfigError::InvalidValue {
                key: path.display().to_string(),
                reason: "refusing to overwrite existing config file".to_string(),
            });
        }
        fs::write(path, self.render())?;
        Ok(())
    }

    /// Validate semantic rules: nonzero chain id, a plain
    /// key-file name inside the data directory, and string
    /// values the file format can render back faithfully.
    /// Address-format validation of `listen_addr` is done by the CLI
    /// via the networking crate.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.chain_id == 0 {
            return Err(ConfigError::InvalidValue {
                key: "chain_id".to_string(),
                reason: "chain_id must be nonzero".to_string(),
            });
        }
        // Audit R7/R10: `key_path` joins the key file onto
        // the datadir, so an absolute path or `../` would
        // silently read a key outside it (a copied config
        // bundle must not redirect the node's identity).
        // Require a plain file name: one path component, no
        // separators, not `.`/`..`.
        if !is_plain_file_name(&self.key_file) {
            return Err(ConfigError::InvalidValue {
                key: "key_file".to_string(),
                reason: format!(
                    "key_file '{}' must be a plain file name inside the data directory (no path separators, no '..')",
                    self.key_file
                ),
            });
        }
        if let Some(socket) = &self.rpc_socket {
            if socket.is_empty() {
                return Err(ConfigError::InvalidValue {
                    key: "rpc_socket".to_string(),
                    reason: "rpc_socket must not be empty (omit the key for TCP)".to_string(),
                });
            }
        }
        // Audit R10: `render` writes string values inside
        // quotes with no escaping, so a value containing a
        // quote or control character would not round-trip
        // (and could smuggle extra config lines). Reject
        // such values instead of rendering a corrupt file.
        for (key, value) in [
            ("listen_addr", &self.listen_addr),
            ("key_file", &self.key_file),
            ("rpc_addr", &self.rpc_addr),
        ] {
            check_renderable(key, value)?;
        }
        for addr in &self.bootstrap {
            check_renderable("bootstrap", addr)?;
            if addr.contains(',') {
                return Err(ConfigError::InvalidValue {
                    key: "bootstrap".to_string(),
                    reason: format!("bootstrap entry '{addr}' must not contain ','"),
                });
            }
        }
        if let Some(socket) = &self.rpc_socket {
            check_renderable("rpc_socket", socket)?;
        }
        if let Some(addr) = &self.advertise_addr {
            check_renderable("advertise_addr", addr)?;
        }
        Ok(())
    }

    /// Resolve the key file path inside a data directory.
    pub fn key_path(&self, datadir: &Path) -> PathBuf {
        datadir.join(&self.key_file)
    }
}

/// True when `name` is a plain file name: non-empty, a
/// single path component, no separators, not `.` or `..`.
/// Shared shape with the agent config's key file rule.
pub(crate) fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && Path::new(name).components().count() == 1
}

/// Reject a string value the config file format cannot
/// render back faithfully (quotes / control characters).
fn check_renderable(key: &str, value: &str) -> Result<(), ConfigError> {
    if value.contains('"') || value.chars().any(|c| c.is_control()) {
        return Err(ConfigError::InvalidValue {
            key: key.to_string(),
            reason: format!("value for '{key}' must not contain quotes or control characters"),
        });
    }
    Ok(())
}

/// Parse `"..."` (no escapes). Returns `None` if not quoted.
fn parse_quoted(value: &str) -> Option<String> {
    let inner = value.strip_prefix('"')?.strip_suffix('"')?;
    Some(inner.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_parse_roundtrip() {
        let cfg = Config::default_for(1234);
        let parsed = Config::parse(&cfg.render()).unwrap();
        assert_eq!(parsed, cfg);
    }

    #[test]
    fn parse_ignores_comments_and_blank_lines() {
        let text = "# comment\n\nchain_id = 99\nlisten_addr = \"10.0.0.1:9333\"\nkey_file = \"node_key\"\n";
        let cfg = Config::parse(text).unwrap();
        assert_eq!(cfg.chain_id, 99);
        assert_eq!(cfg.listen_addr, "10.0.0.1:9333");
    }

    #[test]
    fn parse_rejects_missing_keys() {
        let text = "chain_id = 99\n";
        assert!(matches!(
            Config::parse(text),
            Err(ConfigError::MissingKey("listen_addr"))
        ));
    }

    #[test]
    fn parse_rejects_unknown_keys() {
        let text = "chain_id = 99\nlisten_addr = \"127.0.0.1:9333\"\nkey_file = \"node_key\"\nadmin_key = \"x\"\n";
        assert!(matches!(
            Config::parse(text),
            Err(ConfigError::UnknownKey(_))
        ));
    }

    #[test]
    fn parse_rejects_bad_values() {
        let text = "chain_id = abc\nlisten_addr = \"127.0.0.1:9333\"\nkey_file = \"node_key\"\n";
        assert!(matches!(
            Config::parse(text),
            Err(ConfigError::InvalidValue { .. })
        ));
        let text = "chain_id = 99\nlisten_addr = 127.0.0.1:9333\nkey_file = \"node_key\"\n";
        assert!(matches!(
            Config::parse(text),
            Err(ConfigError::InvalidValue { .. })
        ));
    }

    #[test]
    fn validate_rejects_zero_chain_id() {
        let cfg = Config {
            chain_id: 0,
            listen_addr: "127.0.0.1:9333".to_string(),
            key_file: "node_key".to_string(),
            bootstrap: vec![],
            rpc_addr: DEFAULT_RPC_ADDR.to_string(),
            rpc_socket: None,
            advertise_addr: None,
        };
        assert!(matches!(
            cfg.validate(),
            Err(ConfigError::InvalidValue { .. })
        ));
    }

    #[test]
    fn rpc_socket_roundtrip_and_missing_means_none() {
        // Phase 10 (ADR-050): a socket path roundtrips through
        // render/parse, and older configs without the key parse
        // to None — loopback TCP stays the default.
        let mut cfg = Config::default_for(1234);
        assert_eq!(cfg.rpc_socket, None);
        assert_eq!(Config::parse(&cfg.render()).unwrap(), cfg);
        cfg.rpc_socket = Some("/tmp/sicash-test.sock".to_string());
        assert_eq!(Config::parse(&cfg.render()).unwrap(), cfg);
        // An empty socket path means "no socket".
        let text = "chain_id = 99\nlisten_addr = \"127.0.0.1:9333\"\nkey_file = \"node_key\"\nrpc_socket = \"\"\n";
        assert_eq!(Config::parse(text).unwrap().rpc_socket, None);
        // A config without the key still parses.
        let text = "chain_id = 99\nlisten_addr = \"10.0.0.1:9333\"\nkey_file = \"node_key\"\n";
        assert_eq!(Config::parse(text).unwrap().rpc_socket, None);
        // An unquoted socket path is rejected, like the other
        // string keys.
        let text = "chain_id = 99\nlisten_addr = \"127.0.0.1:9333\"\nkey_file = \"node_key\"\nrpc_socket = /tmp/x.sock\n";
        assert!(matches!(
            Config::parse(text),
            Err(ConfigError::InvalidValue { .. })
        ));
    }

    #[test]
    fn advertise_addr_roundtrip_and_missing_means_none() {
        // ADR-113: an advertise address roundtrips through
        // render/parse, and older configs without the key parse
        // to None — advertise-the-bound-address stays the
        // default.
        let mut cfg = Config::default_for(1234);
        assert_eq!(cfg.advertise_addr, None);
        assert_eq!(Config::parse(&cfg.render()).unwrap(), cfg);
        cfg.advertise_addr = Some("147.5.119.52:9333".to_string());
        assert_eq!(Config::parse(&cfg.render()).unwrap(), cfg);
        // An empty advertise address means "no override".
        let text = "chain_id = 99\nlisten_addr = \"127.0.0.1:9333\"\nkey_file = \"node_key\"\nadvertise_addr = \"\"\n";
        assert_eq!(Config::parse(text).unwrap().advertise_addr, None);
        // A config without the key still parses.
        let text = "chain_id = 99\nlisten_addr = \"10.0.0.1:9333\"\nkey_file = \"node_key\"\n";
        assert_eq!(Config::parse(text).unwrap().advertise_addr, None);
    }

    #[test]
    fn parse_rejects_duplicates_zero_chain_and_escaping_key_file() {
        // Audit R10/R7: duplicate keys, a zero chain id,
        // and a key_file that escapes the datadir all fail
        // at parse time instead of silently winning or
        // redirecting the node's key.
        let dup = "chain_id = 99\nchain_id = 100\nlisten_addr = \"127.0.0.1:9333\"\nkey_file = \"node_key\"\n";
        assert!(matches!(
            Config::parse(dup),
            Err(ConfigError::InvalidValue { .. })
        ));
        let zero = "chain_id = 0\nlisten_addr = \"127.0.0.1:9333\"\nkey_file = \"node_key\"\n";
        assert!(matches!(
            Config::parse(zero),
            Err(ConfigError::InvalidValue { .. })
        ));
        for bad_key in ["../node_key", "/etc/node_key", "sub/node_key", "..", ""] {
            let text = format!(
                "chain_id = 99\nlisten_addr = \"127.0.0.1:9333\"\nkey_file = \"{bad_key}\"\n"
            );
            assert!(
                matches!(Config::parse(&text), Err(ConfigError::InvalidValue { .. })),
                "key_file {bad_key:?} must be rejected"
            );
        }
        // A value with an embedded quote cannot round-trip
        // through render: rejected.
        let quoted = "chain_id = 99\nlisten_addr = \"127.0.0.1:9333\"\nkey_file = \"node\"key\"\n";
        assert!(matches!(
            Config::parse(quoted),
            Err(ConfigError::InvalidValue { .. })
        ));
    }

    #[test]
    fn bootstrap_roundtrip_and_missing_means_empty() {
        let mut cfg = Config::default_for(1234);
        cfg.bootstrap = vec!["127.0.0.1:9333".to_string(), "10.0.0.2:9334".to_string()];
        assert_eq!(Config::parse(&cfg.render()).unwrap(), cfg);
        // Older configs without the key still parse.
        let text = "chain_id = 99\nlisten_addr = \"10.0.0.1:9333\"\nkey_file = \"node_key\"\n";
        assert_eq!(Config::parse(text).unwrap().bootstrap, Vec::<String>::new());
    }
}
