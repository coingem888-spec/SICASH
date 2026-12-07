//! On-disk module store (Phase D, Q-19 gate item 2).
//!
//! ADR-054's runner executes code but does not load it: a
//! foreign module's code had to be compiled into the node
//! binary to run. The store is the smallest loading story
//! that removes that requirement without a Wasm runtime, a
//! dynamic loader, or a new dependency:
//!
//! * **Layout.** A store is a directory tree
//!   `<dir>/<namespace>/<name>/<version>/` holding two files:
//!   `manifest.txt` (the module's [`ModuleManifest`] in its
//!   canonical text form, with a `code-sha256` pin) and
//!   `worker` (the module's executable — any language, any
//!   build — that speaks the isolated-worker protocol on
//!   stdio: one `SICW` frame in, one frame out, plus the
//!   `SICASH-MODULE-WORKER-READY` line on stderr). The
//!   directory names are the index and must match the
//!   manifest's id and version.
//! * **Hash pin.** The manifest's `code-sha256` pins the exact
//!   bytes that may run. The store verifies the pin at load
//!   time and the runner re-verifies it at spawn time, reading
//!   the file once and executing the bytes it read (copied
//!   into the sandbox scratch dir under Full sandboxing), so
//!   there is no window where a swapped file runs
//!   unchecked. A manifest without a pin, a missing or
//!   non-executable worker, or a hash mismatch fails the load
//!   loudly — fail-closed, never a silent skip.
//! * **Distribution.** The store itself is dumb on purpose:
//!   the operator places a reviewed package (manifest +
//!   worker) into the directory, having checked the manifest
//!   against the review that approved it (an ADR, like any
//!   other module promotion). The pin is what ties the bytes
//!   on disk to the reviewed manifest: anyone who can rewrite
//!   the worker without updating the manifest gets a hash
//!   mismatch, not a running module. There is no network
//!   fetch, no signature scheme, and no auto-update in this
//!   phase — those are process questions for the promotion
//!   rule (ADR-037), not code this store needs.
//! * **Scope.** The store only feeds the *isolated* runner
//!   (node-local solving / offline verification). A store
//!   module is never consensus-visible: consensus still runs
//!   only the builtin registry, and a module becomes
//!   consensus-visible only by code change + ADR + review
//!   (ADR-037). By-kind discovery prefers the registry: a
//!   store module serves a kind only when no registered module
//!   does, so a foreign module can never shadow a builtin.
//!
//! The node loads the store from `<datadir>/modules/` when
//! that directory exists (a missing directory is an empty
//! store, not an error); the wiring of the store into the
//! node's agent loop is a separate integration step recorded
//! in the Q-19 gate ADR.

use std::path::{Path, PathBuf};

use crate::hash::{from_hex, sha256, to_hex};
use crate::modules::{ModuleManifest, ModuleVersion};
use crate::vcr::TaskKind;

/// Largest worker executable the store will read (64 MiB).
/// The node binary is ~4.5 MiB; a module worker bigger than
/// this is a packaging mistake, and the cap bounds the
/// read-verify-copy step at spawn time.
pub const MAX_STORE_WORKER_BYTES: usize = 64 * 1024 * 1024;

/// Why a store could not be loaded, or a worker could not be
/// verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// Filesystem error (path included for the operator).
    Io(String),
    /// A manifest in the store does not parse.
    BadManifest { path: PathBuf, reason: String },
    /// A manifest has no `code-sha256` pin.
    MissingPin { path: PathBuf },
    /// A module directory has no `worker` file.
    MissingWorker { path: PathBuf },
    /// The `worker` file is not executable.
    NotExecutable { path: PathBuf },
    /// The `worker` file is larger than
    /// [`MAX_STORE_WORKER_BYTES`].
    WorkerTooLarge { path: PathBuf, len: usize },
    /// The worker's SHA-256 does not match the manifest pin.
    HashMismatch {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    /// The directory names do not match the manifest's id or
    /// version (the layout is the index).
    LayoutMismatch { path: PathBuf, reason: String },
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Io(msg) => write!(f, "module store I/O error: {msg}"),
            StoreError::BadManifest { path, reason } => {
                write!(f, "bad manifest {}: {reason}", path.display())
            }
            StoreError::MissingPin { path } => {
                write!(f, "manifest {} has no code-sha256 pin", path.display())
            }
            StoreError::MissingWorker { path } => {
                write!(f, "module directory {} has no worker file", path.display())
            }
            StoreError::NotExecutable { path } => {
                write!(f, "worker {} is not executable", path.display())
            }
            StoreError::WorkerTooLarge { path, len } => write!(
                f,
                "worker {} is {len} bytes (max {MAX_STORE_WORKER_BYTES})",
                path.display()
            ),
            StoreError::HashMismatch {
                path,
                expected,
                actual,
            } => write!(
                f,
                "worker {} hash mismatch: manifest pins {expected}, file is {actual}",
                path.display()
            ),
            StoreError::LayoutMismatch { path, reason } => {
                write!(f, "module directory {}: {reason}", path.display())
            }
        }
    }
}

impl std::error::Error for StoreError {}

fn io_err(e: std::io::Error) -> StoreError {
    StoreError::Io(e.to_string())
}

/// One store entry: a verified manifest and the path of its
/// worker executable.
#[derive(Clone, Debug)]
pub struct StoreEntry {
    pub manifest: ModuleManifest,
    pub worker_path: PathBuf,
}

/// An on-disk module store: all entries found under one
/// directory, each hash-verified at load.
#[derive(Clone, Debug)]
pub struct ModuleStore {
    dir: PathBuf,
    entries: Vec<StoreEntry>,
}

impl ModuleStore {
    /// Load every module under `dir`. A missing directory is
    /// an empty store. Any declared module that fails
    /// verification (bad manifest, missing pin, missing or
    /// non-executable worker, hash mismatch, layout mismatch)
    /// fails the whole load — the operator fixes the entry or
    /// removes it; a half-verified store never runs.
    pub fn load(dir: &Path) -> Result<ModuleStore, StoreError> {
        let mut entries = Vec::new();
        if !dir.exists() {
            return Ok(ModuleStore {
                dir: dir.to_path_buf(),
                entries,
            });
        }
        let namespaces = read_dir_sorted(dir)?;
        for ns in namespaces {
            let ns_path = dir.join(&ns);
            if !ns_path.is_dir() {
                continue;
            }
            for name in read_dir_sorted(&ns_path)? {
                let name_path = ns_path.join(&name);
                if !name_path.is_dir() {
                    continue;
                }
                for version in read_dir_sorted(&name_path)? {
                    let version_path = name_path.join(&version);
                    if !version_path.is_dir() {
                        continue;
                    }
                    let manifest_path = version_path.join("manifest.txt");
                    if !manifest_path.is_file() {
                        // No manifest: not a module (yet) —
                        // staging in progress. Ignored, not an
                        // error.
                        continue;
                    }
                    entries.push(load_entry(&version_path, &manifest_path)?);
                }
            }
        }
        entries.sort_by(|a, b| {
            (a.manifest.id.clone(), a.manifest.version)
                .cmp(&(b.manifest.id.clone(), b.manifest.version))
        });
        Ok(ModuleStore {
            dir: dir.to_path_buf(),
            entries,
        })
    }

    /// The directory this store was loaded from.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Number of verified entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// All verified manifests, sorted by (id, version).
    pub fn list(&self) -> Vec<&ModuleManifest> {
        self.entries.iter().map(|e| &e.manifest).collect()
    }

    /// The entry for one exact module id + version.
    pub fn get(&self, id: &str, version: ModuleVersion) -> Option<&StoreEntry> {
        self.entries
            .iter()
            .find(|e| e.manifest.id == id && e.manifest.version == version)
    }

    /// The latest entry serving `kind` for verification: the
    /// highest version with the `verify` permission,
    /// deprecated or not — verification must stay possible for
    /// old claims. The runner only consults this when no
    /// registered module serves the kind (a store module never
    /// shadows a builtin).
    pub fn find_for_kind(&self, kind: TaskKind) -> Option<&StoreEntry> {
        self.entries
            .iter()
            .filter(|e| {
                e.manifest.kinds.contains(&kind)
                    && e.manifest
                        .permissions
                        .contains(&crate::modules::ModulePermission::Verify)
            })
            .max_by_key(|e| e.manifest.version)
    }

    /// The latest non-deprecated entry solving `kind` (the
    /// `solve` permission). Deprecated modules are skipped: no
    /// new work is routed to them. Same registry-first rule as
    /// [`ModuleStore::find_for_kind`].
    pub fn find_solver(&self, kind: TaskKind) -> Option<&StoreEntry> {
        self.entries
            .iter()
            .filter(|e| {
                !e.manifest.deprecated
                    && e.manifest.kinds.contains(&kind)
                    && e.manifest
                        .permissions
                        .contains(&crate::modules::ModulePermission::Solve)
            })
            .max_by_key(|e| e.manifest.version)
    }

    /// Read the worker bytes for `entry` and verify them
    /// against the manifest pin. This is the spawn-time
    /// re-check: the returned bytes are the bytes the caller
    /// must execute (copy them into the sandbox scratch dir
    /// under Full sandboxing), so a file swapped after load
    /// cannot run.
    pub fn read_verified_worker(&self, entry: &StoreEntry) -> Result<Vec<u8>, StoreError> {
        verify_worker_file(entry)
    }
}

/// Sorted directory entry names (files and directories alike).
fn read_dir_sorted(dir: &Path) -> Result<Vec<String>, StoreError> {
    let mut names = Vec::new();
    let rd = std::fs::read_dir(dir).map_err(io_err)?;
    for item in rd {
        let item = item.map_err(io_err)?;
        names.push(item.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

/// Load and verify one module directory.
fn load_entry(dir: &Path, manifest_path: &Path) -> Result<StoreEntry, StoreError> {
    let text = std::fs::read_to_string(manifest_path).map_err(io_err)?;
    let manifest = ModuleManifest::parse(&text).map_err(|e| StoreError::BadManifest {
        path: manifest_path.to_path_buf(),
        reason: e.to_string(),
    })?;
    // The layout is the index: the directory names must match
    // the manifest, or an operator (or a stale copy) has put
    // the module in the wrong place.
    let mut parts = manifest.id.split('/');
    let (ns, name) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let dir_name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name_dir = dir
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ns_dir = dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if ns_dir != ns || name_dir != name || dir_name != manifest.version.to_string() {
        return Err(StoreError::LayoutMismatch {
            path: dir.to_path_buf(),
            reason: format!(
                "directory {ns_dir}/{name_dir}/{dir_name} does not match manifest id {} version {}",
                manifest.id, manifest.version
            ),
        });
    }
    if manifest.code_sha256.is_none() {
        return Err(StoreError::MissingPin {
            path: manifest_path.to_path_buf(),
        });
    }
    let worker_path = dir.join("worker");
    if !worker_path.is_file() {
        return Err(StoreError::MissingWorker {
            path: dir.to_path_buf(),
        });
    }
    check_executable(&worker_path)?;
    let entry = StoreEntry {
        manifest,
        worker_path,
    };
    // Verify the pin at load time as well as at spawn time.
    let _ = verify_worker_file(&entry)?;
    Ok(entry)
}

/// The worker file must have at least one execute bit set.
fn check_executable(path: &Path) -> Result<(), StoreError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .map_err(io_err)?
            .permissions()
            .mode();
        if mode & 0o111 == 0 {
            return Err(StoreError::NotExecutable {
                path: path.to_path_buf(),
            });
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Read a worker file, bound its size, and check its SHA-256
/// against the manifest pin.
fn verify_worker_file(entry: &StoreEntry) -> Result<Vec<u8>, StoreError> {
    let expected = entry.manifest.code_sha256.unwrap_or([0; 32]);
    verify_worker_file_bytes(&entry.worker_path, &expected)
}

/// Read the file at `path`, bound its size, and check its
/// SHA-256 against `expected`. The runner calls this at spawn
/// time (the load-time check in [`ModuleStore::load`] is not
/// enough: the file could change between load and spawn). The
/// returned bytes are the bytes the caller must execute.
pub fn verify_worker_file_bytes(path: &Path, expected: &[u8; 32]) -> Result<Vec<u8>, StoreError> {
    let meta = std::fs::metadata(path).map_err(io_err)?;
    if meta.len() > MAX_STORE_WORKER_BYTES as u64 {
        return Err(StoreError::WorkerTooLarge {
            path: path.to_path_buf(),
            len: meta.len() as usize,
        });
    }
    let bytes = std::fs::read(path).map_err(io_err)?;
    let actual = sha256(&bytes);
    if actual != *expected {
        return Err(StoreError::HashMismatch {
            path: path.to_path_buf(),
            expected: to_hex(expected),
            actual: to_hex(&actual),
        });
    }
    Ok(bytes)
}

/// Parse a `code-sha256` manifest value (64 hex chars) into
/// its 32 bytes. Used by the manifest parser.
pub(crate) fn parse_code_sha256(value: &str) -> Result<[u8; 32], String> {
    if value.len() != 64 {
        return Err(format!(
            "code-sha256 must be 64 hex characters, got {}",
            value.len()
        ));
    }
    let bytes = from_hex(value).map_err(|e| format!("code-sha256: {e}"))?;
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A minimal valid manifest text for a foreign module.
    /// The pin is filled in by the caller.
    fn manifest_text(pin_hex: &str) -> String {
        format!(
            "id: test/py-known-answer\n\
             version: 1.0.0\n\
             interface: 1\n\
             kinds: known-answer\n\
             permissions: verify, solve\n\
             max-compute-units: 1000000\n\
             max-memory-bytes: 8388608\n\
             max-evidence-bytes: 64\n\
             timeout-ms: 5000\n\
             verification: hash-commitment\n\
             deprecated: false\n\
             code-sha256: {pin_hex}\n\
             description: Test foreign module.\n"
        )
    }

    /// A scratch store dir, removed by the caller (each test
    /// owns its dir under the system temp dir).
    fn temp_store_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sicash-store-test-{}-{}", std::process::id(), tag));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_module(dir: &Path, worker_bytes: &[u8], pin_hex: &str) {
        let module_dir = dir.join("test").join("py-known-answer").join("1.0.0");
        std::fs::create_dir_all(&module_dir).unwrap();
        std::fs::write(module_dir.join("manifest.txt"), manifest_text(pin_hex)).unwrap();
        let worker = module_dir.join("worker");
        let mut f = std::fs::File::create(&worker).unwrap();
        f.write_all(worker_bytes).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn load_missing_dir_is_empty_store() {
        let dir =
            std::env::temp_dir().join(format!("sicash-store-test-{}-missing", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ModuleStore::load(&dir).unwrap();
        assert!(store.is_empty());
    }

    #[test]
    fn load_verifies_pin_and_resolves() {
        let dir = temp_store_dir("ok");
        let worker = b"#!/bin/sh\necho hi\n";
        let pin = to_hex(&sha256(worker));
        write_module(&dir, worker, &pin);
        let store = ModuleStore::load(&dir).unwrap();
        assert_eq!(store.len(), 1);
        let entry = store
            .get("test/py-known-answer", ModuleVersion::new(1, 0, 0))
            .unwrap();
        assert_eq!(entry.manifest.id, "test/py-known-answer");
        assert_eq!(store.read_verified_worker(entry).unwrap(), worker);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_rejects_hash_mismatch() {
        let dir = temp_store_dir("mismatch");
        let worker = b"#!/bin/sh\necho hi\n";
        let wrong_pin = to_hex(&sha256(b"something else entirely"));
        write_module(&dir, worker, &wrong_pin);
        let err = ModuleStore::load(&dir).unwrap_err();
        assert!(matches!(err, StoreError::HashMismatch { .. }), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_rejects_missing_pin() {
        let dir = temp_store_dir("nopin");
        let worker = b"#!/bin/sh\necho hi\n";
        let pin = to_hex(&sha256(worker));
        // Drop the code-sha256 line entirely.
        let text: String = manifest_text(&pin)
            .lines()
            .filter(|l| !l.starts_with("code-sha256:"))
            .map(|l| format!("{l}\n"))
            .collect();
        let module_dir = dir.join("test").join("py-known-answer").join("1.0.0");
        std::fs::create_dir_all(&module_dir).unwrap();
        std::fs::write(module_dir.join("manifest.txt"), text).unwrap();
        std::fs::write(module_dir.join("worker"), worker).unwrap();
        let err = ModuleStore::load(&dir).unwrap_err();
        assert!(matches!(err, StoreError::MissingPin { .. }), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_rejects_layout_mismatch() {
        let dir = temp_store_dir("layout");
        let worker = b"#!/bin/sh\necho hi\n";
        let pin = to_hex(&sha256(worker));
        // Manifest says 1.0.0 but the directory says 2.0.0.
        let module_dir = dir.join("test").join("py-known-answer").join("2.0.0");
        std::fs::create_dir_all(&module_dir).unwrap();
        std::fs::write(module_dir.join("manifest.txt"), manifest_text(&pin)).unwrap();
        std::fs::write(module_dir.join("worker"), worker).unwrap();
        let err = ModuleStore::load(&dir).unwrap_err();
        assert!(matches!(err, StoreError::LayoutMismatch { .. }), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_ignores_dir_without_manifest() {
        let dir = temp_store_dir("staging");
        let module_dir = dir.join("test").join("half-installed").join("1.0.0");
        std::fs::create_dir_all(&module_dir).unwrap();
        std::fs::write(module_dir.join("worker"), b"#!/bin/sh\n").unwrap();
        let store = ModuleStore::load(&dir).unwrap();
        assert!(store.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_for_kind_prefers_latest_non_deprecated() {
        let dir = temp_store_dir("kinds");
        let worker = b"#!/bin/sh\necho hi\n";
        let pin = to_hex(&sha256(worker));
        write_module(&dir, worker, &pin);
        // A second, newer version.
        let module_dir = dir.join("test").join("py-known-answer").join("1.1.0");
        std::fs::create_dir_all(&module_dir).unwrap();
        let text = manifest_text(&pin).replace("version: 1.0.0", "version: 1.1.0");
        std::fs::write(module_dir.join("manifest.txt"), text).unwrap();
        std::fs::write(module_dir.join("worker"), worker).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                module_dir.join("worker"),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        let store = ModuleStore::load(&dir).unwrap();
        assert_eq!(store.len(), 2);
        let found = store.find_for_kind(TaskKind::KnownAnswer).unwrap();
        assert_eq!(found.manifest.version, ModuleVersion::new(1, 1, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_code_sha256_rejects_bad_values() {
        assert!(parse_code_sha256("").is_err());
        assert!(parse_code_sha256("ab").is_err());
        assert!(parse_code_sha256(&"zz".repeat(32)).is_err());
        assert_eq!(parse_code_sha256(&"ab".repeat(32)).unwrap(), [0xab; 32]);
    }
}
