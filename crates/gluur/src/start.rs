//! Starts the roles, connects them and starts them again when one ends.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gluur_core::handoff::{self, FromWeb, ToRole};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::Options;
use crate::sandbox::{self, Role};

const NAMES: [&str; 3] = ["web", "video", "input"];
const WEB: usize = 0;
/// Wait this long before a role is started again.
const PAUSE: Duration = Duration::from_secs(1);

/// Starts a role. It ends when the returned socket closes.
pub fn spawn(name: &str, options: &Options) -> io::Result<(Child, OwnedFd)> {
    let (ours, theirs) = handoff::pair()?;
    let child = Command::new(std::env::current_exe()?)
        .args(["role", name])
        .args(&options.given)
        .env_clear()
        .stdin(Stdio::from(theirs))
        .spawn()?;
    Ok((child, ours))
}

struct Running {
    name: &'static str,
    running: Option<(Child, OwnedFd)>,
    /// When to start it.
    start: Instant,
}

impl Running {
    fn spawn(&mut self, options: &Options) -> io::Result<()> {
        self.running = Some(spawn(self.name, options)?);
        Ok(())
    }

    fn give(&self, message: ToRole) {
        if let Some((_, control)) = &self.running {
            // If this fails, the role has just ended, and it gets a new link after its restart.
            let _ = handoff::send_to_role(control, message);
        }
    }

    /// Notices the end of the process.
    fn check(&mut self) -> io::Result<()> {
        if let Some((child, _)) = &mut self.running
            && let Some(status) = child.try_wait()?
        {
            eprintln!("start: the {} role ended ({status})", self.name);
            self.running = None;
            self.start = Instant::now() + PAUSE;
        }
        Ok(())
    }
}

fn folder(path: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// Makes the folders of the roles. As root, the web role's folder and what is in it become its own.
pub fn folders(options: &Options) -> io::Result<()> {
    let state = &options.state;
    let web = state.join("web");
    let sim = options.board == "sim";
    folder(&web)?;
    folder(&state.join(sandbox::NOTHING))?;
    if sim {
        folder(&state.join("sim"))?;
    }
    if !rustix::process::geteuid().is_root() {
        eprintln!("start: not root, so all roles are the same user and see all files");
        return Ok(());
    }
    if !sim {
        encoder_firmware(&state.join("video"))?;
    }
    let id = Role::Web.id();
    if std::fs::metadata(&web)?.uid() != id {
        // Only while the folder is not its own yet: what is in there is not from the web role, so it cannot trick us.
        for entry in std::fs::read_dir(&web)? {
            std::os::unix::fs::lchown(entry?.path(), Some(id), Some(id))?;
        }
        std::fs::set_permissions(&web, std::fs::Permissions::from_mode(0o700))?;
        std::os::unix::fs::lchown(&web, Some(id), Some(id))?;
    }
    if sim {
        // The simulated input finds the simulated screen by name.
        for f in [state, &state.join("sim")] {
            std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o711))?;
        }
    }
    Ok(())
}

/// Makes the folder of the video role, with a copy of the encoder's firmware. The role can read it, and only root can change it.
fn encoder_firmware(root: &Path) -> io::Result<()> {
    use std::fs::{Permissions, set_permissions};
    let file = root.join(sandbox::FIRMWARE.trim_start_matches('/'));
    let folder = file.parent().unwrap_or(root);
    std::fs::create_dir_all(folder)?;
    for f in folder.ancestors().take_while(|f| f.starts_with(root)) {
        set_permissions(f, Permissions::from_mode(0o755))?;
    }
    match std::fs::read(sandbox::FIRMWARE) {
        Ok(new) => {
            if std::fs::read(&file).ok().as_ref() != Some(&new) {
                std::fs::write(&file, new)?;
            }
            set_permissions(&file, Permissions::from_mode(0o644))
        }
        Err(e) => {
            eprintln!(
                "start: the encoder will not work: {}: {e}",
                sandbox::FIRMWARE
            );
            Ok(())
        }
    }
}

fn connect(web: &Running, other: &Running) -> io::Result<()> {
    let message = |fd| {
        if other.name == "video" {
            ToRole::Video(fd)
        } else {
            ToRole::Input(fd)
        }
    };
    let (a, b) = handoff::stream_pair()?;
    web.give(message(a));
    other.give(message(b));
    if other.name == "input" {
        let (a, b) = handoff::pair()?;
        web.give(ToRole::Drive(a));
        other.give(ToRole::Drive(b));
    }
    Ok(())
}

pub fn run(options: &Options) -> io::Result<()> {
    crate::record("start", options)?;
    folders(options)?;
    let now = Instant::now();
    let mut roles = NAMES.map(|name| Running {
        name,
        running: None,
        start: now,
    });
    loop {
        let mut new = [false; NAMES.len()];
        for (role, new) in roles.iter_mut().zip(&mut new) {
            role.check()?;
            if role.running.is_none() && Instant::now() >= role.start {
                role.spawn(options)?;
                *new = true;
            }
        }
        for i in 1..NAMES.len() {
            let both = roles[WEB].running.is_some() && roles[i].running.is_some();
            if both && (new[WEB] || new[i]) {
                connect(&roles[WEB], &roles[i])?;
            }
        }
        let wait = Duration::from_millis(200);
        let Some((_, control)) = &roles[WEB].running else {
            std::thread::sleep(wait);
            continue;
        };
        let mut fds = [PollFd::new(control, PollFlags::IN)];
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: wait.subsec_nanos().into(),
        };
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            r => r?,
        };
        match handoff::receive_from_web(control) {
            // On a device this goes to the small screen.
            Ok(Some(FromWeb::ShowCode(code))) => println!("Setup code: {code}"),
            Ok(Some(FromWeb::HideCode)) => println!("The setup code is no longer needed."),
            // It ended; `check` sees that next time.
            Ok(None) => std::thread::sleep(wait),
            Err(e) => {
                eprintln!("start: {e}");
                std::thread::sleep(wait);
            }
        }
    }
}
