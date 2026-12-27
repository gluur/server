//! Starts one of the installed versions, and goes back to the one before when a new one does not work. Where the card has two systems, it
//! does the same for the system that it is in: then the way back is a restart of the device.
//!
//! This is the program in the system image, which updates of the server never replace. So the way back does not depend on the new version. It
//! stays as the parent of the version that runs, and does nothing else.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gluur_core::handoff;
use gluur_update::Version;
use gluur_update::link::{self, Info, Wish};
use gluur_update::systems::{Failed, Status, Systems, Why};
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
    /// The device must restart.
    Restart,
    /// The device must restart with the other system: this new one, or the one before.
    Other(Option<Version>),
}

/// The system in which we are, if there are two.
struct This {
    systems: Systems,
    /// Until when somebody must have used it.
    trial: Option<Instant>,
    /// It is not what its update said, so it cannot stay, also when somebody uses it.
    wrong: bool,
    /// Nobody chose this one. If somebody uses it, it stays.
    unchosen: bool,
    /// Somebody used it, but that is not stored. When to try that again.
    unsaved: Option<Instant>,
    /// A system that could not be started, because that could not be stored.
    never: Option<Failed>,
}

/// To store again what could not be stored.
const AGAIN: Duration = Duration::from_secs(60);

impl This {
    /// The system on trial does not stay. `false`: the card does not store that, so a restart would only start this one again.
    fn lose(&mut self, why: Why) -> bool {
        // That is the reason, whatever happens until the card stores it.
        let why = if self.wrong { Why::Wrong } else { why };
        let can = self.systems.give_up(why);
        // Then try again soon. Until that works, somebody can still use it, and then it stays.
        self.trial = (!can).then(|| Instant::now() + AGAIN);
        if !can {
            gluur_core::log!("start: the card does not store that the other system should start");
        }
        can
    }

    fn keep(&mut self) {
        (self.trial, self.unchosen) = (None, false);
        self.unsaved = match self.systems.keep() {
            Ok(()) => {
                gluur_core::log!("start: this system works and stays");
                None
            }
            Err(e) => {
                gluur_core::log!(
                    "start: this system works, but that cannot be stored, so it is gone after a restart: {e}"
                );
                Some(Instant::now() + AGAIN)
            }
        };
    }
}

pub fn run(folder: &Path, options: &Options) -> io::Result<()> {
    let systems = crate::boards::systems(options).transpose();
    // Then it is not known in which one we are, and an update could go to the wrong place.
    let broken = systems.is_err();
    let mut this = systems.ok().flatten().map(|mut systems| {
        let is = systems.begin(options.trial_time);
        let trial = is.trial.map(|left| Instant::now() + left);
        This {
            systems,
            trial,
            wrong: false,
            unchosen: is.unchosen,
            unsaved: None,
            never: None,
        }
    });
    if let Some(t) = &mut this
        && t.trial.is_some()
        && t.systems.is_wrong()
    {
        gluur_core::log!("start: the new system has another version than its update said");
        t.wrong = true;
        if t.lose(Why::Wrong) {
            return t.systems.restart();
        }
    }
    let mut versions = match &this {
        Some(t) => Versions::open(&t.systems.versions()),
        None => Versions::open(folder),
    };
    // The roles become our children when the process ends that started them, so that we can wait for them.
    set_child_subreaper(Some(rustix::process::getpid()))?;
    loop {
        let mut chosen = versions.choose();
        if broken {
            (chosen.info.possible, chosen.info.damaged) = (false, true);
        }
        if let Some(t) = &mut this {
            describe(&mut chosen.info, t.systems.begin(options.trial_time));
            if t.never.is_some() {
                chosen.info.system_failed = t.never;
            }
        }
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
            Err(e) => match &mut this {
                Some(t) if t.trial.is_some() => {
                    if t.lose(Why::Ended) {
                        return t.systems.restart();
                    }
                    return Err(e);
                }
                _ => return Err(e),
            },
        };
        let next = follow(
            &control,
            &chosen,
            &mut versions,
            &mut this,
            options.trial_time,
        );
        // This also tells the version to end.
        drop(control);
        let status = end(&mut child)?;
        match next? {
            Next::Again => {
                if let Some(t) = &mut this {
                    t.never = None;
                }
            }
            // Only now, when nobody can have the other system open for writing any more.
            Next::Other(new) => {
                if let Some(t) = &mut this
                    && other(t, &mut versions, new)
                {
                    gluur_core::log!("start: the device restarts with the other system");
                    return t.systems.restart();
                }
            }
            Next::Restart => {
                gluur_core::log!("start: the device restarts");
                return match &mut this {
                    Some(t) => t.systems.restart(),
                    None => Ok(()),
                };
            }
            Next::Ended => {
                let text = format!("version {v} ended ({status})");
                return Err(io::Error::other(text));
            }
        }
    }
}

/// Marks the other system for the next start. The server that runs was good enough to ask for that. It must be there when somebody comes back.
fn other(this: &mut This, versions: &mut Versions, new: Option<Version>) -> bool {
    let done = versions.keep().and_then(|()| match new {
        Some(v) => this.systems.try_other(v).map(|()| true),
        None => this.systems.back(),
    });
    match done {
        Ok(true) => return true,
        Ok(false) => gluur_core::log!("start: there is no system to go back to"),
        Err(e) => {
            gluur_core::log!("start: cannot start the other system: {e}");
            let why = Why::Never;
            this.never = new.map(|version| Failed { version, why });
        }
    }
    false
}

/// Adds what a version should know about the system.
fn describe(info: &mut Info, is: Status) {
    info.slot = Some(is.slot);
    info.system = is.version;
    info.system_before = is.before;
    info.system_failed = is.failed;
    info.system_trial = is.trial.is_some();
    info.system_unchosen = is.unchosen;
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

/// Somebody used the version on trial. Returns when to try again to store that.
fn keep(versions: &mut Versions, v: Version) -> Option<Instant> {
    match versions.keep() {
        Ok(()) => {
            gluur_core::log!("start: version {v} works and stays");
            None
        }
        Err(e) => {
            gluur_core::log!(
                "start: version {v} works, but that cannot be stored, so it is gone after a restart: {e}"
            );
            Some(Instant::now() + AGAIN)
        }
    }
}

/// Does what the version wishes, until another one must start.
fn follow(
    control: &OwnedFd,
    chosen: &Chosen,
    versions: &mut Versions,
    this: &mut Option<This>,
    trial_time: Duration,
) -> io::Result<Next> {
    let v = chosen.info.version;
    let end = Instant::now() + trial_time;
    let mut trial = chosen.info.trial;
    // Somebody used this version, but that is not stored. When to try that again.
    let mut unsaved: Option<Instant> = None;
    loop {
        let mut fds = [PollFd::new(control, PollFlags::IN)];
        let system_end = this.as_ref().and_then(|t| t.trial.or(t.unsaved));
        let ends = trial.then_some(end).into_iter();
        let first = ends.chain(system_end).chain(unsaved).min();
        let left = first.map(|t| t.saturating_duration_since(Instant::now()));
        let timeout = left.map(|l| l.try_into()).transpose();
        match poll(&mut fds, timeout.map_err(io::Error::other)?.as_ref()) {
            Ok(0) => {
                if unsaved.is_some_and(|at| Instant::now() >= at) {
                    unsaved = keep(versions, v);
                }
                if let Some(t) = this
                    && t.unsaved.is_some_and(|at| Instant::now() >= at)
                {
                    t.keep();
                }
                if let Some(t) = this
                    && t.trial.is_some_and(|end| Instant::now() >= end)
                {
                    if !t.wrong {
                        gluur_core::log!("start: nobody used the new system in time");
                    }
                    if t.lose(Why::Unused) {
                        return Ok(Next::Restart);
                    }
                }
                if !trial || Instant::now() < end {
                    continue;
                }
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
        let wish = text.as_deref().map(Wish::read);
        if let Some(t) = this {
            match &wish {
                None if t.trial.is_some() && !trial => {
                    gluur_core::log!("start: the server ended while the system was on trial");
                    if t.lose(Why::Ended) {
                        return Ok(Next::Restart);
                    }
                }
                Some(Some(Wish::Keep)) if t.wrong => {
                    gluur_core::log!("start: somebody uses this system, but it cannot stay");
                }
                Some(Some(Wish::Keep)) if t.trial.is_some() || t.unchosen => t.keep(),
                Some(Some(Wish::TrySystem(new))) => return Ok(Next::Other(Some(*new))),
                Some(Some(Wish::BackSystem)) => return Ok(Next::Other(None)),
                _ => {}
            }
        }
        match wish {
            None if trial => {
                gluur_core::log!("start: version {v} ended while it was on trial");
                versions.failed();
                return Ok(Next::Again);
            }
            None => return Ok(Next::Ended),
            Some(Some(Wish::Keep)) if trial => {
                unsaved = keep(versions, v);
                trial = false;
            }
            // The version starts again also when this fails. Otherwise it goes on with what it knew before, and the page is wrong.
            Some(Some(Wish::Try(new))) => {
                match versions.try_version(new) {
                    Ok(true) => {}
                    Ok(false) => gluur_core::log!("start: there is no whole version {new}"),
                    Err(e) => gluur_core::log!("start: cannot try version {new}: {e}"),
                }
                return Ok(Next::Again);
            }
            Some(Some(Wish::Back)) => {
                match versions.back() {
                    Ok(true) => {}
                    Ok(false) => gluur_core::log!("start: there is no version to go back to"),
                    Err(e) => gluur_core::log!("start: cannot go back: {e}"),
                }
                return Ok(Next::Again);
            }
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
