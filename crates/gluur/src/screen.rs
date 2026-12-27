//! The role of the tiny screen on the device, and `gluur test-screen`.
//!
//! Nothing waits for this role. A display that is missing, broken or hangs costs only this process.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gluur_core::board::DeviceButton;
use gluur_core::handoff::{self, ToRole};
use gluur_core::link::{self, Inbox};
use gluur_core::screen::{Place, Seen, Works};
use gluur_screen::Keeper;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use tiny_screen::{Display, Mono, Panel};

use crate::Options;
use crate::sandbox::{self, Role};

/// How a display is connected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wiring {
    pub panel: Panel,
    pub bus: PathBuf,
    pub address: u8,
    /// The button that wakes it.
    pub button: Option<board_gpio::ButtonAt>,
}

/// What the owner says about it. What is `None` comes from the board.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wanted {
    pub on: Option<bool>,
    pub controller: Option<tiny_screen::Controller>,
    pub size: Option<(u16, u16)>,
    pub bus: Option<PathBuf>,
    pub address: Option<u8>,
    pub first_page: Option<u8>,
    pub upside_down: Option<bool>,
    pub button: Option<board_gpio::ButtonAt>,
}

pub type AnyDisplay = Box<dyn Display<Picture = Mono>>;

/// Everything of this role that is open. A part that could not be opened is not there.
pub struct Parts {
    pub display: Option<AnyDisplay>,
    pub size: (u16, u16),
    pub button: Option<Box<dyn DeviceButton>>,
}

/// Opens both. The log says what is missing.
pub fn open(options: &Options) -> Option<Parts> {
    let wiring = options.screen.as_ref()?;
    let there = |what: &str, e: io::Error| gluur_core::log!("screen: no {what}: {e}");
    let hardware = options.hardware();
    let display = hardware.display(wiring, options);
    let button = wiring
        .button
        .as_ref()
        .map(|b| hardware.device_button(b, options));
    Some(Parts {
        display: display.map_err(|e| there("display", e)).ok(),
        size: (wiring.panel.width, wiring.panel.height),
        button: button.and_then(|b| b.map_err(|e| there("button for the display", e)).ok()),
    })
}

// ---- Where the device is ----

/// Looks from time to time how the device can be reached. That is part of the starting process, so it also works without other roles.
pub struct Finder {
    listen: SocketAddr,
    name_file: Option<PathBuf>,
    /// The log says once that the file cannot be used.
    complained: bool,
    next: Instant,
    /// What the role was told.
    told: Option<Place>,
}

/// This costs a few system calls.
const LOOK: Duration = Duration::from_secs(2);

impl Finder {
    pub fn new(listen: SocketAddr, name_file: Option<PathBuf>) -> Self {
        Finder {
            listen,
            name_file,
            complained: false,
            next: Instant::now(),
            told: None,
        }
    }

    /// The role is new and knows nothing.
    pub fn forget(&mut self) {
        self.told = None;
        self.next = Instant::now();
    }

    /// The new place, if it changed. Call [`Self::told`] when it was sent.
    pub fn look(&mut self) -> Option<Place> {
        let now = Instant::now();
        if now < self.next {
            return None;
        }
        self.next = now + LOOK;
        let place = place(self.listen.ip(), self.name());
        (self.told.as_ref() != Some(&place)).then_some(place)
    }

    pub fn told(&mut self, place: Place) {
        self.told = Some(place);
    }

    fn name(&mut self) -> String {
        let Some(file) = &self.name_file else {
            return String::new();
        };
        let name = announced(file);
        if let Err(e) = &name
            && !self.complained
        {
            gluur_core::log!("screen: no name from {}: {e}", file.display());
        }
        self.complained = name.is_err();
        name.unwrap_or_default()
    }
}

/// The name that the system announces, or nothing. The host name of the system says nothing about that: the network may not know it, or
/// another device may have the same.
fn announced(file: &Path) -> io::Result<String> {
    let text = match gluur_look::small_file(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        text => text?,
    };
    let name = text.trim();
    let part = |p: &str| {
        !p.is_empty()
            && !p.starts_with('-')
            && !p.ends_with('-')
            && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if !name.is_empty() && !(Place::is_name(name) && name.split('.').all(part)) {
        return Err(io::Error::other("that is not the name of a device"));
    }
    Ok(name.to_owned())
}

fn place(listen: IpAddr, name: String) -> Place {
    let (address, v6) = match listen {
        IpAddr::V4(a) if !a.is_unspecified() => (Some(a), false),
        IpAddr::V6(a) if !a.is_unspecified() => (None, true),
        _ => (v4(), listen.is_ipv6() && v6()),
    };
    Place {
        name,
        address,
        v6: v6 && address.is_none(),
    }
}

/// Our address on the way to this one. For UDP that only asks the kernel, and nothing is sent.
fn towards(to: IpAddr) -> Option<IpAddr> {
    let any: IpAddr = match to {
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let s = UdpSocket::bind((any, 0)).ok()?;
    s.connect((to, 9)).ok()?;
    Some(s.local_addr().ok()?.ip()).filter(|a| !a.is_unspecified() && !a.is_loopback())
}

fn v4() -> Option<Ipv4Addr> {
    // An address for examples, RFC 5737: it is behind the default route. Without one, look at the networks that are connected.
    let far = towards(Ipv4Addr::new(192, 0, 2, 1).into());
    let near = || {
        let routes = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
        neighbours(&routes)
            .into_iter()
            .find_map(|a| towards(a.into()))
    };
    match far.or_else(near)? {
        IpAddr::V4(a) => Some(a),
        IpAddr::V6(_) => None,
    }
}

fn v6() -> bool {
    // RFC 3849.
    let example = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1);
    matches!(towards(example.into()), Some(IpAddr::V6(a)) if !a.is_unicast_link_local())
}

/// The first address of each network in the list of routes. Its numbers are those of the memory, so with the last byte in front.
fn neighbours(routes: &str) -> Vec<Ipv4Addr> {
    let network = |line: &str| {
        let words: Vec<&str> = line.split_ascii_whitespace().collect();
        let to = u32::from_str_radix(words.get(1)?, 16).ok()?;
        let gateway = u32::from_str_radix(words.get(2)?, 16).ok()?;
        (to != 0 && gateway == 0).then(|| Ipv4Addr::from(u32::from_be(to).wrapping_add(1)))
    };
    routes.lines().skip(1).filter_map(network).collect()
}

// ---- The role ----

/// After an error, longer each time.
const RETRY: Duration = Duration::from_secs(10);
const LONGEST: Duration = Duration::from_secs(300);
/// The page that says for how long somebody has control becomes old.
const MINUTES: Duration = Duration::from_secs(10);

/// Brings the display to what it should show.
struct Shown {
    display: Option<AnyDisplay>,
    size: (u16, u16),
    /// `None`: not known.
    on: Option<bool>,
    picture: Option<Mono>,
    /// `None`: nothing was tried.
    works: Option<bool>,
    next_try: Option<Instant>,
    pause: Duration,
}

impl Shown {
    fn new(display: Option<AnyDisplay>, size: (u16, u16)) -> Self {
        Shown {
            works: display.is_none().then_some(false),
            display,
            size,
            on: None,
            picture: None,
            next_try: None,
            pause: RETRY,
        }
    }

    fn work(&mut self, keeper: &Keeper, now: Instant) {
        if self.next_try.is_some_and(|t| now < t) {
            return;
        }
        let Some(d) = &mut self.display else { return };
        let picture = keeper
            .is_on()
            .then(|| gluur_screen::draw(keeper, self.size.0, self.size.1, now));
        if self.on.is_some() && self.on == Some(picture.is_some()) && self.picture == picture {
            return;
        }
        let on = &mut self.on;
        let mut change = || -> io::Result<()> {
            // The first command shows whether something answers.
            if on.is_none() || picture.is_none() {
                d.power(false)?;
                *on = Some(false);
            }
            if let Some(p) = &picture {
                d.show(p)?;
                if *on != Some(true) {
                    d.power(true)?;
                    *on = Some(true);
                }
            }
            Ok(())
        };
        match change() {
            Ok(()) => {
                if self.works == Some(false) {
                    gluur_core::log!("screen: the display answers");
                }
                (self.works, self.next_try, self.pause) = (Some(true), None, RETRY);
                self.picture = picture;
            }
            Err(e) => {
                if self.works != Some(false) {
                    gluur_core::log!("screen: no display answers: {e}");
                }
                (self.on, self.picture, self.works) = (None, None, Some(false));
                self.next_try = Some(now + self.pause);
                self.pause = (2 * self.pause).min(LONGEST);
            }
        }
    }

    /// Somebody is there, so try at once.
    fn hurry(&mut self) {
        self.next_try = None;
        self.pause = RETRY;
    }

    fn end(&mut self) {
        if let Some(d) = &mut self.display {
            let _ = d.power(false);
        }
    }
}

struct Web {
    socket: UnixStream,
    inbox: Inbox<Seen>,
    first: bool,
    told: Option<bool>,
}

/// Runs until the starting process goes away. The time and the button do not depend on any other role.
pub fn run(control: &OwnedFd, parts: Parts, options: &Options) -> io::Result<()> {
    let port = options.listen.port();
    let mut keeper = Keeper::new(port, Instant::now()).with_minute(options.screen_minute);
    let mut shown = Shown::new(parts.display, parts.size);
    let mut button = parts.button;
    let mut web: Option<Web> = None;
    loop {
        let now = Instant::now();
        keeper.work(now);
        shown.work(&keeper, now);
        if let (Some(w), Some(works)) = (&mut web, shown.works)
            && w.told != Some(works)
        {
            w.told = Some(works);
            // Only a few bytes, so there is always room, and a closed link shows below.
            let _ = link::send(&mut w.socket, &Works(works));
        }

        let mut next = keeper.end();
        if keeper.is_on() {
            let soon = now + MINUTES;
            next = Some(next.map_or(soon, |t| t.min(soon)));
        }
        if let Some(t) = shown.next_try {
            next = Some(next.map_or(t, |n| n.min(t)));
        }
        let timeout = next.map(|t| {
            // A little later, so that the time is really over.
            let d = t.saturating_duration_since(Instant::now()) + Duration::from_millis(1);
            Timespec {
                tv_sec: d.as_secs() as i64,
                tv_nsec: d.subsec_nanos().into(),
            }
        });
        let mut fds = vec![PollFd::new(control, PollFlags::IN)];
        fds.extend(web.iter().map(|w| PollFd::new(&w.socket, PollFlags::IN)));
        let pressed = button.as_ref().map(|b| b.fd());
        fds.extend(pressed.iter().map(|b| PollFd::new(b, PollFlags::IN)));
        match poll(&mut fds, timeout.as_ref()) {
            Err(rustix::io::Errno::INTR) => continue,
            r => r?,
        };
        let ready: Vec<bool> = fds.iter().map(|f| !f.revents().is_empty()).collect();
        let now = Instant::now();
        if button.is_some()
            && ready.last() == Some(&true)
            && let Some(b) = &mut button
        {
            loop {
                match b.next() {
                    Ok(Some(true)) => {
                        shown.hurry();
                        keeper.press(now);
                    }
                    Ok(Some(false)) => {}
                    Ok(None) => break,
                    Err(e) => {
                        gluur_core::log!("screen: the button is gone: {e}");
                        button = None;
                        break;
                    }
                }
            }
        }
        if let Some(w) = &mut web
            && ready[1]
        {
            let mut gone = !matches!(w.inbox.fill(&mut w.socket), Ok(true));
            loop {
                match w.inbox.next() {
                    Ok(Some(seen)) => {
                        keeper.seen(seen, std::mem::take(&mut w.first), now);
                    }
                    Ok(None) => break,
                    Err(e) => {
                        gluur_core::log!("screen: refused a message from the web role: {e}");
                        gone = true;
                        break;
                    }
                }
            }
            if gone {
                web = None;
                keeper.alone();
            }
        }
        if ready[0] {
            match handoff::receive_in_role(control)? {
                None => {
                    shown.end();
                    return Ok(());
                }
                Some(ToRole::Screen(fd)) => {
                    web = Some(Web {
                        socket: fd.into(),
                        inbox: Inbox::default(),
                        first: true,
                        told: None,
                    });
                }
                Some(ToRole::Place(p)) => keeper.place(p, now),
                Some(_) => {}
            }
        }
    }
}

// ---- The test ----

/// Shows a frame and a large sign in each part of the memory that a small display may show, says how long that took, and tells of each
/// press of the button. Only a person can see what the display shows.
pub fn test(seconds: u64, options: &Options) -> io::Result<bool> {
    let wiring = options
        .screen
        .clone()
        .ok_or_else(|| io::Error::other("this board has no display, see --screen"))?;
    // Nothing here is about the video.
    let options = &Options {
        video: false,
        ..options.clone()
    };
    crate::start::folders(options)?;
    let mut displays = Vec::new();
    let first = wiring.panel.first_page;
    let rows = usize::from(wiring.panel.height.div_ceil(8));
    let others = wiring.panel.first_pages().step_by(rows);
    let all: Vec<u8> = [first]
        .into_iter()
        .chain(others.filter(|p| *p != first))
        .collect();
    for first_page in all.iter().copied() {
        let panel = Panel {
            first_page,
            ..wiring.panel
        };
        let one = Wiring {
            panel,
            ..wiring.clone()
        };
        displays.push((first_page, options.hardware().display(&one, options)?));
    }
    let button = wiring
        .button
        .as_ref()
        .map(|b| options.hardware().device_button(b, options));
    let mut button = match button {
        None => None,
        Some(Ok(b)) => Some(b),
        Some(Err(e)) => {
            say!("FAIL  the button: {e}");
            None
        }
    };
    let mut good = wiring.button.is_none() || button.is_some();
    // As in the server: the rights are gone before the first command.
    sandbox::begin()?;
    // The first time it looks for a faster way, and the filter does not allow that.
    processor_time();
    let layers = sandbox::Layers {
        filter: options.filter,
        ..sandbox::Layers::ALL
    };
    sandbox::enter(&sandbox::Place::new(Role::Screen, options), layers)?;
    let (w, h) = (wiring.panel.width, wiring.panel.height);
    let bus = wiring.bus.display();
    say!("info  {w}x{h} at 0x{:02x} on {bus}", wiring.address);
    for (i, (first, display)) in displays.iter_mut().enumerate() {
        let sign = format!("F{first}");
        let picture = gluur_screen::check(w, h, &sign);
        let shown = (|| {
            display.power(false)?;
            let before = (Instant::now(), processor_time());
            display.show(&picture)?;
            let took = (before.0.elapsed(), processor_time() - before.1);
            display.power(true)?;
            io::Result::Ok(took)
        })();
        match shown {
            Ok((time, processor)) => {
                say!(
                    "ok    clearing the memory and a whole picture took {time:.1?}, and {processor:.1?} of the processor"
                );
                say!(
                    "look  {} of {}, for {seconds} s: a frame around all pixels, and in it {sign} in large letters. Is it complete, upright and not mirrored?",
                    i + 1,
                    all.len()
                );
            }
            Err(e) => {
                say!("FAIL  the display does not answer: {e}");
                return Ok(false);
            }
        }
        good &= listen(&mut button, Duration::from_secs(seconds));
        display.show(&Mono::new(w, h))?;
        display.power(false)?;
    }
    say!("look  the display is off. If F{first} was right, everything is.");
    for other in &all[1..] {
        say!(
            "look  if F{other} was complete, and F{first} was dark: use --screen-first-page {other}"
        );
    }
    say!(
        "look  if it was upside down: try this again with the other value of --screen-upside-down"
    );
    Ok(good)
}

fn processor_time() -> Duration {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime);
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

/// Says what the button does for so long.
fn listen(button: &mut Option<Box<dyn DeviceButton>>, time: Duration) -> bool {
    let end = Instant::now() + time;
    let Some(b) = button else {
        std::thread::sleep(time);
        return true;
    };
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        let timeout = Timespec {
            tv_sec: left.as_secs() as i64,
            tv_nsec: left.subsec_nanos().into(),
        };
        let fd = b.fd();
        let _ = poll(&mut [PollFd::new(&fd, PollFlags::IN)], Some(&timeout));
        loop {
            match b.next() {
                Ok(Some(true)) => say!("ok    the button is pressed"),
                Ok(Some(false)) => say!("ok    the button is released"),
                Ok(None) => break,
                Err(e) => {
                    say!("FAIL  the button: {e}");
                    return false;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn networks_are_read_from_the_routes() {
        let routes = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
            eth0\t00000000\t010200C0\t0003\t0\t0\t0\t00000000\t0\t0\t0\n\
            eth0\t000200C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\n\
            x\n";
        assert_eq!(neighbours(routes), [Ipv4Addr::new(192, 0, 2, 1)]);
        assert!(neighbours("").is_empty());
    }

    #[test]
    fn a_fixed_address_is_the_one_that_is_shown() {
        let p = place("127.0.0.1".parse().unwrap(), "gluur.local".into());
        assert_eq!(p.address, Some(Ipv4Addr::LOCALHOST));
        assert_eq!((p.v6, &*p.name), (false, "gluur.local"));
        let p = place("::1".parse().unwrap(), String::new());
        assert_eq!((p.address, p.v6), (None, true));
    }

    #[test]
    fn only_a_name_that_the_system_announces_is_shown() {
        let dir = std::env::temp_dir().join(format!("gluur-name-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("name");
        let at = "127.0.0.1:443".parse().unwrap();
        // Not the host name of this computer.
        assert_eq!(Finder::new(at, None).look().unwrap().name, "");
        let mut f = Finder::new(at, Some(file.clone()));
        let mut name = || {
            f.forget();
            f.look().unwrap().name
        };
        assert_eq!(name(), "");
        for good in ["gluur.local", "gluur-2.local", "kvm-1.example.org"] {
            std::fs::write(&file, format!("{good}\n")).unwrap();
            assert_eq!(name(), good);
        }
        let long = "x".repeat(Place::NAME_MAX + 1);
        for bad in [
            "", "\n", "a b", "a\nb", "-a.local", "a-.local", "a..local", ".local", "a.local.", "é",
            &long,
        ] {
            std::fs::write(&file, bad).unwrap();
            assert_eq!(name(), "", "{bad:?}");
        }
        std::fs::remove_file(&file).unwrap();
        // Neither a folder nor a pipe can stop us.
        std::fs::create_dir(&file).unwrap();
        assert_eq!(name(), "");
        std::fs::remove_dir(&file).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&file).status();
        assert!(made.unwrap().success());
        assert_eq!(name(), "");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Works, breaks, and works again.
    #[test]
    fn a_broken_display_is_tried_again_later_and_after_a_press() {
        use std::sync::{Arc, Mutex};
        use tiny_screen::Memory;
        #[derive(Clone, Default)]
        struct Shared(Arc<Mutex<(Memory, bool)>>);
        impl Shared {
            fn all(&self, f: impl FnOnce(&mut Memory) -> io::Result<()>) -> io::Result<()> {
                let mut s = self.0.lock().unwrap();
                if s.1 {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                f(&mut s.0)
            }
        }
        impl Display for Shared {
            type Picture = Mono;
            fn show(&mut self, p: &Mono) -> io::Result<()> {
                self.all(|m| m.show(p))
            }
            fn power(&mut self, on: bool) -> io::Result<()> {
                self.all(|m| m.power(on))
            }
            fn contrast(&mut self, level: u8) -> io::Result<()> {
                self.all(|m| m.contrast(level))
            }
        }
        let glass = Shared::default();
        let t = Instant::now();
        let mut keeper = Keeper::new(443, t);
        let mut s = Shown::new(Some(Box::new(glass.clone())), (64, 32));
        assert_eq!(s.works, None);
        s.work(&keeper, t);
        assert_eq!(s.works, Some(true));
        assert!(glass.0.lock().unwrap().0.on);
        // Nothing new, so nothing is sent.
        s.work(&keeper, t);
        assert_eq!(glass.0.lock().unwrap().0.shown, 1);
        glass.0.lock().unwrap().1 = true;
        keeper.press(t);
        s.work(&keeper, t);
        assert_eq!((s.works, s.next_try), (Some(false), Some(t + RETRY)));
        glass.0.lock().unwrap().1 = false;
        s.work(&keeper, t + RETRY / 2);
        assert_eq!(s.works, Some(false));
        s.hurry();
        s.work(&keeper, t + RETRY / 2);
        assert_eq!(s.works, Some(true));
        let last = |g: &Shared| g.0.lock().unwrap().0.picture.clone();
        assert_eq!(last(&glass), Some(gluur_screen::draw(&keeper, 64, 32, t)));
        // Dark, and dark at the end too.
        keeper.work(t + Duration::from_secs(600));
        s.work(&keeper, t + Duration::from_secs(600));
        assert!(!glass.0.lock().unwrap().0.on);
        s.end();
        assert_eq!(Shown::new(None, (64, 32)).works, Some(false));
    }
}
