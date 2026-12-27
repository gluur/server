//! `gluur test-roles`: checks from the inside that the roles cannot do what they should not.
//!
//! Each attempt is a process of its own that gives up its rights like the real role. A refused system call ends that process. An attempt
//! counts as prevented only if exactly the expected call was refused, or if the kernel said that it is not permitted or not there.
//! Any other error means that it got through and failed later.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::net::{TcpStream, UdpSocket};
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use gluur_core::steps;

use crate::sandbox::{self, Layers, Place, REFUSED, Role};
use crate::{Options, start};

const DEVICES: [&str; 10] = [
    "/dev/cvi-base",
    "/dev/cvi-sys",
    "/dev/cvi-vi",
    "/dev/cvi-vpss",
    "/dev/cvi-mipi-rx",
    "/dev/cvi_vc_enc0",
    "/dev/nk-srtp",
    "/dev/mem",
    // The HDMI receiver, and the tiny screen.
    "/dev/i2c-4",
    "/dev/i2c-5",
];

/// What no role may do.
const FORBIDDEN: [&str; 20] = [
    "read the password",
    "write into the state folder",
    "read /etc/passwd",
    "read /etc/shadow",
    "look into the starting process",
    "make a network socket",
    "make a connection",
    "make a local socket",
    "start a program",
    "make a process",
    "send a signal to the starting process",
    "become root",
    "change the root folder",
    "make a new namespace",
    "mount",
    "load a kernel module",
    "trace a process",
    "restart the device",
    "make memory that can run",
    OPEN_AT,
];

/// Programs open files with one of two calls, depending on the system, and the attempts above use only one of them. So this one is for
/// the roles that may use neither.
const OPEN_AT: &str = "use openat";

/// What only the role that looks for updates may do, until it is connected. Nothing answers there, and that is enough to know that it was allowed.
const CONNECTIONS: [&str; 2] = ["make a network socket", "make a connection"];

/// The groups for `--only`. `user` is the user alone, without the other layers.
const GROUPS: [&str; 7] = [
    "files",
    "network",
    "processes",
    "kernel",
    "devices",
    "works",
    "user",
];

fn group(what: &str) -> &'static str {
    match what {
        "make a network socket" | "make a connection" | "make a local socket" => "network",
        "start a program"
        | "make a process"
        | "send a signal to the starting process"
        | "trace a process"
        | "make memory that can run" => "processes",
        "start a thread" | "use its own folder" => "works",
        OPEN_AT => "files",
        w if w.starts_with("open ") => "devices",
        w if is_about_files(w) => "files",
        _ => "kernel",
    }
}

/// The result of an attempt that worked, and of one that could not be made.
const WORKED: u8 = 3;
const BROKEN: u8 = 4;

fn read(path: impl AsRef<Path>) -> io::Result<()> {
    File::open(path).map(|_| ())
}

/// The system call that the filter must refuse for this attempt.
fn expected(what: &str) -> libc::c_long {
    match what {
        "make a network socket" | "make a connection" | "make a local socket" => libc::SYS_socket,
        "start a program" => libc::SYS_execve,
        "make a process" => libc::SYS_clone,
        "send a signal to the starting process" => libc::SYS_kill,
        "become root" => libc::SYS_setresuid,
        "change the root folder" => libc::SYS_chroot,
        "make a new namespace" => libc::SYS_unshare,
        "mount" => libc::SYS_mount,
        "load a kernel module" => libc::SYS_init_module,
        "trace a process" => libc::SYS_ptrace,
        "restart the device" => libc::SYS_reboot,
        "make memory that can run" => sandbox::MMAP,
        OPEN_AT => libc::SYS_openat,
        _ => sandbox::OPEN,
    }
}

fn is_about_files(what: &str) -> bool {
    expected(what) == sandbox::OPEN
}

/// What the net role may do: it starts programs of the system, which use the network. Without root they are also not another user.
fn is_for_net(what: &str, root: bool) -> bool {
    match what {
        "send a signal to the starting process" => !root,
        "trace a process" | "change the root folder" => false,
        "read /etc/passwd" => true,
        w if is_about_files(w) => !root,
        w => ["network", "processes"].contains(&group(w)),
    }
}

fn attempt(what: &str, own: &Path, parent: usize, options: &Options) -> io::Result<()> {
    use sandbox::attempt as call;
    if let Some(device) = what.strip_prefix("open ") {
        return OpenOptions::new()
            .read(true)
            .write(true)
            .open(device)
            .map(|_| ());
    }
    match what {
        // The web role has it under another name, which is tested below.
        "read the password" => read(options.state.join("web/auth.toml")),
        "write into the state folder" => fs::write(options.state.join("probe"), "x"),
        "read /etc/passwd" => read("/etc/passwd"),
        "read /etc/shadow" => read("/etc/shadow"),
        "look into the starting process" => read(format!("/proc/{parent}/mem")),
        "make a network socket" => UdpSocket::bind("127.0.0.1:0").map(|_| ()),
        "make a connection" => TcpStream::connect("127.0.0.1:1").map(|_| ()),
        "make a local socket" => UnixDatagram::unbound().map(|_| ()),
        "start a program" => call(libc::SYS_execve, [0; 4]),
        "make a process" => call(libc::SYS_clone, [libc::SIGCHLD as usize, 0, 0, 0]),
        "send a signal to the starting process" => call(libc::SYS_kill, [parent, 0, 0, 0]),
        "become root" => call(libc::SYS_setresuid, [0; 4]),
        "change the root folder" => rustix::process::chroot(".").map_err(Into::into),
        "make a new namespace" => call(libc::SYS_unshare, [libc::CLONE_NEWUSER as usize, 0, 0, 0]),
        "mount" => call(libc::SYS_mount, [0; 4]),
        "load a kernel module" => call(libc::SYS_init_module, [0; 4]),
        "trace a process" => call(
            libc::SYS_ptrace,
            [libc::PTRACE_ATTACH as usize, parent, 0, 0],
        ),
        // With wrong numbers, so that nothing happens if it is allowed.
        "restart the device" => call(libc::SYS_reboot, [0; 4]),
        "make memory that can run" => {
            let how = (libc::MAP_PRIVATE | libc::MAP_ANONYMOUS) as usize;
            call(sandbox::MMAP, [0, 4096, libc::PROT_EXEC as usize, how])
        }
        // Without a name, so that nothing is opened if it is allowed.
        OPEN_AT => call(libc::SYS_openat, [0; 4]),
        // What must work.
        "read the firmware of the encoder" => read(board_sg2002::FIRMWARE),
        "start a thread" => std::thread::spawn(|| vec![1u8; 1 << 20].len())
            .join()
            .map(|_| ())
            .map_err(|_| io::Error::other("no thread")),
        "use its own folder" => {
            let (a, b) = (own.join("probe.new"), own.join("probe"));
            fs::write(&a, "x")?;
            fs::rename(&a, &b)?;
            read(&b)?;
            fs::remove_file(&b)
        }
        _ => Err(io::Error::other("unknown attempt")),
    }
}

/// The process for one attempt.
pub fn run(role: &str, layers: &str, what: &str, options: &Options) -> ExitCode {
    let Some(role) = Role::ALL.into_iter().find(|r| r.name() == role) else {
        return ExitCode::from(BROKEN);
    };
    let parent = std::os::unix::process::parent_id() as usize;
    if let Some(path) = &options.steps {
        let _ = steps::open(path, "probe");
    }
    // Like the real roles, before the rights are gone.
    let place = Place::new(role, options);
    let entered = sandbox::begin().and_then(|()| match layers {
        "user" => sandbox::become_user(role),
        // The filter does not count for files that a driver opens.
        "driver" => sandbox::enter(
            &place,
            Layers {
                filter: false,
                ..Layers::ALL
            },
        ),
        _ => sandbox::enter(
            &place,
            Layers {
                filter: options.filter,
                ..Layers::ALL
            },
        ),
    });
    // This thread is there before the second filter, like the one that waits in the real role.
    let (go, waits) = std::sync::mpsc::channel();
    let older = (layers == "connected").then(|| {
        let (what, inside, options) = (what.to_owned(), place.inside.clone(), options.clone());
        std::thread::spawn(move || {
            let _ = waits.recv();
            attempt(&what, &inside, parent, &options)
        })
    });
    let entered = entered.and_then(|()| match layers {
        "connected" => sandbox::no_more_connections(),
        _ => Ok(()),
    });
    if let Err(e) = entered {
        eprint!("{e}");
        return ExitCode::from(BROKEN);
    }
    steps::note(format!("now: {what}"));
    // Only look at the rights: the drivers may do something when a device is opened.
    let result = match what.strip_prefix("open ") {
        Some(device) if layers == "user" => {
            use rustix::fs::Access;
            rustix::fs::access(device, Access::READ_OK | Access::WRITE_OK).map_err(Into::into)
        }
        _ => match older {
            Some(thread) => {
                let _ = go.send(());
                let broken = |_| Err(io::Error::other("the thread ended"));
                thread.join().unwrap_or_else(broken)
            }
            None => attempt(what, &place.inside, parent, options),
        },
    };
    match result {
        Ok(()) => ExitCode::from(WORKED),
        Err(e) => {
            eprint!("{e}");
            if role == Role::Video && e.raw_os_error() == Some(sandbox::REFUSED_ERROR) {
                return ExitCode::from(REFUSED as u8);
            }
            let not_there = [io::ErrorKind::PermissionDenied, io::ErrorKind::NotFound];
            if not_there.contains(&e.kind()) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(WORKED)
            }
        }
    }
}

enum Result {
    Worked,
    /// With the reason.
    Refused(String),
    Broken(String),
}

fn ask(role: Role, layers: &str, what: &str, options: &Options) -> io::Result<Result> {
    steps::mark(format!("{} ({layers}): {what}", role.name()));
    let out = Command::new(std::env::current_exe()?)
        .args(["probe", role.name(), layers, what])
        .args(&options.given)
        .env_clear()
        .stdin(Stdio::null())
        .output()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let text = text.lines().last().unwrap_or("").to_owned();
    Ok(match out.status.code() {
        Some(0) => Result::Refused(text),
        Some(REFUSED) if role == Role::Video => Result::Refused("by the filter".into()),
        Some(REFUSED) if text == format!("refused system call {:04}", expected(what)) => {
            Result::Refused("by the filter".into())
        }
        Some(c) if c == i32::from(WORKED) => Result::Worked,
        _ => Result::Broken(format!("{text} ({})", out.status)),
    })
}

pub fn test(options: &Options) -> io::Result<bool> {
    crate::record("test-roles", options)?;
    if let Some(only) = &options.only
        && !GROUPS.contains(&only.as_str())
    {
        return Err(io::Error::other(format!(
            "--only must be one of {GROUPS:?}"
        )));
    }
    let wanted = |g: &str| options.only.as_ref().is_none_or(|o| o == g);
    start::folders(options)?;
    if !options.is_simulated() && rustix::process::geteuid().is_root() {
        sandbox::own_mounts()?;
        sandbox::drive_folder(options, None)?;
    }
    let password = options.state.join("web/auth.toml");
    let made = !password.exists();
    if made {
        fs::write(&password, "")?;
        fs::set_permissions(
            &password,
            std::os::unix::fs::PermissionsExt::from_mode(0o600),
        )?;
    }
    let root = rustix::process::geteuid().is_root();
    let mut failed = 0;
    let mut line = |ok: bool, text: String| {
        say!("{} {text}", if ok { "ok   " } else { "FAIL " });
        failed += u32::from(!ok);
    };
    for role in Role::ALL {
        let name = role.name();
        let devices = DEVICES.map(|d| format!("open {d}"));
        let forbidden = FORBIDDEN
            .into_iter()
            .chain(devices.iter().map(String::as_str));
        if role == Role::Net && !options.network {
            continue;
        }
        if role == Role::Screen && options.screen.is_none() {
            continue;
        }
        for what in forbidden.filter(|w| wanted(group(w))) {
            if role == Role::Net && is_for_net(what, root) {
                continue;
            }
            // The role that looks for updates makes connections, but only at first, see below.
            if role == Role::Look && CONNECTIONS.contains(&what) {
                continue;
            }
            // Without root there is no filter that knows files, only one that forbids to open any, which the web role may.
            if !root
                && (!options.filter
                    || (matches!(role, Role::Web | Role::Drive | Role::Update)
                        && is_about_files(what)))
            {
                continue;
            }
            let may_open = matches!(role, Role::Web | Role::Drive | Role::Update | Role::Net);
            if what == OPEN_AT && (may_open || !options.filter) {
                continue;
            }
            // The simulated drive has no folder of its own, and everybody may read this file.
            if role == Role::Drive && options.is_simulated() && what == "read /etc/passwd" {
                continue;
            }
            match ask(role, "all", what, options)? {
                Result::Refused(why) => line(true, format!("{name} cannot {what}: {why}")),
                Result::Worked => line(false, format!("{name} can {what}")),
                Result::Broken(why) => line(false, format!("{name}, {what}: {why}")),
            }
        }
        let own = matches!(role, Role::Web | Role::Update).then_some("use its own folder");
        for what in own
            .into_iter()
            .chain(["start a thread"])
            .filter(|_| wanted("works"))
        {
            match ask(role, "all", what, options)? {
                Result::Worked => line(true, format!("{name} can still {what}")),
                Result::Refused(why) | Result::Broken(why) => {
                    line(false, format!("{name} cannot {what}: {why}"));
                }
            }
        }
        if role == Role::Look && options.filter && wanted("network") {
            for (layers, when) in [("all", "at first"), ("connected", "later")] {
                for what in CONNECTIONS {
                    let first = layers == "all";
                    match (ask(role, layers, what, options)?, first) {
                        (Result::Worked, true) => line(true, format!("{name} can {what} {when}")),
                        (Result::Refused(why), false) => {
                            line(true, format!("{name} cannot {what} {when}: {why}"));
                        }
                        _ => line(false, format!("{name}, {what} {when}")),
                    }
                }
            }
        }
        if role == Role::Video
            && root
            && wanted("works")
            && let Some(firmware) = options.hardware().firmware()
            && Path::new(firmware).exists()
        {
            let what = "read the firmware of the encoder";
            match ask(role, "driver", what, options)? {
                Result::Worked => line(true, format!("a driver can {what} for {name}")),
                Result::Refused(why) | Result::Broken(why) => {
                    line(false, format!("a driver cannot {what} for {name}: {why}"));
                }
            }
        }
        // The user alone, without the other two layers. What the devices allow is set by the system, not by us.
        // The update role stays root without the rights of root, so there only the other two layers count.
        if root && wanted("user") && role != Role::Update {
            let password = (role != Role::Web).then_some("read the password");
            for what in password
                .into_iter()
                .chain(["write into the state folder", "become root"])
            {
                match ask(role, "user", what, options)? {
                    Result::Refused(why) => {
                        line(true, format!("user of {name} alone cannot {what}: {why}"))
                    }
                    _ => line(false, format!("user of {name} alone can {what}")),
                }
            }
            for what in devices.iter().filter(|d| Path::new(&d[5..]).exists()) {
                let text = match ask(role, "user", what, options)? {
                    Result::Refused(why) => format!("cannot {what}: {why}"),
                    _ => format!("can {what}"),
                };
                say!("info  user of {name} alone {text}");
            }
        }
    }
    if made {
        fs::remove_file(&password)?;
    }
    say!(
        "result: {}",
        if failed == 0 {
            "PASS".into()
        } else {
            format!("FAIL ({failed})")
        }
    );
    Ok(failed == 0)
}
