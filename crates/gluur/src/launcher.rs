//! Starts one of the installed versions, and goes back to the one before when a new one does not work.
//!
//! This is the program in the system image, which updates never replace. So the way back does not depend on the new version. It stays as the
//! parent of the version that runs, and does nothing else.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gluur_core::handoff;
use gluur_update::link::{self, Wish};
use gluur_update::versions::{Chosen, Versions};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitOptions, kill_process_group, set_child_subreaper, wait};

use crate::Options;

/// How long all processes of a version may take to end. The video role must stop the hardware first.
const END: Duration = Duration::from_secs(20);

enum Next {
    /// Choose and start again.
    Again,
    /// The version ended by itself, although nobody asked for it.
    Ended,
}

pub fn run(folder: &Path, options: &Options) -> io::Result<()> {
    let mut versions = Versions::open(folder);
    // The roles become our children when the process ends that started them, so that we can wait for them.
    set_child_subreaper(Some(rustix::process::getpid()))?;
    loop {
        let chosen = versions.choose();
        let v = chosen.info.version;
        gluur_core::log!(
            "start: version {v}{}",
            if chosen.info.trial { ", on trial" } else { "" }
        );
        let (mut child, control) = match spawn(&chosen, options) {
            Ok(c) => c,
            Err(e) if chosen.info.trial => {
                gluur_core::log!("start: version {v} does not start: {e}");
                versions.failed();
                continue;
            }
            Err(e) => return Err(e),
        };
        let next = follow(&control, &chosen, &mut versions, options.trial_time);
        // This also tells the version to end.
        drop(control);
        let status = end(&mut child)?;
        match next? {
            Next::Again => {}
            Next::Ended => {
                let text = format!("version {v} ended ({status})");
                return Err(io::Error::other(text));
            }
        }
    }
}

fn spawn(chosen: &Chosen, options: &Options) -> io::Result<(Child, OwnedFd)> {
    let (ours, theirs) = handoff::pair()?;
    let program = match &chosen.program {
        Some(p) => p.clone(),
        None => std::env::current_exe()?,
    };
    let child = Command::new(program)
        .arg("serve")
        .args(&options.given)
        .env_clear()
        .stdin(Stdio::from(theirs))
        // So that all its processes can be ended together.
        .process_group(0)
        .spawn()?;
    // If this fails, it has just ended, and `follow` sees that.
    let _ = link::send(&ours, &chosen.info.text());
    Ok((child, ours))
}

/// Does what the version wishes, until another one must start.
fn follow(
    control: &OwnedFd,
    chosen: &Chosen,
    versions: &mut Versions,
    trial_time: Duration,
) -> io::Result<Next> {
    let v = chosen.info.version;
    let end = Instant::now() + trial_time;
    let mut trial = chosen.info.trial;
    loop {
        let mut fds = [PollFd::new(control, PollFlags::IN)];
        let left = trial.then(|| end.saturating_duration_since(Instant::now()));
        let timeout = left.map(|l| l.try_into()).transpose();
        match poll(&mut fds, timeout.map_err(io::Error::other)?.as_ref()) {
            Ok(0) => {
                gluur_core::log!("start: nobody used version {v} in time");
                versions.failed();
                return Ok(Next::Again);
            }
            Err(Errno::INTR) => continue,
            r => r?,
        };
        let text = match link::receive(control) {
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => None,
            t => t?,
        };
        match text.as_deref().map(Wish::read) {
            None if trial => {
                gluur_core::log!("start: version {v} ended while it was on trial");
                versions.failed();
                return Ok(Next::Again);
            }
            None => return Ok(Next::Ended),
            Some(Some(Wish::Keep)) if trial => {
                match versions.keep() {
                    Ok(()) => gluur_core::log!("start: version {v} works and stays"),
                    Err(e) => gluur_core::log!(
                        "start: version {v} works, but that cannot be stored, so it is gone after a restart: {e}"
                    ),
                }
                trial = false;
            }
            Some(Some(Wish::Try(new))) => match versions.try_version(new) {
                Ok(true) => return Ok(Next::Again),
                Ok(false) => gluur_core::log!("start: there is no whole version {new}"),
                Err(e) => gluur_core::log!("start: cannot try version {new}: {e}"),
            },
            Some(Some(Wish::Back)) => match versions.back() {
                Ok(true) => return Ok(Next::Again),
                Ok(false) => gluur_core::log!("start: there is no version to go back to"),
                Err(e) => gluur_core::log!("start: cannot go back: {e}"),
            },
            // From a newer version, or not needed.
            Some(_) => {}
        }
    }
}

/// A process that hangs in a driver does not even end when it is killed. Then go on without it after this: the new version sees that the video
/// hardware is in use and leaves it alone, but everything else works.
const HANGS: Duration = Duration::from_secs(5);

/// Waits until no process of the version is left. Two must never use the video hardware at once.
fn end(child: &mut Child) -> io::Result<std::process::ExitStatus> {
    let group = Pid::from_child(child);
    let start = Instant::now();
    let mut killed = false;
    let mut status = None;
    loop {
        if status.is_none() {
            status = child.try_wait()?;
        }
        if let Some(status) = status {
            // The others are ours now.
            match wait(WaitOptions::NOHANG) {
                Ok(Some(_)) => continue,
                Err(Errno::CHILD) => return Ok(status),
                Ok(None) | Err(Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
        if !killed && start.elapsed() > END {
            gluur_core::log!("start: the old processes do not end, so they are killed");
            let _ = kill_process_group(group, Signal::KILL);
            killed = true;
        }
        if let Some(status) = status
            && killed
            && start.elapsed() > END + HANGS
        {
            gluur_core::log!(
                "start: a process hangs in a driver and does not end. The device must restart"
            );
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
