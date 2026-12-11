//! Restricts a media worker once it knows its job and before it opens any media, so an exploit
//! in a demuxer or decoder gets as little as possible.
//!
//! On every unix: no core dumps, at most [`MAX_OPEN_FILES`] open files and, for jobs that end on
//! their own, a CPU time limit. Linux adds `no_new_privs`, an address-space limit of
//! [`MAX_ADDRESS_SPACE`] (not for NVENC jobs, whose CUDA runtime reserves far more) and a
//! Landlock ruleset: the job's input and the system libraries read-only, its output directory
//! read-write, the GPU device nodes (and, for jobs on a GPU, what its drivers read to identify
//! it), no TCP bind or connect, no signals to processes outside the sandbox and no connections
//! to abstract unix sockets outside it, nothing else. Landlock is best effort: on a
//! kernel without it, where a seccomp filter blocks its syscalls, or where its rules do not work
//! on the filesystem of the job's files (Docker Desktop's bind mounts), the worker runs without
//! it.
//!
//! seccomp is out of scope: libav and the hardware-acceleration drivers use too many syscalls
//! for a stable filter. Landlock, the resource limits and `no_new_privs` cover the filesystem
//! and resource side.

use std::path::PathBuf;

/// What a worker may use, derived from its request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SandboxPolicy {
    /// Files or directories the job reads.
    pub read_paths: Vec<PathBuf>,
    /// Directories the job writes into. Missing ones are created before they are granted.
    pub write_paths: Vec<PathBuf>,
    /// CPU time the job may use, in seconds; `None` for no limit.
    pub cpu_secs: Option<u64>,
    /// Device nodes the job opens read-write and sends ioctls to, besides `/dev/dri`: the
    /// `/dev/nvidia*` nodes of an NVENC job, or a render node chosen outside `/dev/dri`.
    pub device_paths: Vec<PathBuf>,
    /// The job runs on a GPU (VAAPI, QSV or NVENC): on Linux it may also read what GPU drivers
    /// read to identify the GPU, see `linux::gpu_read_paths`.
    pub gpu: bool,
    /// Do not limit the address space (Linux). CUDA reserves far more virtual memory than
    /// [`MAX_ADDRESS_SPACE`].
    pub unlimited_address_space: bool,
    /// Let the process open outgoing TCP connections and read what name resolution and TLS
    /// need (`/etc/resolv.conf`, `/etc/hosts`, certificates). Plugins that call web services.
    pub network_client: bool,
    /// Let the process execute programs from its read paths and the system paths: a plugin is
    /// started by `exec`, and a script plugin runs its interpreter.
    pub exec: bool,
}

/// Most files a worker may have open at once.
pub const MAX_OPEN_FILES: u64 = 256;

/// Most address space a worker may map on Linux.
#[cfg(target_os = "linux")]
pub const MAX_ADDRESS_SPACE: u64 = 4 << 30;

/// Restricts this process to `policy`. Call it while the process has a single thread: Landlock
/// and `no_new_privs` apply to the calling thread and the threads it starts afterwards. On
/// Linux, where that matters, it fails with more threads.
///
/// An error means the process has more threads, or a resource limit or `no_new_privs` could
/// not be set, and the job must not run. Landlock is best effort and never fails this: see the
/// module documentation.
pub fn apply(policy: &SandboxPolicy) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        linux::ensure_single_threaded()?;
    }
    #[cfg(unix)]
    {
        unix::set_limit(libc::RLIMIT_CORE, 0)?;
        unix::set_limit(libc::RLIMIT_NOFILE, MAX_OPEN_FILES)?;
        if let Some(secs) = policy.cpu_secs {
            unix::set_limit(libc::RLIMIT_CPU, secs)?;
        }
    }
    #[cfg(target_os = "linux")]
    {
        if !policy.unlimited_address_space {
            unix::set_limit(libc::RLIMIT_AS, MAX_ADDRESS_SPACE)?;
        }
        linux::set_no_new_privs()?;
        linux::restrict_filesystem_best_effort(policy);
    }
    #[cfg(not(unix))]
    let _ = policy;
    Ok(())
}

/// Whether Landlock would restrict a worker with `policy` here: the kernel enforces it and its
/// rules reach the policy's files, which they do not on Docker Desktop's bind mounts. Tried in a
/// thread of its own, which Landlock and `no_new_privs` then restrict, so the caller is
/// unaffected. For tests that need an enforcing sandbox to skip where there is none.
#[cfg(target_os = "linux")]
#[doc(hidden)]
pub fn landlock_would_enforce(policy: &SandboxPolicy) -> bool {
    let policy = policy.clone();
    std::thread::spawn(move || {
        linux::set_no_new_privs().is_ok()
            && matches!(
                linux::restrict_filesystem(&policy),
                Ok(linux::Landlock::Enforced(_))
            )
    })
    .join()
    .unwrap_or(false)
}

/// The worker's soft resource limits, `None` meaning unlimited. For the debug hook
/// `JF_MEDIA_WORKER_REPORT_LIMITS`.
#[cfg(all(unix, debug_assertions))]
#[derive(Debug, serde::Serialize)]
pub(crate) struct Limits {
    core: Option<libc::rlim_t>,
    nofile: Option<libc::rlim_t>,
    cpu: Option<libc::rlim_t>,
    address_space: Option<libc::rlim_t>,
}

#[cfg(all(unix, debug_assertions))]
pub(crate) fn current_limits() -> std::io::Result<Limits> {
    Ok(Limits {
        core: unix::soft_limit(libc::RLIMIT_CORE)?,
        nofile: unix::soft_limit(libc::RLIMIT_NOFILE)?,
        cpu: unix::soft_limit(libc::RLIMIT_CPU)?,
        address_space: unix::soft_limit(libc::RLIMIT_AS)?,
    })
}

/// The `Threads:` count in the text of `/proc/self/status`.
#[cfg(any(target_os = "linux", test))]
fn thread_count(status: &str) -> Option<u64> {
    let line = status.lines().find_map(|line| line.strip_prefix("Threads:"))?;
    line.trim().parse().ok()
}

/// Opens `path` the way a job uses it: a directory by listing it, anything else by opening it
/// for reading.
#[cfg(any(target_os = "linux", test))]
fn try_open(path: &std::path::Path) -> std::io::Result<()> {
    if path.is_dir() {
        std::fs::read_dir(path).map(drop)
    } else {
        std::fs::File::open(path).map(drop)
    }
}

/// The policy's files and directories that a thread restricted by Landlock must be able to
/// open: regular files and directories only, since opening a FIFO could block or disturb its
/// writer, and only those this process can open before it is restricted. One it cannot open
/// anyway says nothing about Landlock, and the job fails on it with or without Landlock.
#[cfg(any(target_os = "linux", test))]
fn reachability_targets(policy: &SandboxPolicy) -> Vec<PathBuf> {
    policy
        .read_paths
        .iter()
        .chain(&policy.write_paths)
        .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() || m.is_dir()))
        .filter(|p| try_open(p).is_ok())
        .cloned()
        .collect()
}

#[cfg(unix)]
mod unix {
    use std::io;

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    type Resource = libc::__rlimit_resource_t;
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    type Resource = libc::c_int;

    fn get_limit(resource: Resource) -> io::Result<libc::rlimit> {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `limit` is a valid rlimit for getrlimit to fill in.
        if unsafe { libc::getrlimit(resource, &mut limit) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(limit)
    }

    /// Sets the soft and hard limit of `resource` to `value`, or to the current hard limit
    /// where that is lower: a process may lower its limits but not raise them.
    pub(super) fn set_limit(resource: Resource, value: u64) -> io::Result<()> {
        let hard = get_limit(resource)?.rlim_max;
        let value = libc::rlim_t::try_from(value)
            .unwrap_or(libc::RLIM_INFINITY)
            .min(hard);
        let limit = libc::rlimit {
            rlim_cur: value,
            rlim_max: value,
        };
        // SAFETY: `limit` is a valid rlimit that setrlimit only reads.
        if unsafe { libc::setrlimit(resource, &limit) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    #[cfg(debug_assertions)]
    pub(super) fn soft_limit(resource: Resource) -> io::Result<Option<libc::rlim_t>> {
        let soft = get_limit(resource)?.rlim_cur;
        Ok((soft != libc::RLIM_INFINITY).then_some(soft))
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io;
    use std::path::{Path, PathBuf};

    use landlock::{
        ABI, Access, AccessFs, AccessNet, BitFlags, Ruleset, RulesetAttr, RulesetCreated,
        RulesetCreatedAttr, RulesetError, RulesetStatus, Scope, path_beneath_rules,
    };
    use tracing::{debug, warn};

    use super::SandboxPolicy;

    /// The newest Landlock ABI this ruleset uses (V6 adds the scopes). Older kernels enforce what
    /// they support.
    const ABI_USED: ABI = ABI::V6;

    /// Fails unless this process runs a single thread, by its `/proc/self/status`.
    pub(super) fn ensure_single_threaded() -> io::Result<()> {
        let status = std::fs::read_to_string("/proc/self/status")?;
        match super::thread_count(&status) {
            Some(1) => Ok(()),
            Some(n) => Err(io::Error::other(format!(
                "the process runs {n} threads, the sandbox needs it to run one"
            ))),
            None => Err(io::Error::other("no thread count in /proc/self/status")),
        }
    }

    pub(super) fn set_no_new_privs() -> io::Result<()> {
        let (on, unused): (libc::c_ulong, libc::c_ulong) = (1, 0);
        // SAFETY: PR_SET_NO_NEW_PRIVS takes integer arguments only, the unused ones zero.
        if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, on, unused, unused, unused) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Reading files and listing directories. Not executing: a worker never starts a program.
    fn read_access() -> BitFlags<AccessFs> {
        AccessFs::ReadFile | AccessFs::ReadDir
    }

    /// Reading, and creating, writing, truncating and removing regular files and directories.
    /// Never symlinks, sockets, FIFOs or device nodes: the server serves what workers write
    /// (HLS playlists and segments, thumbnails, the image cache).
    pub(super) fn write_access() -> BitFlags<AccessFs> {
        read_access()
            | AccessFs::WriteFile
            | AccessFs::Truncate
            | AccessFs::MakeReg
            | AccessFs::MakeDir
            | AccessFs::RemoveFile
            | AccessFs::RemoveDir
    }

    /// Opening a device read-write and sending it ioctls, which VAAPI and QSV need for the GPU's
    /// `/dev/dri` nodes and CUDA for `/dev/nvidia*`. Untested without such hardware; other
    /// drivers may need more.
    fn device_access() -> BitFlags<AccessFs> {
        read_access() | AccessFs::WriteFile | AccessFs::IoctlDev
    }

    /// Entries of `dir` whose name starts with `prefix`, such as `/lib*`.
    fn entries_starting_with(dir: &str, prefix: &str) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| {
                        e.file_name()
                            .as_encoded_bytes()
                            .starts_with(prefix.as_bytes())
                    })
                    .map(|e| e.path())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// What the dynamic loader and libav read at run time: libraries and their data (`/usr`,
    /// `/lib*`), and the loader's cache and configuration (`/etc/ld.so*`).
    fn system_read_paths() -> Vec<PathBuf> {
        let mut paths = vec![PathBuf::from("/usr")];
        paths.extend(entries_starting_with("/", "lib"));
        paths.extend(entries_starting_with("/etc", "ld.so"));
        paths
    }

    /// What GPU drivers read besides their device nodes, which a job on a GPU may read: libdrm
    /// and Mesa identify the GPU by its PCI ids in sysfs (`/sys/dev/char` links into
    /// `/sys/devices/pci*`) and udev's entries for DRM devices (major 226), the CUDA driver
    /// reads its parameters under `/proc/driver/nvidia`. Read-only, like the snap `opengl`
    /// interface grants them. Untested without such hardware.
    pub(super) fn gpu_read_paths() -> Vec<PathBuf> {
        let mut paths = vec![
            PathBuf::from("/sys/dev/char"),
            PathBuf::from("/sys/bus/pci/devices"),
            PathBuf::from("/proc/driver/nvidia"),
        ];
        paths.extend(entries_starting_with("/sys/devices", "pci"));
        paths.extend(entries_starting_with("/run/udev/data", "c226:"));
        paths
    }

    /// What name resolution and TLS read: resolver configuration, hosts, NSS, the time zone and
    /// CA certificates (those under `/usr` are covered by the system paths).
    fn network_client_read_paths() -> Vec<PathBuf> {
        [
            "/etc/resolv.conf",
            "/etc/hosts",
            "/etc/nsswitch.conf",
            "/etc/gai.conf",
            "/etc/host.conf",
            "/etc/services",
            "/etc/localtime",
            "/etc/ssl",
            "/etc/ca-certificates",
            "/etc/pki",
        ]
        .into_iter()
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .collect()
    }

    /// Reading, plus executing when `exec` is set.
    fn read_or_exec_access(exec: bool) -> BitFlags<AccessFs> {
        if exec { read_access() | AccessFs::Execute } else { read_access() }
    }

    /// What became of the Landlock ruleset.
    #[derive(Debug, PartialEq, Eq)]
    pub(super) enum Landlock {
        /// Applied: fully, or in part on a kernel with an older Landlock ABI.
        Enforced(RulesetStatus),
        /// Not available: the kernel lacks it or a seccomp filter blocks it.
        Unavailable,
        /// Not applied: the rules do not reach this file or directory of the policy on its
        /// filesystem, so the job could not run with them.
        Unusable(PathBuf),
    }

    /// The first of `targets` that `ruleset` does not let a thread open. Landlock matches rules
    /// by inode, and some filesystems defeat that: under Docker Desktop's bind mounts from the
    /// host every access is denied, even with a rule on the mount itself. Tried in a thread of
    /// its own, since Landlock restricts only the calling thread.
    fn first_unreachable(ruleset: RulesetCreated, targets: Vec<PathBuf>) -> Option<PathBuf> {
        std::thread::spawn(move || {
            let status = ruleset.restrict_self().ok()?;
            if status.ruleset == RulesetStatus::NotEnforced {
                return None;
            }
            targets.into_iter().find(|path| {
                super::try_open(path).is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
            })
        })
        .join()
        .ok()
        .flatten()
    }

    /// Applies the Landlock ruleset for `policy` to the calling thread, unless its rules do not
    /// reach the policy's files. Paths that do not exist are left out; missing write
    /// directories are created first.
    pub(super) fn restrict_filesystem(policy: &SandboxPolicy) -> io::Result<Landlock> {
        for dir in &policy.write_paths {
            // Only an existing directory can be granted. The job would create it anyway.
            let _ = std::fs::create_dir_all(dir);
        }
        let ruleset = (|| -> Result<_, RulesetError> {
            // TCP bind and connect, with no rule that allows any: a worker opens files only. A
            // network client may connect, so only binding is handled for it.
            let net = if policy.network_client {
                BitFlags::from(AccessNet::BindTcp)
            } else {
                AccessNet::from_all(ABI_USED)
            };
            let network_paths =
                if policy.network_client { network_client_read_paths() } else { Vec::new() };
            Ruleset::default()
                .handle_access(AccessFs::from_all(ABI_USED))?
                .handle_access(net)?
                .scope(Scope::from_all(ABI_USED))?
                .create()?
                // `set_no_new_privs` has set it.
                .no_new_privs(false)
                .add_rules(path_beneath_rules(
                    system_read_paths(),
                    read_or_exec_access(policy.exec),
                ))?
                .add_rules(path_beneath_rules(network_paths, read_access()))?
                .add_rules(path_beneath_rules(
                    &policy.read_paths,
                    read_or_exec_access(policy.exec),
                ))?
                .add_rules(path_beneath_rules(
                    if policy.gpu { gpu_read_paths() } else { Vec::new() },
                    read_access(),
                ))?
                .add_rules(path_beneath_rules(&policy.write_paths, write_access()))?
                .add_rules(path_beneath_rules([Path::new("/dev/dri")], device_access()))?
                .add_rules(path_beneath_rules(&policy.device_paths, device_access()))
        })()
        .map_err(io::Error::other)?;
        let targets = super::reachability_targets(policy);
        if let Some(path) = first_unreachable(ruleset.try_clone()?, targets) {
            return Ok(Landlock::Unusable(path));
        }
        let status = ruleset.restrict_self().map_err(io::Error::other)?;
        Ok(match status.ruleset {
            RulesetStatus::NotEnforced => Landlock::Unavailable,
            enforced => Landlock::Enforced(enforced),
        })
    }

    pub(super) fn restrict_filesystem_best_effort(policy: &SandboxPolicy) {
        match restrict_filesystem(policy) {
            Ok(Landlock::Enforced(RulesetStatus::FullyEnforced)) => {
                debug!("Landlock ruleset enforced")
            }
            Ok(Landlock::Enforced(_)) => debug!("Landlock ruleset enforced in part (older kernel)"),
            Ok(Landlock::Unavailable) => {
                debug!("Landlock is not available (kernel or seccomp filter), files not restricted")
            }
            Ok(Landlock::Unusable(path)) => {
                // Without the path, so that the host logs this WARN, which every job on such a
                // filesystem gives, once a minute only.
                debug!(
                    path = %path.display(),
                    "Landlock rules do not work on this path's filesystem"
                );
                warn!("Landlock rules do not work on this job's filesystem, files not restricted")
            }
            Err(e) => {
                warn!(error = %e, "could not apply the Landlock ruleset, files not restricted")
            }
        }
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use super::*;

    fn test_root() -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("jf-sandbox-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn reachability_is_tried_on_regular_files_and_directories_only() {
        let root = test_root();
        let out = root.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let clip = root.join("clip.mkv");
        std::fs::write(&clip, b"media").unwrap();
        let fifo = root.join("held.mkv");
        let fifo_c = std::ffi::CString::new(fifo.clone().into_os_string().into_encoded_bytes());
        assert_eq!(unsafe { libc::mkfifo(fifo_c.unwrap().as_ptr(), 0o600) }, 0);
        let policy = SandboxPolicy {
            read_paths: vec![clip.clone(), fifo, root.join("missing.mkv")],
            write_paths: vec![out.clone()],
            ..SandboxPolicy::default()
        };
        assert_eq!(reachability_targets(&policy), vec![clip, out]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn thread_count_is_read_from_proc_status() {
        let status = "Name:\tjf-server\nTgid:\t42\nThreads:\t1\nSigQ:\t0/63445\n";
        assert_eq!(thread_count(status), Some(1));
        assert_eq!(thread_count("Name:\tx\nThreads:\t12\n"), Some(12));
        assert_eq!(thread_count("Name:\tx\n"), None);
        assert_eq!(thread_count("Threads:\tmany\n"), None);
    }

    #[test]
    fn reachability_is_tried_only_on_what_the_worker_can_open_anyway() {
        let root = test_root();
        let clip = root.join("clip.mkv");
        std::fs::write(&clip, b"media").unwrap();
        let locked = root.join("locked.mkv");
        std::fs::write(&locked, b"media").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let locked_dir = root.join("locked-out");
        std::fs::create_dir_all(&locked_dir).unwrap();
        std::fs::set_permissions(&locked_dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        let policy = SandboxPolicy {
            read_paths: vec![clip.clone(), locked.clone()],
            write_paths: vec![locked_dir.clone()],
            ..SandboxPolicy::default()
        };
        // Whatever this process can open counts: root opens them all on most filesystems,
        // but not on a Docker Desktop bind mount, which enforces the modes even for root.
        let mut expected = vec![clip];
        if try_open(&locked).is_ok() {
            expected.push(locked);
        }
        if try_open(&locked_dir).is_ok() {
            expected.push(locked_dir.clone());
        }
        if unsafe { libc::geteuid() } != 0 {
            assert_eq!(expected.len(), 1, "a user other than root opens mode 000");
        }
        assert_eq!(reachability_targets(&policy), expected);
        std::fs::set_permissions(&locked_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::io::ErrorKind;
    use std::path::Path;

    use landlock::AccessFs;

    use super::linux::Landlock;
    use super::*;

    #[test]
    fn sandboxing_refuses_a_process_with_more_threads() {
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let other = std::thread::spawn(move || {
            let _ = stopped.recv();
        });
        assert!(linux::ensure_single_threaded().is_err());
        drop(stop);
        other.join().unwrap();
    }

    #[test]
    fn write_access_covers_regular_files_and_directories_only() {
        let write = linux::write_access();
        for denied in [
            AccessFs::MakeSym,
            AccessFs::MakeSock,
            AccessFs::MakeFifo,
            AccessFs::MakeBlock,
            AccessFs::MakeChar,
            AccessFs::Execute,
            AccessFs::Refer,
            AccessFs::IoctlDev,
        ] {
            assert!(!write.contains(denied), "{denied:?} is granted");
        }
    }

    /// The kernel's Landlock ABI version, or 0 without Landlock.
    fn landlock_abi() -> i64 {
        // SAFETY: landlock_create_ruleset with a null attribute and the VERSION flag only
        // queries the ABI version.
        let (no_attr, no_size, version_flag): (libc::c_long, libc::c_long, libc::c_long) =
            (0, 0, 1);
        let version = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                no_attr,
                no_size,
                version_flag,
            )
        };
        (version as i64).max(0)
    }

    fn denied<T>(result: std::io::Result<T>) -> bool {
        result.is_err_and(|e| e.kind() == ErrorKind::PermissionDenied)
    }

    /// Runs `check` in a thread of its own restricted to `policy` (Landlock restricts the
    /// calling thread only), or returns false when the kernel does not enforce Landlock.
    fn in_restricted_thread(policy: SandboxPolicy, check: fn(&Path, &Path)) -> bool {
        let read = policy.read_paths[0].clone();
        let write = policy.write_paths[0].clone();
        std::thread::spawn(move || {
            linux::set_no_new_privs().unwrap();
            match linux::restrict_filesystem(&policy).unwrap() {
                Landlock::Unavailable => false,
                Landlock::Enforced(_) => {
                    check(&read, &write);
                    true
                }
                Landlock::Unusable(path) => {
                    // Docker Desktop's bind mounts: the rules cannot reach the test files.
                    eprintln!("no Landlock rule reaches {}", path.display());
                    false
                }
            }
        })
        .join()
        .unwrap()
    }

    #[test]
    fn landlock_grants_the_policy_and_nothing_else() {
        let root =
            std::env::temp_dir().join(format!("jf-sandbox-{}", uuid::Uuid::new_v4().simple()));
        let media = root.join("media");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(media.join("clip.mkv"), b"media").unwrap();
        std::fs::write(media.join("other.mkv"), b"other").unwrap();
        let policy = SandboxPolicy {
            read_paths: vec![media.join("clip.mkv")],
            write_paths: vec![root.join("out").join("session")],
            ..SandboxPolicy::default()
        };

        let enforced = in_restricted_thread(policy, |clip, out| {
            assert_eq!(std::fs::read(clip).unwrap(), b"media");
            let other = clip.with_file_name("other.mkv");
            assert!(denied(std::fs::read(&other)), "read beside the input");
            assert!(denied(std::fs::write(clip, b"x")), "wrote the input");

            // The output directory was created and takes regular files and directories.
            std::fs::write(out.join("seg.ts.tmp"), b"segment").unwrap();
            std::fs::rename(out.join("seg.ts.tmp"), out.join("seg.ts")).unwrap();
            std::fs::create_dir(out.join("sub")).unwrap();
            std::fs::remove_dir(out.join("sub")).unwrap();
            let link = out.join("link.ts");
            assert!(denied(std::os::unix::fs::symlink(&other, link)), "symlink");
            let fifo = out.join("pipe").into_os_string().into_encoded_bytes();
            let fifo = std::ffi::CString::new(fifo).unwrap();
            let made = match unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) } {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            };
            assert!(denied(made), "FIFO");
            assert!(denied(std::fs::write(out.with_file_name("beside"), b"x")));
            assert!(denied(std::process::Command::new("/bin/true").status()));
            // Only where the kernel knows network rules (Landlock ABI 4).
            if landlock_abi() >= 4 {
                let tcp = std::net::TcpStream::connect(("127.0.0.1", 9));
                assert!(denied(tcp), "TCP connect");
            }
        });
        if !enforced {
            eprintln!("skipped: Landlock is not available or not usable here (kernel, seccomp filter or the filesystem of the temp dir)");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The first `/sys/dev/char` entry whose device sits on the PCI bus, as a GPU does.
    fn pci_char_device() -> Option<PathBuf> {
        std::fs::read_dir("/sys/dev/char")
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                std::fs::canonicalize(p)
                    .is_ok_and(|real| real.to_string_lossy().starts_with("/sys/devices/pci"))
            })
    }

    #[test]
    fn landlock_lets_gpu_jobs_read_how_drivers_identify_the_gpu() {
        let root =
            std::env::temp_dir().join(format!("jf-sandbox-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("clip.mkv"), b"media").unwrap();
        let policy = |gpu| SandboxPolicy {
            read_paths: vec![root.join("clip.mkv")],
            write_paths: vec![root.join("out")],
            gpu,
            ..SandboxPolicy::default()
        };

        let gpu = in_restricted_thread(policy(true), |_, _| {
            if Path::new("/sys/dev/char").is_dir() {
                assert!(std::fs::read_dir("/sys/dev/char").is_ok(), "list /sys/dev/char");
            }
            if let Some(device) = pci_char_device() {
                assert!(std::fs::read(device.join("uevent")).is_ok(), "{device:?}");
            }
            assert!(denied(std::fs::read_dir("/sys/class")), "other sysfs");
            assert!(denied(std::fs::read_dir("/proc/self/fd")), "procfs");
        });
        let other = in_restricted_thread(policy(false), |_, _| {
            if Path::new("/sys/dev/char").is_dir() {
                assert!(denied(std::fs::read_dir("/sys/dev/char")), "/sys/dev/char");
            }
        });
        if !gpu || !other {
            eprintln!("skipped: Landlock is not available or not usable here");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
