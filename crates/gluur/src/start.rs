//! Starts the roles, connects them and starts them again when one ends.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gluur_core::handoff::{self, FromWeb, ToRole};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::Options;

const NAMES: [&str; 3] = ["web", "video", "input"];
const WEB: usize = 0;
/// Wait this long before a role is started again.
const PAUSE: Duration = Duration::from_secs(1);

struct Role {
    name: &'static str,
    running: Option<(Child, OwnedFd)>,
    /// When to start it.
    start: Instant,
}

impl Role {
    fn spawn(&mut self, options: &Options) -> io::Result<()> {
        let (ours, theirs) = handoff::pair()?;
        let child = Command::new(std::env::current_exe()?)
            .args([
                "role",
                self.name,
                "--board",
                &options.board,
                "--listen",
                &options.listen.to_string(),
            ])
            .arg("--state")
            .arg(&options.state)
            .env_clear()
            .stdin(Stdio::from(theirs))
            .spawn()?;
        self.running = Some((child, ours));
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

fn connect(web: &Role, other: &Role) -> io::Result<()> {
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
    Ok(())
}

pub fn run(options: &Options) -> io::Result<()> {
    folder(&options.state.join("web"))?;
    folder(&options.state.join("sim"))?;
    let now = Instant::now();
    let mut roles = NAMES.map(|name| Role {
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
