//! Rights that every role gives up before it listens to anybody.
//!
//! Three layers, each of which holds if another one fails: a user of its own, a folder of its own as the whole file system, and a
//! filter for system calls. A role opens its devices and sockets before that and cannot open others afterwards.

use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use gluur_core::steps;
use rustix::process::{DumpableBehavior, Gid, Resource, Rlimit, Uid};
use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
    SeccompRule, TargetArch,
};

use crate::Options;

/// The name of an empty folder, for roles that need no files.
pub const NOTHING: &str = "nothing";

/// The folder of the drive role: its own processes in `proc`, and the settings of the [`DRIVES`].
pub const DRIVE: &str = "drive";
pub const DRIVES: [&str; 2] = ["cd", "disk"];

/// The folder of the net role. Its settings are mounted there as [`NET_SETTINGS`], and everything else is gone after a restart.
pub const NET: &str = "/run/gluur-net";
pub const NET_SETTINGS: &str = "settings";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Web,
    Video,
    Input,
    /// Changes the image in the virtual drive. That can wait for the computer, so the input role cannot do it.
    Drive,
    /// Checks and installs one update, and ends.
    Update,
    /// Changes the network of the device. It starts programs of the system for that, so it has only a user of its own with rights to
    /// the network, and a filter for calls that no such program needs.
    Net,
    /// Shows a few words on the tiny screen of the device.
    Screen,
    /// Reads the public list of updates. It is the only one that opens connections to the internet, and exists only for that moment.
    Look,
    /// Gets a certificate from the ACME server of the owner. It connects to that server only, and exists only while it works.
    Acme,
}

impl Role {
    pub const ALL: [Role; 9] = [
        Role::Web,
        Role::Video,
        Role::Input,
        Role::Drive,
        Role::Update,
        Role::Net,
        Role::Screen,
        Role::Look,
        Role::Acme,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Role::Web => "web",
            Role::Video => "video",
            Role::Input => "input",
            Role::Drive => "drive",
            Role::Update => "update",
            Role::Net => "net",
            Role::Screen => "screen",
            Role::Look => "look",
            Role::Acme => "acme",
        }
    }

    /// It makes one connection, and then loses the right to make others.
    pub fn connects(self) -> bool {
        matches!(self, Role::Look | Role::Acme)
    }

    /// Its user and group. The system image knows them by name.
    pub fn id(self) -> u32 {
        match self {
            Role::Web => 8101,
            Role::Video => 8102,
            Role::Input => 8103,
            Role::Drive => 8104,
            Role::Net => 8105,
            Role::Screen => 8106,
            Role::Look => 8107,
            Role::Acme => 8108,
            // What it installs is started by root, so it must belong to root. See `without_rights`.
            Role::Update => 0,
        }
    }
}

/// Where a role lives.
pub struct Place {
    role: Role,
    /// The requests to drivers that it may make.
    requests: &'static [u32],
    /// The folder that becomes its whole file system.
    root: Option<PathBuf>,
    /// The name of its own folder from the inside.
    pub inside: PathBuf,
}

impl Place {
    pub fn new(role: Role, options: &Options) -> Self {
        let folder = match role {
            Role::Web => options.state.join("web"),
            Role::Video => options.state.join("video"),
            Role::Input | Role::Screen | Role::Look | Role::Acme => options.state.join(NOTHING),
            Role::Drive => options.state.join(DRIVE),
            Role::Update => match &options.versions {
                // Not the servers of the other system, and not what is written down about both.
                Some(f) => options.info.slot.map_or(f.clone(), |s| f.join(s.name())),
                None => options.state.join(NOTHING),
            },
            Role::Net if options.is_simulated() => options.state.join("net"),
            Role::Net => NET.into(),
        };
        // The simulated input finds the simulated screen by name, so these two must see it.
        let requests = match role {
            Role::Web => options.hardware().crypto().map_or(&[][..], |c| c.requests),
            Role::Video => options.hardware().video_requests(),
            Role::Input => options.hardware().button_requests(),
            _ => &[],
        };
        let alone = matches!(role, Role::Web | Role::Update | Role::Screen) || role.connects();
        let sees_all = options.is_simulated() && !alone;
        if sees_all || role == Role::Net || !is_root() {
            return Place {
                role,
                requests,
                root: None,
                inside: folder,
            };
        }
        Place {
            role,
            requests,
            root: Some(folder),
            inside: "/".into(),
        }
    }
}

/// From here on the process and its children have their own view of the file system: what we mount, no other program sees, and it goes
/// away with us.
pub fn own_mounts() -> io::Result<()> {
    use rustix::mount::{MountPropagationFlags as Flags, mount_change};
    // SAFETY: this changes only the mounts, no memory and no open files that others rely on.
    unsafe { rustix::thread::unshare_unsafe(rustix::thread::UnshareFlags::NEWNS)? };
    mount_change("/", Flags::PRIVATE | Flags::REC)?;
    Ok(())
}

/// For a program of the system: it and what it starts, such as the SSH server, must not end with us, and see the file system as all others do.
pub fn on_its_own(command: &mut std::process::Command, mounts: Option<&std::fs::File>) {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let mounts = mounts.map(AsRawFd::as_raw_fd);
    let begin = move || {
        rustix::process::setsid()?;
        rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
        // What we, or a shell that started us in the background, ignore would go on to the program.
        for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGQUIT] {
            // SAFETY: the normal reaction to a signal has no conditions.
            if unsafe { libc::signal(signal, libc::SIG_DFL) } == libc::SIG_ERR {
                return Err(io::Error::last_os_error());
            }
        }
        if let Some(fd) = mounts {
            // SAFETY: the caller keeps the file open until the program has started. No memory is involved.
            if unsafe { libc::setns(fd, libc::CLONE_NEWNS) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    };
    // SAFETY: this makes only system calls, and takes no memory and no locks.
    unsafe { command.pre_exec(begin) };
}

/// Fills the folder of the drive role. The kernel opens an image by the name that the open file has in `proc`; s8-host-control.md, 7.
pub fn drive_folder(options: &Options, settings: Option<&[PathBuf; 2]>) -> io::Result<()> {
    use rustix::mount::{MountFlags as Flags, mount, mount_bind};
    let root = options.state.join(DRIVE);
    // Only processes, and of those only its own.
    mount(
        "proc",
        root.join("proc"),
        "proc",
        Flags::NOSUID | Flags::NODEV | Flags::NOEXEC,
        Some(c"hidepid=2,subset=pid"),
    )?;
    for (from, to) in settings.into_iter().flatten().zip(DRIVES) {
        mount_bind(from, root.join(to))?;
    }
    Ok(())
}

pub fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

/// What every role does first.
pub fn begin() -> io::Result<()> {
    // The first time it looks for a faster way, and the filters do not allow that.
    gluur_core::screen::monotonic();
    // Programs started from here can never get more rights than we have.
    rustix::thread::set_no_new_privs(true)?;
    // No memory dumps with keys in them, and other processes of the same user cannot look into this one.
    rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    limit(Resource::Core, 0)
}

fn limit(what: Resource, most: u64) -> io::Result<()> {
    let most = Some(most);
    rustix::process::setrlimit(
        what,
        Rlimit {
            current: most,
            maximum: most,
        },
    )?;
    Ok(())
}

/// The parts of the protection. The server always uses all of them, unless `--filter off` says otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layers {
    pub folder: bool,
    pub user: bool,
    pub filter: bool,
}

impl Layers {
    pub const ALL: Layers = Layers {
        folder: true,
        user: true,
        filter: true,
    };
    /// Only for tests of the hardware.
    pub const NONE: Layers = Layers {
        folder: false,
        user: false,
        filter: false,
    };
}

/// Whether the video role can read the firmware of the encoder at the end, each time that it starts an encoder. Without that, capture
/// must not even start. s7-encoder-node.md, 3.
pub fn check_firmware(options: &Options, layers: Layers) -> io::Result<()> {
    let Some(firmware) = options.hardware().firmware() else {
        return Ok(());
    };
    let path = match Place::new(Role::Video, options).root {
        Some(root) if is_root() && layers.folder => root.join(firmware.trim_start_matches('/')),
        _ => PathBuf::from(firmware),
    };
    readable_by_all(&path).map_err(|e| {
        let text = format!("no video without the firmware {}: {e}", path.display());
        io::Error::new(e.kind(), text)
    })
}

fn readable_by_all(path: &Path) -> io::Result<()> {
    let mut file = std::fs::File::open(path)?;
    io::Read::read_exact(&mut file, &mut [0])?;
    // Our user is not in a group of the file.
    if file.metadata()?.permissions().mode() & 0o004 == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "only root can read it",
        ));
    }
    Ok(())
}

/// The user, the rights and the filter are those of one thread. Another one, for example of a library, would keep the old ones.
fn alone() -> io::Result<()> {
    // SAFETY: this changes nothing. It only fails if there are other threads.
    if unsafe { libc::unshare(libc::CLONE_THREAD) } != 0 {
        return Err(io::Error::other(
            "there are other threads, which would keep all rights",
        ));
    }
    Ok(())
}

/// Gives up everything that the role does not need. There is no way back.
pub fn enter(place: &Place, layers: Layers) -> io::Result<()> {
    if layers != Layers::NONE {
        alone()?;
    }
    if is_root() {
        if let Some(root) = &place.root
            && layers.folder
        {
            steps::note("change the root folder");
            rustix::process::chroot(root)?;
            rustix::process::chdir("/")?;
        }
        if layers.user {
            steps::note("change the user");
            become_user(place.role)?;
        }
    }
    limit(Resource::Nofile, 256)?;
    if layers.filter {
        steps::note("install the filter");
        install(place)?;
    } else {
        gluur_core::log!("{}: NO filter for system calls", place.role.name());
    }
    steps::mark(format!("{layers:?} done"));
    Ok(())
}

/// Gives up all special rights of root for good. What is left is a user that owns the files of root.
fn without_rights() -> io::Result<()> {
    use rustix::thread::{CapabilitySet as Set, CapabilitySets, capabilities, set_capabilities};
    rustix::thread::set_thread_groups(&[])?;
    let none = CapabilitySets {
        effective: Set::empty(),
        permitted: Set::empty(),
        inheritable: Set::empty(),
    };
    set_capabilities(None, none)?;
    // The filter and `no_new_privs` keep it from getting them back with another program.
    if !capabilities(None)?.permitted.is_empty() {
        return Err(io::Error::other("root rights are still there"));
    }
    rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    Ok(())
}

/// Keeps the rights to change the network, also for the programs that this one starts, and no others.
fn only_network_rights() -> io::Result<()> {
    use rustix::thread::{CapabilitySet as Set, CapabilitySets, set_capabilities};
    // Addresses and the radio; packets of DHCP; its port, 68.
    let wanted = [Set::NET_ADMIN, Set::NET_RAW, Set::NET_BIND_SERVICE];
    let all = wanted.into_iter().fold(Set::empty(), |a, b| a | b);
    let sets = CapabilitySets {
        effective: all,
        permitted: all,
        inheritable: all,
    };
    set_capabilities(None, sets)?;
    for one in wanted {
        rustix::thread::configure_capability_in_ambient_set(one, true)?;
    }
    Ok(())
}

/// Changes the user for good.
pub fn become_user(role: Role) -> io::Result<()> {
    // These change one thread only, so there must not be others that keep the old rights.
    let threads = rustix::thread::gettid() == rustix::process::getpid();
    if !threads {
        return Err(io::Error::other("only the first thread can do this"));
    }
    if role == Role::Update {
        return without_rights();
    }
    let (user, group) = (Uid::from_raw(role.id()), Gid::from_raw(role.id()));
    rustix::thread::set_thread_groups(&[])?;
    rustix::thread::set_thread_res_gid(group, group, group)?;
    // Otherwise all rights go with the user.
    rustix::thread::set_keep_capabilities(role == Role::Net)?;
    rustix::thread::set_thread_res_uid(user, user, user)?;
    if role == Role::Net {
        only_network_rights()?;
    }
    // The change of the user can reset this.
    rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    let root = Uid::ROOT;
    if rustix::thread::set_thread_res_uid(root, root, root).is_ok() {
        return Err(io::Error::other("root rights are still there"));
    }
    Ok(())
}

/// Always allowed.
type Calls = &'static [libc::c_long];

/// The calls that have another name on ARM with 32 bits. There the call with the short name has another number or does not exist.
#[cfg(not(target_arch = "arm"))]
mod names {
    pub use libc::{SYS_mmap as MMAP, SYS_newfstatat as FSTATAT, SYS_openat as OPEN};
}
#[cfg(target_arch = "arm")]
mod names {
    pub use libc::{SYS_fstatat64 as FSTATAT, SYS_mmap2 as MMAP, SYS_open as OPEN};
    // The calls with 64 bits for the time. The `libc` crate has no names for them here. The numbers are the same on all systems with
    // 32 bits.
    pub const CLOCK_GETTIME64: libc::c_long = 403;
    pub const CLOCK_NANOSLEEP_TIME64: libc::c_long = 407;
    pub const PPOLL_TIME64: libc::c_long = 414;
    pub const FUTEX_TIME64: libc::c_long = 422;
}
pub use names::{MMAP, OPEN};

/// Memory, threads, time and what is open already.
const COMMON: Calls = &[
    libc::SYS_brk,
    libc::SYS_clock_gettime,
    libc::SYS_clock_nanosleep,
    libc::SYS_close,
    libc::SYS_exit,
    libc::SYS_exit_group,
    libc::SYS_fcntl,
    libc::SYS_futex,
    libc::SYS_getpid,
    libc::SYS_getrandom,
    libc::SYS_gettid,
    libc::SYS_lseek,
    libc::SYS_madvise,
    libc::SYS_membarrier,
    libc::SYS_mremap,
    libc::SYS_munmap,
    libc::SYS_nanosleep,
    libc::SYS_ppoll,
    libc::SYS_pread64,
    libc::SYS_read,
    libc::SYS_readv,
    libc::SYS_recvfrom,
    libc::SYS_recvmsg,
    libc::SYS_restart_syscall,
    #[cfg(not(target_arch = "arm"))]
    libc::SYS_rseq,
    libc::SYS_rt_sigaction,
    libc::SYS_rt_sigprocmask,
    libc::SYS_rt_sigreturn,
    libc::SYS_sched_getaffinity,
    libc::SYS_sched_yield,
    libc::SYS_sendmsg,
    libc::SYS_sendto,
    libc::SYS_set_robust_list,
    libc::SYS_set_tid_address,
    libc::SYS_sigaltstack,
    libc::SYS_write,
    libc::SYS_writev,
    // It answers "unknown", see `install`.
    libc::SYS_clone3,
    #[cfg(any(target_arch = "x86_64", target_arch = "arm"))]
    libc::SYS_poll,
    // The same for large files and times.
    #[cfg(target_arch = "arm")]
    libc::SYS__llseek,
    #[cfg(target_arch = "arm")]
    libc::SYS_fcntl64,
    // Without an address, for a connection that is open already.
    #[cfg(target_arch = "arm")]
    libc::SYS_recv,
    #[cfg(target_arch = "arm")]
    libc::SYS_send,
    #[cfg(target_arch = "arm")]
    names::CLOCK_GETTIME64,
    #[cfg(target_arch = "arm")]
    names::CLOCK_NANOSLEEP_TIME64,
    #[cfg(target_arch = "arm")]
    names::PPOLL_TIME64,
    #[cfg(target_arch = "arm")]
    names::FUTEX_TIME64,
];

/// Connections that come in, and files in its own folder.
const WEB: Calls = &[
    libc::SYS_accept4,
    libc::SYS_epoll_create1,
    libc::SYS_epoll_ctl,
    libc::SYS_epoll_pwait,
    libc::SYS_eventfd2,
    libc::SYS_fdatasync,
    libc::SYS_fstat,
    #[cfg(target_arch = "arm")]
    libc::SYS_fstat64,
    libc::SYS_fstatfs,
    #[cfg(target_arch = "arm")]
    libc::SYS_fstatfs64,
    libc::SYS_fsync,
    libc::SYS_ftruncate,
    #[cfg(target_arch = "arm")]
    libc::SYS_ftruncate64,
    libc::SYS_getdents64,
    libc::SYS_getpeername,
    libc::SYS_getsockname,
    libc::SYS_getsockopt,
    libc::SYS_mkdirat,
    names::FSTATAT,
    libc::SYS_openat,
    #[cfg(target_arch = "arm")]
    libc::SYS_open,
    libc::SYS_renameat2,
    libc::SYS_setsockopt,
    libc::SYS_shutdown,
    libc::SYS_statfs,
    #[cfg(target_arch = "arm")]
    libc::SYS_statfs64,
    libc::SYS_statx,
    libc::SYS_uname,
    libc::SYS_unlinkat,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_epoll_wait,
    #[cfg(any(target_arch = "x86_64", target_arch = "arm"))]
    libc::SYS_mkdir,
    #[cfg(any(target_arch = "x86_64", target_arch = "arm"))]
    libc::SYS_rename,
    // The same with folders, which this processor has instead.
    #[cfg(target_arch = "aarch64")]
    libc::SYS_renameat,
    #[cfg(any(target_arch = "x86_64", target_arch = "arm"))]
    libc::SYS_unlink,
];

/// To check the images that it gets as open files, and to change the settings of the drive.
const DRIVE_CALLS: Calls = &[
    libc::SYS_fstat,
    #[cfg(target_arch = "arm")]
    libc::SYS_fstat64,
    names::FSTATAT,
    libc::SYS_openat,
    #[cfg(target_arch = "arm")]
    libc::SYS_open,
    libc::SYS_statx,
];

/// Files in its own folder, and the two open ones for a new system: written, and read back from the card itself.
const UPDATE: Calls = &[
    libc::SYS_fdatasync,
    libc::SYS_fstat,
    #[cfg(target_arch = "arm")]
    libc::SYS_fstat64,
    libc::SYS_fsync,
    libc::SYS_getdents64,
    libc::SYS_mkdirat,
    names::FSTATAT,
    libc::SYS_openat,
    #[cfg(target_arch = "arm")]
    libc::SYS_open,
    libc::SYS_renameat2,
    libc::SYS_statfs,
    #[cfg(target_arch = "arm")]
    libc::SYS_statfs64,
    libc::SYS_statx,
    libc::SYS_unlinkat,
    #[cfg(any(target_arch = "x86_64", target_arch = "arm"))]
    libc::SYS_mkdir,
    #[cfg(any(target_arch = "x86_64", target_arch = "arm"))]
    libc::SYS_rename,
    // The same with folders, which this processor has instead.
    #[cfg(target_arch = "aarch64")]
    libc::SYS_renameat,
    #[cfg(any(target_arch = "x86_64", target_arch = "arm"))]
    libc::SYS_rmdir,
    #[cfg(any(target_arch = "x86_64", target_arch = "arm"))]
    libc::SYS_unlink,
];

/// To find one site and connect to it. See [`no_more_connections`].
const LOOK: Calls = &[
    libc::SYS_bind,
    libc::SYS_connect,
    libc::SYS_getpeername,
    libc::SYS_getsockname,
    libc::SYS_getsockopt,
    libc::SYS_seccomp,
    libc::SYS_setsockopt,
    libc::SYS_shutdown,
];

/// Before the first word with the site: from now on the role can only use the connection that it has. Everything that is hard to read, like
/// certificates, comes after this.
pub fn no_more_connections() -> io::Result<()> {
    let calls = [
        libc::SYS_bind,
        libc::SYS_connect,
        libc::SYS_seccomp,
        libc::SYS_socket,
    ];
    let calls = calls.map(|c| (number(c), Vec::new())).into();
    let program = compile(calls, SeccompAction::Allow, SeccompAction::Trap)?;
    // Also for the thread that waits, because all threads share their memory.
    seccompiler::apply_filter_all_threads(&program)
        .map_err(|e| io::Error::other(format!("the second filter does not work: {e}")))
}

const NON_BLOCKING: u32 = 0x5421;

/// What no program that changes the network needs. Most of it is not possible for its user anyway.
const NOT_FOR_NET: Calls = &[
    libc::SYS_acct,
    libc::SYS_add_key,
    libc::SYS_bpf,
    libc::SYS_chroot,
    libc::SYS_delete_module,
    libc::SYS_finit_module,
    libc::SYS_fsconfig,
    libc::SYS_fsmount,
    libc::SYS_fsopen,
    libc::SYS_init_module,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    libc::SYS_io_uring_setup,
    libc::SYS_kexec_load,
    libc::SYS_keyctl,
    libc::SYS_mount,
    libc::SYS_mount_setattr,
    libc::SYS_move_mount,
    libc::SYS_open_by_handle_at,
    libc::SYS_open_tree,
    libc::SYS_perf_event_open,
    libc::SYS_pidfd_getfd,
    libc::SYS_pivot_root,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_ptrace,
    libc::SYS_reboot,
    libc::SYS_request_key,
    libc::SYS_setns,
    libc::SYS_swapoff,
    libc::SYS_swapon,
    libc::SYS_umount2,
    libc::SYS_unshare,
    libc::SYS_userfaultfd,
];

/// The filter for the net role also counts for the programs that it starts, and we do not know all their calls. So it names the bad ones.
fn install_for_net() -> io::Result<()> {
    let missing = SeccompAction::Errno(libc::ENOSYS as u32);
    let hide = BTreeMap::from([(number(libc::SYS_clone3), Vec::new())]);
    apply(hide, SeccompAction::Allow, missing)?;
    let mut calls: BTreeMap<i64, Vec<SeccompRule>> = NOT_FOR_NET
        .iter()
        .map(|c| (number(*c), Vec::new()))
        .collect();
    // No new namespaces: there it would be root.
    let user = libc::CLONE_NEWUSER as u64;
    calls.insert(number(libc::SYS_clone), vec![has(0, user, user)?]);
    let no = SeccompAction::Errno(libc::EPERM as u32);
    apply(calls, SeccompAction::Allow, no)
}

fn install(place: &Place) -> io::Result<()> {
    let role = place.role;
    if role == Role::Net {
        return install_for_net();
    }
    let mut calls: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
    let own: Calls = match role {
        Role::Web => WEB,
        Role::Drive => DRIVE_CALLS,
        Role::Update => UPDATE,
        Role::Look | Role::Acme => LOOK,
        Role::Video | Role::Input | Role::Net | Role::Screen => &[],
    };
    for c in COMMON.iter().chain(own) {
        calls.insert(number(*c), Vec::new());
    }
    // New threads, but no new processes.
    let thread = libc::CLONE_THREAD as u64;
    calls.insert(number(libc::SYS_clone), vec![has(0, thread, thread)?]);
    // No memory that can be run as a program.
    let run = libc::PROT_EXEC as u64;
    calls.insert(number(MMAP), vec![has(2, run, 0)?]);
    calls.insert(number(libc::SYS_mprotect), vec![has(2, run, 0)?]);
    // The name of a thread.
    calls.insert(
        number(libc::SYS_prctl),
        vec![is(0, libc::PR_SET_NAME as u32)?],
    );
    // Signals only to itself, for the end after a panic.
    let me = std::process::id();
    calls.insert(number(libc::SYS_tgkill), vec![is(0, me)?]);
    calls.insert(number(libc::SYS_tkill), vec![is(0, me)?]);
    if role == Role::Web {
        // A thread steps back behind the others. To step forward it would need rights that it does not have.
        calls.insert(number(libc::SYS_setpriority), vec![is(1, 0)?]);
    }
    if role.connects() {
        // Only the network: no sockets of this device, and no raw packets.
        let families = [libc::AF_INET, libc::AF_INET6].map(|f| is(0, f as u32));
        let families = families.into_iter().collect::<io::Result<_>>()?;
        calls.insert(number(libc::SYS_socket), families);
        // For the second filter.
        let names = [
            libc::PR_SET_NAME,
            libc::PR_SET_NO_NEW_PRIVS,
            libc::PR_SET_SECCOMP,
        ];
        let names = names.map(|n| is(0, n as u32));
        let names = names.into_iter().collect::<io::Result<_>>()?;
        calls.insert(number(libc::SYS_prctl), names);
    }
    let requests = place.requests.iter().chain([&NON_BLOCKING]);
    calls.insert(
        number(libc::SYS_ioctl),
        requests.map(|r| is(1, *r)).collect::<io::Result<_>>()?,
    );

    report_refused_calls()?;
    // Programs are told that this newer call does not exist, because its arguments cannot be checked. Then they use the older one.
    let missing = SeccompAction::Errno(libc::ENOSYS as u32);
    let hide = BTreeMap::from([(number(libc::SYS_clone3), Vec::new())]);
    apply(hide, SeccompAction::Allow, missing)?;
    let others = match role {
        // A process that ends in the middle of a picture leaves the video hardware running, and that may stop the whole board. So here
        // the refused call fails, and the role goes on or ends in order.
        Role::Video => SeccompAction::Errno(REFUSED_ERROR as u32),
        _ => SeccompAction::Trap,
    };
    apply(calls, others, SeccompAction::Allow)
}

/// The filter wants 64 bits everywhere.
#[allow(clippy::unnecessary_cast)]
const fn number(call: libc::c_long) -> i64 {
    call as i64
}

fn is(argument: u8, value: u32) -> io::Result<SeccompRule> {
    rule(
        argument,
        SeccompCmpArgLen::Dword,
        SeccompCmpOp::Eq,
        value.into(),
    )
}

/// These bits of the argument must have this value.
fn has(argument: u8, bits: u64, value: u64) -> io::Result<SeccompRule> {
    rule(
        argument,
        SeccompCmpArgLen::Qword,
        SeccompCmpOp::MaskedEq(bits),
        value,
    )
}

fn rule(
    argument: u8,
    length: SeccompCmpArgLen,
    how: SeccompCmpOp,
    value: u64,
) -> io::Result<SeccompRule> {
    let c = SeccompCondition::new(argument, length, how, value).map_err(io::Error::other)?;
    SeccompRule::new(vec![c]).map_err(io::Error::other)
}

fn compile(
    calls: BTreeMap<i64, Vec<SeccompRule>>,
    others: SeccompAction,
    these: SeccompAction,
) -> io::Result<BpfProgram> {
    // `seccompiler` does not know ARM with 32 bits. See `for_arm`.
    let chip = match std::env::consts::ARCH {
        "arm" => TargetArch::riscv64,
        other => other.try_into().map_err(io::Error::other)?,
    };
    let filter = SeccompFilter::new(calls, others, these, chip).map_err(io::Error::other)?;
    let mut program: BpfProgram = filter.try_into().map_err(io::Error::other)?;
    if cfg!(target_arch = "arm") {
        for_arm(&mut program)?;
    }
    Ok(program)
}

fn apply(
    calls: BTreeMap<i64, Vec<SeccompRule>>,
    others: SeccompAction,
    these: SeccompAction,
) -> io::Result<()> {
    let program = compile(calls, others, these)?;
    seccompiler::apply_filter(&program)
        .map_err(|e| io::Error::other(format!("the filter for system calls does not work: {e}")))
}

/// What the kernel calls these systems, from `linux/audit.h`.
const AUDIT_RISCV64: u32 = 0xc000_00f3;
const AUDIT_ARM: u32 = 0x4000_0028;

/// Makes a filter for RISC-V one for ARM with 32 bits. The filter knows its processor in one place only, the comparison at the start.
/// Everything after it is the same: the kernel gives the arguments to a filter as 64 bits everywhere, with zeros in the upper half.
fn for_arm(program: &mut BpfProgram) -> io::Result<()> {
    let places = program.iter().filter(|i| i.k == AUDIT_RISCV64).count();
    match program.get_mut(1) {
        Some(compare) if places == 1 && compare.k == AUDIT_RISCV64 => compare.k = AUDIT_ARM,
        _ => return Err(io::Error::other("the filter has an unknown form")),
    }
    Ok(())
}

/// The result of a program that did something that the filter refuses.
pub const REFUSED: i32 = 99;

/// The error of a refused call in the video role. The kernel gives it for none of the calls that the tests try.
pub const REFUSED_ERROR: i32 = libc::EOPNOTSUPP;

/// For processes that use the video hardware: they end when their link closes, and never in the middle of a request to a driver.
pub fn ignore_signals() -> io::Result<()> {
    ignore(&[libc::SIGHUP, libc::SIGINT, libc::SIGTERM, libc::SIGPIPE])
}

/// For the process that starts the roles. Linux sends this signal to a group of processes when the launcher is gone and one of them is stopped,
/// and somebody must be left to end them.
pub fn ignore_hang_up() -> io::Result<()> {
    ignore(&[libc::SIGHUP])
}

fn ignore(signals: &[libc::c_int]) -> io::Result<()> {
    for &signal in signals {
        // SAFETY: ignoring a signal has no conditions.
        if unsafe { libc::signal(signal, libc::SIG_IGN) } == libc::SIG_ERR {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Writes the number of a refused system call and ends the program.
extern "C" fn refused(_: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
    let mut text = *b"refused system call 0000\n";
    // After three `int`s, padding with 64 bits only, and the address of the call.
    const PLACE: usize = if cfg!(target_pointer_width = "64") {
        24
    } else {
        16
    };
    // SAFETY: the kernel gives a valid `siginfo_t`. For this signal it has the number of the call as an `int` at this offset on all
    // Linux systems.
    let mut number = unsafe { info.cast::<u8>().add(PLACE).cast::<i32>().read() }.unsigned_abs();
    for digit in text[20..24].iter_mut().rev() {
        *digit = b'0' + (number % 10) as u8;
        number /= 10;
    }
    // SAFETY: all of these are allowed in a signal handler, and the text is valid for its length.
    unsafe {
        libc::write(2, text.as_ptr().cast(), text.len());
        if let Some(file) = steps::file() {
            libc::write(file, text.as_ptr().cast(), text.len());
        }
        libc::_exit(REFUSED);
    }
}

fn report_refused_calls() -> io::Result<()> {
    // SAFETY: all zero is a valid `sigaction`, and `refused` has the form that SA_SIGINFO asks for.
    let result = unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = refused as *const () as usize;
        action.sa_flags = libc::SA_SIGINFO;
        libc::sigaction(libc::SIGSYS, &action, std::ptr::null_mut())
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A system call that only the tests make, to see that it is refused. The arguments must be plain numbers and no addresses.
pub fn attempt(call: libc::c_long, arguments: [usize; 4]) -> io::Result<()> {
    let [a, b, c, d] = arguments;
    // SAFETY: the callers in `probe` pass numbers only, and zero for addresses, which the kernel refuses by itself.
    match unsafe { libc::syscall(call, a, b, c, d) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filter_for_arm_differs_in_the_processor_only() {
        let make = || -> BpfProgram {
            let calls = BTreeMap::from([(1, Vec::new()), (2, vec![is(1, 5).unwrap()])]);
            let (no, yes) = (SeccompAction::Trap, SeccompAction::Allow);
            let filter = SeccompFilter::new(calls, no, yes, TargetArch::riscv64).unwrap();
            filter.try_into().unwrap()
        };
        let (before, mut after) = (make(), make());
        for_arm(&mut after).unwrap();
        let changed: Vec<_> = (0..before.len())
            .filter(|i| before[*i] != after[*i])
            .collect();
        assert_eq!(changed, [1]);
        assert_eq!(after[1].k, AUDIT_ARM);
        assert!(for_arm(&mut after).is_err(), "only once");
    }

    #[test]
    fn a_firmware_that_our_user_cannot_read_is_noticed() {
        let path = std::env::temp_dir().join(format!("gluur-firmware-{}", std::process::id()));
        assert!(readable_by_all(&path).is_err());
        std::fs::write(&path, "").unwrap();
        assert!(readable_by_all(&path).is_err(), "it is empty");
        std::fs::write(&path, "x").unwrap();
        for (mode, ok) in [(0o600, false), (0o644, true)] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(readable_by_all(&path).is_ok(), ok);
        }
        std::fs::remove_file(&path).unwrap();
    }
}
