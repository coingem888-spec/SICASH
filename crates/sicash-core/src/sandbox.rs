//! Filesystem / process sandbox for isolated module workers
//! (Phase D, Q-19 gate item 3).
//!
//! The isolated runner (ADR-054) already gives a foreign module
//! its own process, a cleared environment, piped stdio, and a
//! parent-enforced wall-clock + RSS budget. What it does NOT
//! give is a filesystem boundary: the worker runs as the same
//! uid as the node and can read any file that uid can read if
//! it guesses the path. This module closes that gap as far as
//! std-only Rust can, in layers:
//!
//! * **Full** (Linux, unprivileged user namespaces available):
//!   the child enters a new user namespace (uid 0 inside,
//!   the node's uid outside), a new mount namespace and a new
//!   network namespace, then is chrooted into a per-call
//!   scratch directory that contains only the worker executable
//!   and read-only bind mounts of the system library
//!   directories (`/lib`, `/lib64`, `/usr/lib`, `/usr/bin`,
//!   `/etc/ld.so.cache`). Inside, there is no `/proc`, no
//!   host file, and no network (the new net namespace has no
//!   interface up). On top of that: `RLIMIT_FSIZE = 0` (the
//!   worker cannot create a file anywhere), `RLIMIT_NOFILE =
//!   64`, `RLIMIT_CORE = 0`, a generous `RLIMIT_AS` backstop
//!   (2 GiB) and an `RLIMIT_CPU` backstop scaled from the call
//!   timeout, `no_new_privs`, a seccomp filter that refuses the
//!   syscalls that would let the worker touch the parent
//!   (`kill`, `tkill`, `tgkill`, `pidfd_send_signal`, `ptrace`,
//!   `process_vm_readv/writev`, `pidfd_getfd`), and closing
//!   every stray file descriptor.
//! * **Standard** (Linux, no user namespaces, or `Full`
//!   refused): no namespace/chroot, but the worker still runs
//!   in a fresh empty per-call working directory (no relative
//!   path reaches the node), with the same rlimits, seccomp
//!   filter, `no_new_privs`, and fd closing. It CAN still read
//!   host files by absolute path — that is the documented
//!   difference from Full, and the reason Full is attempted
//!   first.
//! * **Minimal**: the ADR-054 behaviour (cleared environment,
//!   cwd `/`) with no sandboxing at all. Used only when the
//!   operator disables the sandbox, or on a non-Linux system
//!   where the syscalls below do not exist.
//!
//! The runner's default mode is `Auto`: try Full on every call
//! and fall back to Standard for that call when the kernel
//! refuses the setup (e.g. user namespaces disabled). The
//! fallback is never silent — the runner records the level the
//! last call actually achieved (`IsolatedRunner::sandbox_level`)
//! and the node is expected to log it at startup. A call that
//! needs Full (`RequireFull`) fails loudly instead of falling
//! back.
//!
//! Implementation notes (read before touching this file):
//! * Everything in `pre_exec` runs in the child between fork
//!   and exec, where the allocator may be in an inconsistent
//!   state (another thread could have held its lock at fork).
//!   The child-side code therefore uses ONLY raw syscalls with
//!   stack buffers — no allocation, no `std::fs`, no formatting,
//!   no panicking indexing. All paths are fixed-size byte
//!   arrays built by the parent before the spawn.
//! * The seccomp filter is x86_64 only: on any other arch the
//!   arch check lets every syscall through (the filter still
//!   installs, it just does not filter). The namespace/chroot
//!   layers do not depend on the filter.
//! * The sandbox cannot stop everything, and this file does
//!   not claim otherwise: a worker can still fork-bomb (each
//!   child gets its own `RLIMIT_CPU`; `RLIMIT_NPROC` is
//!   deliberately NOT set because it counts per uid and would
//!   break the node's own forks), a worker's children can
//!   outlive a killed worker (no `pdeathsig` survives exec),
//!   and a kernel bug in user namespaces would be a sandbox
//!   escape. See the Q-19 gate ADR for the full residual list.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// How strongly the runner should sandbox a worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxMode {
    /// Try Full on every call; fall back to Standard for a
    /// call whose Full setup the kernel refuses. The level
    /// actually achieved is recorded on the runner.
    Auto,
    /// Full or nothing: a call whose Full setup fails is an
    /// error, never a silent downgrade.
    RequireFull,
    /// Standard only (rlimits + seccomp + empty cwd, no
    /// namespace/chroot). The worker can still read host files
    /// by absolute path.
    Standard,
    /// No sandboxing at all (ADR-054 behaviour).
    Disabled,
}

impl Default for SandboxMode {
    fn default() -> Self {
        SandboxMode::Auto
    }
}

/// What a worker actually ran under. Reported by the runner
/// after a call, so the operator can see a downgrade instead
/// of assuming Full.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxLevel {
    /// User + mount + net namespaces, chroot, rlimits, seccomp.
    Full,
    /// Rlimits + seccomp + empty per-call cwd, no namespaces.
    Standard,
    /// No sandboxing (ADR-054 behaviour).
    Minimal,
}

/// How the worker executable reaches the chroot root (Full
/// only). The node's own binary (and a test binary) is
/// bind-mounted in — no copy, no TOCTOU question, it is the
/// node's own artifact. An external store worker is copied
/// after its bytes were hash-verified, so the bytes executed
/// are exactly the bytes whose hash was checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerPlacement {
    /// Bind-mount the host executable onto `<scratch>/worker`
    /// inside the child's mount namespace.
    BindMount,
    /// The parent already copied the verified worker bytes to
    /// `<scratch>/worker`; nothing to mount.
    Copied,
}

/// A per-call scratch directory. The directory is created
/// mode 0700 and removed (recursively) when this guard drops,
/// which is at the end of the isolated call that created it.
pub struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    /// Create `<base>/sicash-worker-<pid>-<n>/` plus the given
    /// subdirectories (created empty, mode 0700). `subdirs`
    /// may contain nested paths (`usr/lib`).
    pub fn create(base: &Path, subdirs: &[&str]) -> std::io::Result<ScratchDir> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!("sicash-worker-{}-{n}", std::process::id()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir(&path)?;
        }
        for sub in subdirs {
            std::fs::create_dir_all(path.join(sub))?;
        }
        Ok(ScratchDir { path })
    }

    /// Create one empty regular file inside the scratch dir
    /// (a bind-mount target, or a placeholder the parent will
    /// overwrite). Mode 0500.
    pub fn create_file(&self, rel: &str) -> std::io::Result<PathBuf> {
        let path = self.path.join(rel);
        std::fs::write(&path, b"")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o500))?;
        }
        Ok(path)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Everything the child needs for its `pre_exec` setup, as
/// fixed-size stack buffers. Built by the parent before the
/// spawn; the child only reads it.
#[derive(Clone, Debug)]
pub struct SandboxSetup {
    level: SandboxLevel,
    /// Scratch directory, NUL-terminated.
    scratch: [u8; 512],
    scratch_len: usize,
    /// Host path of the worker executable (bind-mount source),
    /// NUL-terminated. Empty when `placement` is `Copied`.
    bind_exe: [u8; 512],
    bind_exe_len: usize,
    placement: WorkerPlacement,
    /// Which host library paths exist (checked by the parent).
    bind_lib: bool,
    bind_lib64: bool,
    bind_usr_lib: bool,
    bind_usr_bin: bool,
    bind_ld_cache: bool,
    uid: u32,
    gid: u32,
    cpu_soft_secs: u64,
    cpu_hard_secs: u64,
}

/// What the runner needs to spawn one sandboxed worker: the
/// executable path and working directory for the `Command`,
/// the `pre_exec` setup, and the scratch guard (which must
/// outlive the child).
pub struct PreparedSandbox {
    scratch: ScratchDir,
    setup: Option<SandboxSetup>,
    /// What `Command::new` should spawn (`/worker` for Full,
    /// the host path otherwise).
    pub exe: PathBuf,
    /// What `Command::current_dir` should be.
    pub cwd: PathBuf,
}

impl PreparedSandbox {
    /// Take the `pre_exec` setup out (the runner moves it into
    /// the `pre_exec` closure). `None` for Minimal.
    pub fn take_setup(&mut self) -> Option<SandboxSetup> {
        self.setup.take()
    }

    /// The scratch directory (the worker's cwd for Standard,
    /// the chroot root for Full). Mainly for tests.
    pub fn scratch_path(&self) -> &Path {
        self.scratch.path()
    }
}

/// CPU backstop for a worker: generous on purpose — the
/// parent's wall-clock timeout is the real enforcement, this
/// only bounds total CPU if the parent is delayed. A
/// multi-threaded worker burns CPU faster than wall time, so
/// the limit scales with the call timeout and never below 30s.
fn cpu_limits(timeout: Duration) -> (u64, u64) {
    let soft = (timeout.as_secs().saturating_mul(8)).max(30);
    (soft, soft.saturating_add(5))
}

/// Address-space backstop (2 GiB). The measured `VmSize` of
/// the node binary and of a Python worker is ~15 MiB each, so
/// this is ~130x headroom; it exists only to stop an
/// address-space exhaustion (`mmap` bomb), not to meter
/// memory — the parent's RSS polling is the precise mechanism.
pub const SANDBOX_RLIMIT_AS_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// File-descriptor cap for a worker (stdio + a few library
/// opens). Generous on purpose: the point is to bound fd
/// exhaustion, not to be tight.
pub const SANDBOX_RLIMIT_NOFILE: u64 = 64;

/// Prepare one sandboxed spawn. `level` is Full or Standard
/// (Minimal is not prepared — the runner spawns it directly).
/// `host_exe` is the worker executable on the host; for Full +
/// `Copied`, `worker_bytes` are the already hash-verified bytes
/// the parent copies into the scratch dir. Returns an error
/// when the setup cannot be built (scratch creation, copy, or
/// a non-Linux system) — that error is loud, never a silent
/// downgrade.
pub fn prepare(
    level: SandboxLevel,
    base_dir: &Path,
    host_exe: &Path,
    placement: WorkerPlacement,
    worker_bytes: Option<&[u8]>,
    timeout: Duration,
) -> std::io::Result<PreparedSandbox> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (level, base_dir, host_exe, placement, worker_bytes, timeout);
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "worker sandboxing is Linux-only",
        ));
    }
    #[cfg(target_os = "linux")]
    {
        prepare_linux(level, base_dir, host_exe, placement, worker_bytes, timeout)
    }
}

#[cfg(target_os = "linux")]
fn prepare_linux(
    level: SandboxLevel,
    base_dir: &Path,
    host_exe: &Path,
    placement: WorkerPlacement,
    worker_bytes: Option<&[u8]>,
    timeout: Duration,
) -> std::io::Result<PreparedSandbox> {
    let (cpu_soft, cpu_hard) = cpu_limits(timeout);
    let (uid, gid) = (sys::getuid(), sys::getgid());
    match level {
        SandboxLevel::Minimal => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Minimal needs no sandbox preparation",
        )),
        SandboxLevel::Standard => {
            let scratch = ScratchDir::create(base_dir, &[])?;
            let setup = SandboxSetup {
                level,
                scratch: [0; 512],
                scratch_len: 0,
                bind_exe: [0; 512],
                bind_exe_len: 0,
                placement,
                bind_lib: false,
                bind_lib64: false,
                bind_usr_lib: false,
                bind_usr_bin: false,
                bind_ld_cache: false,
                uid,
                gid,
                cpu_soft_secs: cpu_soft,
                cpu_hard_secs: cpu_hard,
            };
            Ok(PreparedSandbox {
                cwd: scratch.path().to_path_buf(),
                exe: host_exe.to_path_buf(),
                scratch,
                setup: Some(setup),
            })
        }
        SandboxLevel::Full => {
            let scratch =
                ScratchDir::create(base_dir, &["lib", "lib64", "usr/lib", "usr/bin", "etc"])?;
            // The worker executable inside the chroot.
            match placement {
                WorkerPlacement::Copied => {
                    let bytes = worker_bytes.ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "Copied placement needs the verified worker bytes",
                        )
                    })?;
                    let target = scratch.path().join("worker");
                    std::fs::write(&target, bytes)?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o500))?;
                    }
                }
                WorkerPlacement::BindMount => {
                    scratch.create_file("worker")?;
                }
            }
            scratch.create_file("etc/ld.so.cache")?;
            let mut scratch_bytes = [0u8; 512];
            let scratch_len = copy_bytes(
                &mut scratch_bytes,
                scratch.path().as_os_str().as_encoded_bytes(),
            )
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "scratch path too long for the sandbox setup",
                )
            })?;
            let mut bind_exe = [0u8; 512];
            let bind_exe_len = match placement {
                WorkerPlacement::BindMount => {
                    copy_bytes(&mut bind_exe, host_exe.as_os_str().as_encoded_bytes()).ok_or_else(
                        || {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidInput,
                                "worker path too long for the sandbox setup",
                            )
                        },
                    )?
                }
                WorkerPlacement::Copied => 0,
            };
            let setup = SandboxSetup {
                level,
                scratch: scratch_bytes,
                scratch_len,
                bind_exe,
                bind_exe_len,
                placement,
                bind_lib: Path::new("/lib").exists(),
                bind_lib64: Path::new("/lib64").exists(),
                bind_usr_lib: Path::new("/usr/lib").exists(),
                bind_usr_bin: Path::new("/usr/bin").exists(),
                bind_ld_cache: Path::new("/etc/ld.so.cache").exists(),
                uid,
                gid,
                cpu_soft_secs: cpu_soft,
                cpu_hard_secs: cpu_hard,
            };
            Ok(PreparedSandbox {
                exe: PathBuf::from("/worker"),
                cwd: PathBuf::from("/"),
                scratch,
                setup: Some(setup),
            })
        }
    }
}

/// Copy `src` into `dst` (which must be at least `src.len() +
/// 1` bytes), NUL-terminate, return the length without the
/// NUL, or `None` when it does not fit.
fn copy_bytes(dst: &mut [u8], src: &[u8]) -> Option<usize> {
    if src.len() + 1 > dst.len() {
        return None;
    }
    dst[..src.len()].copy_from_slice(src);
    dst[src.len()] = 0;
    Some(src.len())
}

impl SandboxSetup {
    /// Child-side setup. Runs in `pre_exec` (between fork and
    /// exec): raw syscalls and stack buffers only — no
    /// allocation, no `std::fs`, nothing that can panic. Any
    /// failure aborts the spawn (the runner then falls back to
    /// Standard in Auto mode, or fails the call in RequireFull
    /// mode).
    pub fn apply(&self) -> std::io::Result<()> {
        #[cfg(not(target_os = "linux"))]
        {
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        {
            self.apply_linux()
        }
    }

    #[cfg(target_os = "linux")]
    fn apply_linux(&self) -> std::io::Result<()> {
        match self.level {
            SandboxLevel::Minimal => Ok(()),
            SandboxLevel::Standard => {
                // No namespaces: rlimits + no_new_privs +
                // seccomp + fd closing only.
                sys::prctl_no_new_privs()?;
                sys::install_seccomp()?;
                self.apply_rlimits()?;
                sys::close_stray_fds()?;
                Ok(())
            }
            SandboxLevel::Full => {
                // 1. New user, mount, and network namespaces.
                sys::unshare(sys::CLONE_NEWUSER | sys::CLONE_NEWNS | sys::CLONE_NEWNET)?;
                // 2. Map the node's uid/gid to 0 inside the
                // namespace (an unprivileged process may only
                // map its own ids, one-to-one). setgroups must
                // be denied before the gid map is written.
                sys::write_file(b"/proc/self/setgroups\0", b"deny")?;
                let mut uid_map = [0u8; 32];
                let uid_len = fmt_map(&mut uid_map, self.uid);
                sys::write_file(b"/proc/self/uid_map\0", &uid_map[..uid_len])?;
                let mut gid_map = [0u8; 32];
                let gid_len = fmt_map(&mut gid_map, self.gid);
                sys::write_file(b"/proc/self/gid_map\0", &gid_map[..gid_len])?;
                // 3. Make all mounts private, so nothing below
                // leaks into the host's mount table.
                sys::mount_private()?;
                // 4. Read-only bind mounts of the system
                // library directories + the worker executable
                // (bind-mount placement only).
                if self.bind_lib {
                    self.bind_ro(b"/lib\0", b"/lib")?;
                }
                if self.bind_lib64 {
                    self.bind_ro(b"/lib64\0", b"/lib64")?;
                }
                if self.bind_usr_lib {
                    self.bind_ro(b"/usr/lib\0", b"/usr/lib")?;
                }
                if self.bind_usr_bin {
                    self.bind_ro(b"/usr/bin\0", b"/usr/bin")?;
                }
                if self.bind_ld_cache {
                    self.bind_ro(b"/etc/ld.so.cache\0", b"/etc/ld.so.cache")?;
                }
                if self.placement == WorkerPlacement::BindMount {
                    self.bind_ro(&self.bind_exe[..self.bind_exe_len], b"/worker")?;
                }
                // 5. Enter the chroot and drop the old cwd.
                sys::chroot(&self.scratch[..self.scratch_len])?;
                sys::chdir(b"/\0")?;
                // 6. No privilege gain, then the seccomp filter.
                sys::prctl_no_new_privs()?;
                sys::install_seccomp()?;
                // 7. Rlimits, then close every stray fd.
                self.apply_rlimits()?;
                sys::close_stray_fds()?;
                Ok(())
            }
        }
    }

    /// Bind-mount `source` (a NUL-terminated host path, or a
    /// bare byte slice for the worker exe) onto
    /// `<scratch><suffix>`, then remount it read-only.
    #[cfg(target_os = "linux")]
    fn bind_ro(&self, source: &[u8], suffix: &[u8]) -> std::io::Result<()> {
        let mut target = [0u8; 576];
        let target_len = join_path(&mut target, &self.scratch[..self.scratch_len], suffix)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "sandbox mount target path too long",
                )
            })?;
        // `source` may be NUL-terminated already (a literal)
        // or bare bytes (the worker path); normalise to a
        // NUL-terminated stack copy.
        let mut src = [0u8; 512];
        let src_bytes = if source.last() == Some(&0) {
            &source[..source.len() - 1]
        } else {
            source
        };
        let src_len = copy_bytes(&mut src, src_bytes).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "sandbox mount source path too long",
            )
        })?;
        sys::mount_bind(&src[..src_len], &target[..target_len])?;
        sys::mount_remount_ro(&target[..target_len])?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn apply_rlimits(&self) -> std::io::Result<()> {
        // CPU backstop (see `cpu_limits`): the parent's
        // wall-clock timeout is the real enforcement.
        sys::setrlimit(sys::RLIMIT_CPU, self.cpu_soft_secs, self.cpu_hard_secs)?;
        // The worker never needs to create a file: its output
        // goes to the stdio pipes.
        sys::setrlimit(sys::RLIMIT_FSIZE, 0, 0)?;
        sys::setrlimit(
            sys::RLIMIT_NOFILE,
            SANDBOX_RLIMIT_NOFILE,
            SANDBOX_RLIMIT_NOFILE,
        )?;
        // No core dumps: the worker's memory must not land on
        // disk where the host could read it back.
        sys::setrlimit(sys::RLIMIT_CORE, 0, 0)?;
        // Address-space backstop against mmap exhaustion.
        sys::setrlimit(
            sys::RLIMIT_AS,
            SANDBOX_RLIMIT_AS_BYTES,
            SANDBOX_RLIMIT_AS_BYTES,
        )?;
        Ok(())
    }
}

/// Format a uid/gid map line (`0 <id> 1`, no trailing newline
/// needed) into `buf`; return the length written.
fn fmt_map(buf: &mut [u8; 32], id: u32) -> usize {
    buf[0] = b'0';
    buf[1] = b' ';
    let mut n = id;
    let mut digits = [0u8; 10];
    let mut nd = 0;
    if n == 0 {
        digits[0] = b'0';
        nd = 1;
    } else {
        while n > 0 {
            digits[nd] = b'0' + (n % 10) as u8;
            n /= 10;
            nd += 1;
        }
    }
    let mut i = 0;
    while nd > 0 {
        nd -= 1;
        buf[2 + i] = digits[nd];
        i += 1;
    }
    buf[2 + i] = b' ';
    buf[3 + i] = b'1';
    4 + i
}

/// Append `suffix` to `base` in `out`, NUL-terminate; return
/// the length without the NUL, or `None` when it does not fit.
fn join_path(out: &mut [u8; 576], base: &[u8], suffix: &[u8]) -> Option<usize> {
    if base.len() + suffix.len() + 1 > out.len() {
        return None;
    }
    out[..base.len()].copy_from_slice(base);
    out[base.len()..base.len() + suffix.len()].copy_from_slice(suffix);
    let len = base.len() + suffix.len();
    out[len] = 0;
    Some(len)
}

/// Raw syscalls. Linux-only; every function takes plain
/// pointers/lengths and returns `io::Result<()>` (or a value),
/// so the `pre_exec` child never allocates.
#[cfg(target_os = "linux")]
mod sys {
    use std::ffi::c_void;
    use std::os::raw::{c_char, c_int, c_ulong};

    pub const CLONE_NEWUSER: c_int = 0x1000_0000;
    pub const CLONE_NEWNS: c_int = 0x0002_0000;
    pub const CLONE_NEWNET: c_int = 0x4000_0000;

    pub const MS_BIND: c_ulong = 4096;
    pub const MS_REC: c_ulong = 16384;
    pub const MS_RDONLY: c_ulong = 1;
    pub const MS_REMOUNT: c_ulong = 32;
    pub const MS_PRIVATE: c_ulong = 262144;

    pub const RLIMIT_CPU: c_int = 0;
    pub const RLIMIT_FSIZE: c_int = 1;
    pub const RLIMIT_CORE: c_int = 4;
    pub const RLIMIT_NOFILE: c_int = 7;
    pub const RLIMIT_AS: c_int = 9;

    pub const PR_SET_NO_NEW_PRIVS: c_int = 38;
    pub const PR_SET_SECCOMP: c_int = 22;
    pub const SECCOMP_MODE_FILTER: c_ulong = 2;

    #[repr(C)]
    struct RLimit {
        rlim_cur: u64,
        rlim_max: u64,
    }

    /// The raw libc entry points. They live in their own
    /// module so their names do not collide with the safe
    /// wrappers below.
    mod raw {
        use super::{c_char, c_int, c_ulong, c_void, RLimit};
        // The Rust names are prefixed so none of them collides
        // with a symbol the standard library's runtime owns
        // (`open` tripped that check); `link_name` keeps the
        // real libc symbol.
        extern "C" {
            #[link_name = "unshare"]
            pub fn sys_unshare(flags: c_int) -> c_int;
            #[link_name = "mount"]
            pub fn sys_mount(
                source: *const c_char,
                target: *const c_char,
                fstype: *const c_char,
                flags: c_ulong,
                data: *const c_void,
            ) -> c_int;
            #[link_name = "chroot"]
            pub fn sys_chroot(path: *const c_char) -> c_int;
            #[link_name = "chdir"]
            pub fn sys_chdir(path: *const c_char) -> c_int;
            #[link_name = "setrlimit"]
            pub fn sys_setrlimit(resource: c_int, rlim: *const RLimit) -> c_int;
            #[link_name = "getrlimit"]
            pub fn sys_getrlimit(resource: c_int, rlim: *mut RLimit) -> c_int;
            #[link_name = "getuid"]
            pub fn sys_getuid() -> u32;
            #[link_name = "getgid"]
            pub fn sys_getgid() -> u32;
            #[link_name = "close"]
            pub fn sys_close(fd: c_int) -> c_int;
            #[link_name = "open"]
            pub fn sys_open(path: *const c_char, flags: c_int, ...) -> c_int;
            #[link_name = "write"]
            pub fn sys_write(fd: c_int, buf: *const c_void, count: usize) -> isize;
            #[link_name = "prctl"]
            pub fn sys_prctl(
                option: c_int,
                arg2: c_ulong,
                arg3: c_ulong,
                arg4: c_ulong,
                arg5: c_ulong,
            ) -> c_int;
        }
    }

    const O_WRONLY: c_int = 1;

    fn last_err() -> std::io::Error {
        std::io::Error::last_os_error()
    }

    fn check(ret: c_int) -> std::io::Result<()> {
        if ret == 0 {
            Ok(())
        } else {
            Err(last_err())
        }
    }

    pub fn getuid() -> u32 {
        unsafe { raw::sys_getuid() }
    }

    pub fn getgid() -> u32 {
        unsafe { raw::sys_getgid() }
    }

    pub fn unshare(flags: c_int) -> std::io::Result<()> {
        check(unsafe { raw::sys_unshare(flags) })
    }

    /// Make every mount private (recursive), so mounts made
    /// below never propagate to the host's mount table.
    pub fn mount_private() -> std::io::Result<()> {
        let empty: &[u8] = b"\0";
        check(unsafe {
            raw::sys_mount(
                empty.as_ptr() as *const c_char,
                b"/\0".as_ptr() as *const c_char,
                empty.as_ptr() as *const c_char,
                MS_REC | MS_PRIVATE,
                std::ptr::null(),
            )
        })
    }

    /// Recursive bind mount `source` onto `target`.
    pub fn mount_bind(source: &[u8], target: &[u8]) -> std::io::Result<()> {
        check(unsafe {
            raw::sys_mount(
                source.as_ptr() as *const c_char,
                target.as_ptr() as *const c_char,
                std::ptr::null(),
                MS_BIND | MS_REC,
                std::ptr::null(),
            )
        })
    }

    /// Remount `target` (already a bind mount) read-only.
    pub fn mount_remount_ro(target: &[u8]) -> std::io::Result<()> {
        check(unsafe {
            raw::sys_mount(
                target.as_ptr() as *const c_char,
                target.as_ptr() as *const c_char,
                std::ptr::null(),
                MS_BIND | MS_REC | MS_REMOUNT | MS_RDONLY,
                std::ptr::null(),
            )
        })
    }

    pub fn chroot(path: &[u8]) -> std::io::Result<()> {
        check(unsafe { raw::sys_chroot(path.as_ptr() as *const c_char) })
    }

    pub fn chdir(path: &[u8]) -> std::io::Result<()> {
        check(unsafe { raw::sys_chdir(path.as_ptr() as *const c_char) })
    }

    pub fn setrlimit(resource: c_int, cur: u64, max: u64) -> std::io::Result<()> {
        let lim = RLimit {
            rlim_cur: cur,
            rlim_max: max,
        };
        check(unsafe { raw::sys_setrlimit(resource, &lim) })
    }

    /// Write the whole of `data` to `path` (open, write loop,
    /// close). Used for `/proc/self/{setgroups,uid_map,
    /// gid_map}` in the child.
    pub fn write_file(path: &[u8], data: &[u8]) -> std::io::Result<()> {
        let fd = unsafe { raw::sys_open(path.as_ptr() as *const c_char, O_WRONLY, 0) };
        if fd < 0 {
            return Err(last_err());
        }
        let mut off = 0;
        while off < data.len() {
            let n = unsafe {
                raw::sys_write(fd, data[off..].as_ptr() as *const c_void, data.len() - off)
            };
            if n < 0 {
                unsafe { raw::sys_close(fd) };
                return Err(last_err());
            }
            off += n as usize;
        }
        unsafe { raw::sys_close(fd) };
        Ok(())
    }

    pub fn prctl_no_new_privs() -> std::io::Result<()> {
        check(unsafe { raw::sys_prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) })
    }

    /// Seccomp filter: refuse the syscalls that would let the
    /// worker reach the parent (same uid) — kill/tkill/tgkill/
    /// pidfd_send_signal, ptrace, process_vm_readv/writev,
    /// pidfd_getfd — with EPERM. Everything else is allowed.
    /// x86_64 syscall numbers; on any other arch the arch
    /// check returns ALLOW (no filtering there).
    pub fn install_seccomp() -> std::io::Result<()> {
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct SockFilter {
            code: u16,
            jt: u8,
            jf: u8,
            k: u32,
        }
        #[repr(C)]
        struct SockFprog {
            len: u16,
            filter: *const SockFilter,
        }
        const BPF_LD: u16 = 0x00;
        const BPF_W: u16 = 0x00;
        const BPF_ABS: u16 = 0x20;
        const BPF_JMP: u16 = 0x05;
        const BPF_JEQ: u16 = 0x10;
        const BPF_K: u16 = 0x00;
        const BPF_RET: u16 = 0x06;
        const AUDIT_ARCH_X86_64: u32 = 0xC000_003E;
        const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
        const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
        // x86_64 syscall numbers.
        const BLOCKED: [u32; 8] = [
            62,  // kill
            200, // tkill
            234, // tgkill
            424, // pidfd_send_signal
            101, // ptrace
            310, // process_vm_readv
            311, // process_vm_writev
            438, // pidfd_getfd
        ];
        let stmt = |code: u16, jt: u8, jf: u8, k: u32| SockFilter { code, jt, jf, k };
        let mut filter = [SockFilter {
            code: 0,
            jt: 0,
            jf: 0,
            k: 0,
        }; 21];
        let mut i = 0;
        filter[i] = stmt(BPF_LD | BPF_W | BPF_ABS, 0, 0, 4);
        i += 1;
        // Arch == x86_64? skip the ALLOW below when yes.
        filter[i] = stmt(BPF_JMP | BPF_JEQ | BPF_K, 1, 0, AUDIT_ARCH_X86_64);
        i += 1;
        filter[i] = stmt(BPF_RET | BPF_K, 0, 0, SECCOMP_RET_ALLOW);
        i += 1;
        filter[i] = stmt(BPF_LD | BPF_W | BPF_ABS, 0, 0, 0);
        i += 1;
        for nr in BLOCKED {
            filter[i] = stmt(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, nr);
            i += 1;
            filter[i] = stmt(BPF_RET | BPF_K, 0, 0, SECCOMP_RET_ERRNO | 1);
            i += 1;
        }
        filter[i] = stmt(BPF_RET | BPF_K, 0, 0, SECCOMP_RET_ALLOW);
        debug_assert_eq!(i, 20);
        let prog = SockFprog {
            len: (i + 1) as u16,
            filter: filter.as_ptr(),
        };
        check(unsafe {
            raw::sys_prctl(
                PR_SET_SECCOMP,
                SECCOMP_MODE_FILTER,
                &prog as *const SockFprog as c_ulong,
                0,
                0,
            )
        })
    }

    /// Close every fd >= 3 (stdio 0/1/2 are the pipes). The
    /// cap comes from the process's own NOFILE limit, bounded
    /// so a huge limit does not turn this into a long loop.
    pub fn close_stray_fds() -> std::io::Result<()> {
        let mut lim = RLimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        let max = if unsafe { raw::sys_getrlimit(RLIMIT_NOFILE, &mut lim) } == 0 {
            lim.rlim_cur.min(4096) as c_int
        } else {
            1024
        };
        let mut fd = 3;
        while fd < max {
            unsafe { raw::sys_close(fd) };
            fd += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_map_known_values() {
        let mut buf = [0u8; 32];
        assert_eq!(fmt_map(&mut buf, 0), 5);
        assert_eq!(&buf[..5], b"0 0 1");
        assert_eq!(fmt_map(&mut buf, 1000), 8);
        assert_eq!(&buf[..8], b"0 1000 1");
        assert_eq!(fmt_map(&mut buf, 65534), 9);
        assert_eq!(&buf[..9], b"0 65534 1");
    }

    #[test]
    fn join_path_too_long_is_none() {
        let mut out = [0u8; 576];
        let base = vec![b'a'; 572];
        assert!(join_path(&mut out, &base, b"/lib").is_none());
        assert!(join_path(&mut out, b"/tmp/x", b"/lib").is_some());
    }

    #[test]
    fn scratch_dir_is_created_and_removed() {
        let base = std::env::temp_dir();
        let path = {
            let scratch = ScratchDir::create(&base, &["lib", "usr/lib"]).unwrap();
            assert!(scratch.path().join("lib").is_dir());
            assert!(scratch.path().join("usr/lib").is_dir());
            scratch.path().to_path_buf()
        };
        assert!(!path.exists(), "scratch dir must be removed on drop");
    }

    #[test]
    fn cpu_limits_are_generous() {
        let (soft, hard) = cpu_limits(Duration::from_millis(400));
        assert_eq!((soft, hard), (30, 35));
        let (soft, hard) = cpu_limits(Duration::from_secs(5));
        assert_eq!((soft, hard), (40, 45));
        assert!(hard > soft);
    }
}
