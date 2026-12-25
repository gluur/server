//! The roles, as seen from their own process. Standard input is the link to the starting process.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use gluur_core::board::{InputSink, PowerButtons, VideoSource, VirtualDrive};
use gluur_core::handoff::{self, ToRole};
use gluur_core::input::{Held, ToInput};
use gluur_core::link::{self, Inbox, Message};
use gluur_core::media::{self, DriveState, ToDrive};
use gluur_core::power::{Button, FromInput, PowerState, Presser};
use gluur_core::steps;
use gluur_core::video::{FromVideo, ToVideo};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::net::SendFlags;

use crate::Options;
use crate::sandbox::{self, Layers, Place, Role};

pub fn run(role: &str, options: &Options) -> io::Result<()> {
    if let Some(path) = &options.steps {
        steps::open(path, role)?;
    }
    steps::mark("the role starts");
    let layers = options.trial.map_or(
        Layers {
            filter: options.filter,
            ..Layers::ALL
        },
        |t| t.layers,
    );
    sandbox::begin()?;
    let control = io::stdin().as_fd().try_clone_to_owned()?;
    // Each role first opens what it needs, then gives up its rights, and only then listens to anybody.
    match role {
        "web" => {
            let place = Place::new(Role::Web, options);
            let engine = options.engine && options.board != "sim";
            if engine && let Err(e) = board_sg2002::prepare_packet_crypto(gluur_web::VIEWERS) {
                eprintln!("web: no crypto engine, so in software: {e}");
            }
            let web = gluur_web::Web::new(gluur_web::Config {
                listen: options.listen,
                state: place.inside.clone(),
                control,
                crypto: engine.then_some(board_sg2002::packet_crypto),
                groups: options.groups,
            })?;
            sandbox::enter(&place, layers)?;
            web.run()
        }
        "video" => {
            sandbox::ignore_signals()?;
            sandbox::check_firmware(options, layers)?;
            let mut source = video_source(options)?;
            sandbox::enter(&Place::new(Role::Video, options), layers)?;
            source.confined();
            steps::mark("ready");
            let result = video(&control, &mut *source);
            steps::mark("take the video down");
            drop(source);
            steps::mark("the role ends");
            result
        }
        "input" => {
            // A power button must not stay down, so this role also ends only when its link closes.
            sandbox::ignore_signals()?;
            let mut hands = hands(options)?;
            sandbox::enter(&Place::new(Role::Input, options), layers)?;
            // An earlier process of this role may have been killed with something down.
            hands.release()?;
            if let Some(d) = &mut hands.drive {
                d.eject()?;
            }
            let result = input(&control, &mut hands);
            hands.release().and(result)
        }
        _ => Err(io::Error::other("unknown role")),
    }
}

fn video_source(options: &Options) -> io::Result<Box<dyn VideoSource>> {
    let Some(receiver) = board_sg2002::board(&options.board) else {
        return Ok(Box::new(board_sim::video(
            &options.state.join("sim"),
            options.complete_every,
        )?));
    };
    Ok(Box::new(board_sg2002::video(board_sg2002::Settings {
        trial: options.trial.map_or(board_sg2002::Trial::NONE, |t| t.board),
        receiver,
        fps: options.fps,
        kbps: options.kbps,
        group: options.complete_every,
    })?))
}

/// Everything with which the input role touches the attached computer.
struct Hands {
    sink: Box<dyn InputSink>,
    buttons: Option<Box<dyn PowerButtons>>,
    drive: Option<Box<dyn VirtualDrive>>,
}

impl Hands {
    fn release(&mut self) -> io::Result<()> {
        // All of them, also when one fails.
        let mut result = Ok(());
        if let Some(b) = &mut self.buttons {
            for button in Button::ALL {
                result = result.and(b.set(button, false));
            }
        }
        result.and(self.sink.send(&ToInput::Release))
    }
}

fn hands(options: &Options) -> io::Result<Hands> {
    if options.board == "sim" {
        let sim = options.state.join("sim");
        return Ok(Hands {
            sink: Box::new(board_sim::input(&sim)?),
            buttons: Some(Box::new(board_sim::power(&sim)?)),
            drive: Some(Box::new(board_sim::drive(&sim)?)),
        });
    }
    eprintln!("input: this board has no keyboard, mouse, power buttons and drive yet");
    Ok(Hands {
        sink: Box::new(Nothing),
        buttons: None,
        drive: None,
    })
}

struct Nothing;

impl InputSink for Nothing {
    fn send(&mut self, _: &ToInput) -> io::Result<()> {
        Ok(())
    }
}

/// The socket to the web role, with the messages that came in so far.
struct Link<M> {
    socket: UnixStream,
    inbox: Inbox<M>,
    /// Nothing was done with it yet. Within one wait an old link can close and a new one come.
    new: bool,
}

/// Waits until something can be read from the link or from the starting process, which may hand over a new link.
/// `drive` is the link for [`media`]; only the input role has one. The result says whether something can be read from it. `None` means
/// that this role must end.
fn wait<M: Message>(
    control: &OwnedFd,
    link: &mut Option<Link<M>>,
    drive: &mut Option<OwnedFd>,
    timeout: Option<Duration>,
) -> io::Result<Option<bool>> {
    let mut fds = vec![PollFd::new(control, PollFlags::IN)];
    if let Some(l) = link {
        fds.push(PollFd::new(&l.socket, PollFlags::IN));
    }
    let link_there = fds.len() == 2;
    if let Some(d) = drive {
        fds.push(PollFd::new(d, PollFlags::IN));
    }
    let drive_there = fds.len() - usize::from(link_there) == 2;
    let timeout = timeout.map(|t| Timespec {
        tv_sec: t.as_secs() as i64,
        tv_nsec: t.subsec_nanos().into(),
    });
    match poll(&mut fds, timeout.as_ref()) {
        Err(rustix::io::Errno::INTR) => return Ok(Some(false)),
        r => r?,
    };
    let ready: Vec<bool> = fds.iter().map(|f| !f.revents().is_empty()).collect();
    let mut drive_ready = drive_there && ready.last() == Some(&true);
    if link_there
        && ready[1]
        && let Some(l) = link
        && !matches!(l.inbox.fill(&mut l.socket), Ok(true))
    {
        *link = None;
    }
    if ready[0] {
        match handoff::receive_in_role(control)? {
            None => return Ok(None),
            Some(ToRole::Drive(fd)) => {
                *drive = Some(fd);
                drive_ready = false;
            }
            Some(ToRole::Video(fd) | ToRole::Input(fd)) => {
                *link = Some(Link {
                    socket: fd.into(),
                    inbox: Inbox::default(),
                    new: true,
                });
            }
        }
    }
    Ok(Some(drive_ready))
}

/// The next message. A link with a bad message is closed; the starting process does not make a new one, because then the web role
/// is broken or was taken over, and it can only come back by a restart.
fn next_message<M: Message>(link: &mut Option<Link<M>>, role: &str) -> Option<M> {
    match link.as_mut()?.inbox.next() {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{role}: refused a message from the web role: {e}");
            *link = None;
            None
        }
    }
}

const RETRY: Duration = Duration::from_secs(2);

fn video(control: &OwnedFd, source: &mut dyn VideoSource) -> io::Result<()> {
    let mut link: Option<Link<ToVideo>> = None;
    let (mut watched, mut complete) = (false, false);
    let mut told = None;
    // After an error, wait before the next try, longer each time. Capture goes on: to start and stop it again and again is a risk.
    let (mut next_try, mut pause_after_error) = (Instant::now(), RETRY);
    loop {
        // While somebody watches, the wait is inside `next_picture`.
        let try_now = watched && Instant::now() >= next_try;
        let pause = if try_now {
            Duration::ZERO
        } else {
            Duration::from_millis(500)
        };
        if wait(control, &mut link, &mut None, Some(pause))?.is_none() {
            return Ok(());
        }
        if link.as_mut().is_none_or(|l| std::mem::take(&mut l.new)) {
            told = None;
            if watched {
                watched = false;
                source.pause();
            }
        }
        while let Some(m) = next_message(&mut link, "video") {
            match m {
                ToVideo::Start => (watched, complete) = (true, true),
                ToVideo::Stop => {
                    watched = false;
                    source.pause();
                }
                ToVideo::Keyframe => complete = true,
            }
        }
        let Some(l) = &mut link else { continue };
        let signal = source.signal();
        let mut sent = Ok(());
        if told.is_none()
            && let Some((width, height)) = source.only_size()
        {
            sent = link::send(&mut l.socket, &FromVideo::Only { width, height });
        }
        if told != Some(signal) {
            told = Some(signal);
            sent = sent.and_then(|()| link::send(&mut l.socket, &FromVideo::Signal(signal)));
        }
        if watched && sent.is_ok() && Instant::now() >= next_try {
            match source.next_picture(complete, Duration::from_millis(100)) {
                Ok(Some(p)) => {
                    complete = false;
                    pause_after_error = RETRY;
                    sent = link::send(&mut l.socket, &FromVideo::Picture(p));
                }
                Ok(None) => {}
                Err(e) => {
                    eprintln!("video: {e}; next try in {} s", pause_after_error.as_secs());
                    source.pause();
                    complete = true;
                    next_try = Instant::now() + pause_after_error;
                    pause_after_error = (2 * pause_after_error).min(16 * RETRY);
                }
            }
        }
        if sent.is_err() {
            link = None;
        }
    }
}

/// The web role lets go of keys after three seconds without a sign of life from the page. This is for a web role that hangs.
const SILENCE: Duration = Duration::from_secs(5);
/// How often to look whether the computer is on.
const LOOK: Duration = Duration::from_millis(500);

fn input(control: &OwnedFd, hands: &mut Hands) -> io::Result<()> {
    let mut link: Option<Link<ToInput>> = None;
    let mut held = Held::default();
    let mut presser = Presser::default();
    let mut told = None;
    // The drive keeps its image when the web role goes: the computer may be in the middle of an installation.
    let mut drive_link = None;
    let mut drive = DriveState::default();
    let mut told_drive = None;
    loop {
        let now = Instant::now();
        let next = [
            presser.next(now),
            held.since().map(|t| t + SILENCE),
            (link.is_some() && hands.buttons.is_some()).then(|| now + LOOK),
        ];
        let next = next.into_iter().flatten().min();
        let pause = next.map(|t| t.saturating_duration_since(now));
        let Some(drive_ready) = wait(control, &mut link, &mut drive_link, pause)? else {
            return Ok(());
        };
        let now = Instant::now();
        // First of all, so that nothing below can make a press longer.
        if let (Some(button), Some(b)) = (presser.end(now), &mut hands.buttons) {
            b.set(button, false)?;
        }
        let new = link.as_mut().is_none_or(|l| std::mem::take(&mut l.new));
        if new {
            (told, told_drive) = (None, None);
        }
        // Without the web role nobody can let go of a key any more. A press of the power button goes on: it ends by itself, and a
        // long press that is cut off would be a short one, which means something else.
        if held.since().is_some_and(|t| new || now >= t + SILENCE) {
            held = Held::default();
            hands.sink.send(&ToInput::Release)?;
        }
        while let Some(m) = next_message(&mut link, "input") {
            match (m, &mut hands.buttons) {
                (ToInput::Press(p), Some(b)) => {
                    if presser.ask(p, now) {
                        eprintln!("input: {p:?} press, {:?} button", p.button());
                        b.set(p.button(), true)?;
                    }
                }
                (ToInput::Press(_), None) => {}
                (m, _) => {
                    held.note(&m, now);
                    hands.sink.send(&m)?;
                }
            }
        }
        if drive_ready && let Some(l) = &drive_link {
            match media::receive(l) {
                Ok(Some((m, file))) => {
                    use_drive(hands, &mut drive, m, file)?;
                    // An answer also when nothing changed.
                    told_drive = None;
                }
                Ok(None) => drive_link = None,
                Err(e) => {
                    eprintln!("input: refused a message about the drive: {e}");
                    drive_link = None;
                }
            }
        }
        // The link may just have closed because of a bad message.
        if link.is_none() && held.since().is_some() {
            held = Held::default();
            hands.sink.send(&ToInput::Release)?;
        }
        let Some(l) = &mut link else { continue };
        let state = hands.buttons.as_mut().map(|b| PowerState {
            on: b.is_on(),
            busy: presser.busy(now),
        });
        if told != Some(state) {
            told = Some(state);
            if !tell(&l.socket, &FromInput::Power(state)) {
                link = None;
                continue;
            }
        }
        let state = hands.drive.is_some().then(|| drive.clone());
        if told_drive.as_ref() != Some(&state) {
            told_drive = Some(state.clone());
            if !tell(&l.socket, &FromInput::Drive(state)) {
                link = None;
            }
        }
    }
}

/// A drive that cannot take the image is no reason to end; one that cannot let go of the old image is.
fn use_drive(
    hands: &mut Hands,
    state: &mut DriveState,
    message: ToDrive,
    file: Option<OwnedFd>,
) -> io::Result<()> {
    let Some(drive) = &mut hands.drive else {
        return Ok(());
    };
    drive.eject()?;
    *state = DriveState::default();
    let (ToDrive::Insert(image), Some(file)) = (message, file) else {
        return Ok(());
    };
    let size = media::check_file(&file);
    match size.and_then(|size| drive.insert(&image, File::from(file), size)) {
        Ok(()) => state.inserted = Some(image),
        Err(e) => {
            eprintln!("input: cannot insert {}: {e}", image.name());
            state.problem = true;
        }
    }
    Ok(())
}

/// Sends without waiting: a web role that does not read must not hold up this role while a button is down.
fn tell(to: &UnixStream, message: &FromInput) -> bool {
    let mut out = Vec::new();
    link::encode(message, &mut out);
    let flags = SendFlags::DONTWAIT | SendFlags::NOSIGNAL;
    rustix::net::send(to, &out, flags) == Ok(out.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_web_role_that_does_not_read_holds_nothing_up() {
        let (ours, _theirs) = UnixStream::pair().unwrap();
        let start = Instant::now();
        let sent = (0..1_000_000).find(|_| !tell(&ours, &FromInput::Power(None)));
        assert!(sent.is_some_and(|n| n > 10), "{sent:?}");
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
