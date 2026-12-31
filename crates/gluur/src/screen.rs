//! The role of the tiny screen on the device, and `gluur test-screen`.
//!
//! Nothing waits for this role. A display that is missing, broken or hangs costs only this process.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gluur_core::board::{DeviceButton, Touch, TouchPanel};
use gluur_core::handoff::{self, ToRole};
use gluur_core::link::{self, Inbox};
use gluur_core::power::Press;
use gluur_core::screen::{FromScreen, Place, Seen, ToScreen, monotonic};
use gluur_screen::{Keeper, Light, Sheet, Touched};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use tiny_screen::{Canvas, Colors, Display, Mono, Panel, Turn};

use crate::Options;
use crate::sandbox::{self, Role};
use crate::vitals::Meter;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wiring {
    Tiny(Tiny),
    Colors(Glass),
}

impl Wiring {
    /// It has a button.
    pub fn has_button(&self) -> bool {
        matches!(self, Wiring::Tiny(t) if t.button.is_some())
    }

    /// Fingers can do something there.
    pub fn is_touched(&self) -> bool {
        matches!(self, Wiring::Colors(_))
    }
}

/// A touch screen with colours that the kernel drives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glass {
    pub upside_down: bool,
    /// Of the picture. A board that asks its kernel does not need it.
    pub size: (u16, u16),
}

/// How a monochrome display is connected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tiny {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picture {
    Mono(Mono),
    Colors(Colors),
}

impl Picture {
    fn turned(&self, turn: Turn) -> Self {
        match self {
            Picture::Mono(m) => Picture::Mono(m.turned(turn)),
            Picture::Colors(c) => Picture::Colors(c.turned(turn)),
        }
    }
}

pub enum AnyDisplay {
    Tiny(Box<dyn Display<Picture = Mono>>),
    Colors(Box<dyn Display<Picture = Colors>>),
}

impl Display for AnyDisplay {
    type Picture = Picture;

    fn show(&mut self, picture: &Picture) -> io::Result<()> {
        match (self, picture) {
            (AnyDisplay::Tiny(d), Picture::Mono(p)) => d.show(p),
            (AnyDisplay::Colors(d), Picture::Colors(p)) => d.show(p),
            _ => Err(io::Error::other("a picture for another display")),
        }
    }

    fn power(&mut self, on: bool) -> io::Result<()> {
        match self {
            AnyDisplay::Tiny(d) => d.power(on),
            AnyDisplay::Colors(d) => d.power(on),
        }
    }

    fn contrast(&mut self, level: u8) -> io::Result<()> {
        match self {
            AnyDisplay::Tiny(d) => d.contrast(level),
            AnyDisplay::Colors(d) => d.contrast(level),
        }
    }
}

/// Everything of this role that is open. A part that could not be opened is not there.
pub struct Parts {
    pub display: Option<AnyDisplay>,
    /// Of the picture.
    pub size: (u16, u16),
    pub button: Option<Box<dyn DeviceButton>>,
    pub fingers: Option<Fingers>,
    /// It is a touch screen with colours.
    pub colors: bool,
    pub meter: Option<Meter>,
}

/// A touch screen, and how a place on its glass becomes one in the picture.
pub struct Fingers {
    panel: Box<dyn TouchPanel>,
    glass: (i32, i32),
    turn: Turn,
    /// What an administrator turned on top of that, on a picture of this size.
    more: (Turn, (u16, u16)),
}

impl Fingers {
    fn next(&mut self) -> io::Result<Option<Touch>> {
        Ok(self.panel.next()?.map(|t| match t {
            Touch::At(x, y) => {
                let (x, y) = self.turn.point((x, y), self.glass);
                let (turn, (w, h)) = self.more;
                let (x, y) = turn.point((x, y), (w.into(), h.into()));
                Touch::At(x, y)
            }
            t => t,
        }))
    }
}

/// Opens both. The log says what is missing.
pub fn open(options: &Options) -> Option<Parts> {
    let wiring = options.screen.as_ref()?;
    let there = |what: &str, e: io::Error| gluur_core::log!("screen: no {what}: {e}");
    let hardware = options.hardware();
    let wiring = match wiring {
        Wiring::Tiny(t) => t,
        Wiring::Colors(g) => {
            let glass = hardware.glass(g, options);
            let glass = glass.map_err(|e| there("display", e)).ok();
            let fingers = glass.as_ref().and_then(|g| {
                let panel = hardware.touch(options);
                let panel = panel.map_err(|e| there("touch on the display", e)).ok()?;
                Some(Fingers {
                    panel,
                    glass: (g.glass.0.into(), g.glass.1.into()),
                    turn: g.turn,
                    more: (Turn::No, (0, 0)),
                })
            });
            let size = glass.as_ref().map_or(g.size, |g| match g.turn {
                Turn::Quarter | Turn::ThreeQuarters => (g.glass.1, g.glass.0),
                Turn::No | Turn::Half => g.glass,
            });
            return Some(Parts {
                display: glass.map(|g| g.display),
                size,
                button: None,
                fingers,
                colors: true,
                // A simulated board shows the same everywhere.
                meter: (!options.is_simulated()).then(Meter::open),
            });
        }
    };
    let display = hardware.display(wiring, options);
    let button = wiring
        .button
        .as_ref()
        .map(|b| hardware.device_button(b, options));
    Some(Parts {
        display: display.map_err(|e| there("display", e)).ok(),
        size: (wiring.panel.width, wiring.panel.height),
        button: button.and_then(|b| b.map_err(|e| there("button for the display", e)).ok()),
        fingers: None,
        colors: false,
        meter: None,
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
pub(crate) fn announced(file: &Path) -> io::Result<String> {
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
/// How often the device looks at its own temperature and so on, for the graphs. They go on while the screen is dark.
const MEASURE: Duration = Duration::from_secs(2);

/// Not as bright as it can be: at night it stands beside somebody. JetKVM and Luckfox begin with a quarter and a third.
// JetKVM's own software allows no more than this, because of the power that it takes.
const BRIGHT: u8 = 100;
const DIM: u8 = 32;

/// Decides what is there, for both kinds of screens.
enum Brain {
    Tiny(Keeper),
    Colors {
        touched: Box<Touched>,
        /// Drawing takes longer than to find out that nothing is new.
        last: Option<Box<(Sheet, Colors)>>,
    },
}

impl Brain {
    fn work(&mut self, now: Instant) -> Option<Press> {
        match self {
            Brain::Tiny(k) => {
                k.work(now);
                None
            }
            Brain::Colors { touched, .. } => touched.work(now),
        }
    }

    fn light(&self, now: Instant) -> Light {
        match self {
            Brain::Tiny(k) if k.is_on() => Light::Bright,
            Brain::Tiny(_) => Light::Off,
            Brain::Colors { touched, .. } => touched.light(now),
        }
    }

    fn picture(&mut self, (w, h): (u16, u16), now: Instant) -> Picture {
        match self {
            Brain::Tiny(k) => Picture::Mono(gluur_screen::draw(k, w, h, now)),
            Brain::Colors { touched, last } => {
                let sheet = touched.sheet(now);
                let picture = match last.take() {
                    Some(l)
                        if l.0 == sheet && (l.1.width(), l.1.height()) == (w.into(), h.into()) =>
                    {
                        l.1
                    }
                    _ => gluur_screen::show(&sheet, w, h),
                };
                *last = Some(Box::new((sheet, picture.clone())));
                Picture::Colors(picture)
            }
        }
    }

    /// When there is something to do without any news.
    fn next(&self, now: Instant) -> Option<Instant> {
        match self {
            Brain::Tiny(k) => {
                let minutes = k.is_on().then(|| now + MINUTES);
                [k.end(), minutes].into_iter().flatten().min()
            }
            Brain::Colors { touched, .. } => {
                let next = [touched.end(now), touched.next_picture(now)];
                next.into_iter().flatten().min()
            }
        }
    }

    fn place(&mut self, place: Place, now: Instant) {
        match self {
            Brain::Tiny(k) => k.place(place, now),
            Brain::Colors { touched, .. } => touched.place(place, now),
        }
    }

    fn alone(&mut self, now: Instant) {
        match self {
            Brain::Tiny(k) => k.alone(),
            Brain::Colors { touched, .. } => touched.alone(now),
        }
    }

    /// The picture has this size from now on.
    fn resized(&mut self, size: (u16, u16), now: Instant) {
        match self {
            Brain::Tiny(k) => k.show_now(now),
            Brain::Colors { touched, .. } => touched.resized(size, now),
        }
    }

    fn seen(&mut self, seen: Seen, first: bool, now: Instant) {
        match self {
            Brain::Tiny(k) => k.seen(seen, first, now),
            Brain::Colors { touched, .. } => touched.seen(seen, first, now),
        }
    }
}

/// Brings the display to what it should show.
struct Shown {
    display: Option<AnyDisplay>,
    /// Of the display.
    size: (u16, u16),
    /// How an administrator turned the picture on it.
    turn: Turn,
    /// `None`: not known.
    on: Option<bool>,
    picture: Option<Picture>,
    /// How bright it was made. Only a screen with colours has more than one level.
    light: Light,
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
            turn: Turn::No,
            on: None,
            picture: None,
            light: Light::Off,
            next_try: None,
            pause: RETRY,
        }
    }

    fn work(&mut self, brain: &mut Brain, now: Instant) {
        if self.next_try.is_some_and(|t| now < t) {
            return;
        }
        let Some(d) = &mut self.display else { return };
        let light = brain.light(now);
        let picture = (light != Light::Off).then(|| brain.picture(self.turn.size(self.size), now));
        let is = self.on == Some(picture.is_some());
        if is && self.light == light && self.picture == picture {
            return;
        }
        let turn = self.turn;
        let levels = matches!(d, AnyDisplay::Colors(_));
        let (on, shown, was) = (&mut self.on, &mut self.picture, &mut self.light);
        let mut change = || -> io::Result<()> {
            // The first command shows whether something answers.
            if on.is_none() || picture.is_none() {
                d.power(false)?;
                *on = Some(false);
            }
            if levels && light != Light::Off && *was != light {
                d.contrast(if light == Light::Dim { DIM } else { BRIGHT })?;
            }
            if let Some(p) = &picture {
                if shown.as_ref() != Some(p) {
                    match turn {
                        Turn::No => d.show(p)?,
                        t => d.show(&p.turned(t))?,
                    }
                }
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
                (self.picture, self.light) = (picture, light);
            }
            Err(e) => {
                if self.works != Some(false) {
                    gluur_core::log!("screen: no display answers: {e}");
                }
                (self.on, self.picture, self.works) = (None, None, Some(false));
                self.light = Light::Off;
                self.next_try = Some(now + self.pause);
                self.pause = (2 * self.pause).min(LONGEST);
            }
        }
    }

    fn turn(&mut self, turn: Turn) {
        // What is there now is another picture, also if both look the same.
        (self.turn, self.picture) = (turn, None);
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
    inbox: Inbox<ToScreen>,
    first: bool,
    told: Option<bool>,
    /// The room for a live picture that the web role knows.
    room: Option<(u16, u16)>,
}

/// Passes on what somebody at the touch screen wants. The web role decides whether that is allowed.
fn ask(web: &mut Option<Web>, press: Option<Press>) {
    if let (Some(w), Some(press)) = (web, press) {
        gluur_core::log!("screen: somebody at the device asks for a {press:?} press");
        let _ = link::send(
            &mut w.socket,
            &FromScreen::Press {
                press,
                at: monotonic(),
            },
        );
    }
}

/// Runs until the starting process goes away. The time and the button do not depend on any other role.
pub fn run(control: &OwnedFd, parts: Parts, options: &Options) -> io::Result<()> {
    let port = options.listen.port();
    let start = Instant::now();
    let keeper = Keeper::new(port, start).with_minute(options.screen_minute);
    let mut brain = if parts.colors {
        Brain::Colors {
            touched: Box::new(Touched::new(keeper, parts.size, start)),
            last: None,
        }
    } else {
        // Its button may be inside the case or be missing.
        Brain::Tiny(keeper.with_news())
    };
    let mut shown = Shown::new(parts.display, parts.size);
    let mut button = parts.button;
    let mut fingers = parts.fingers;
    let mut web: Option<Web> = None;
    let mut meter = parts.meter;
    let mut measure = start;
    loop {
        let now = Instant::now();
        if let (Some(m), Brain::Colors { touched, .. }) = (&mut meter, &mut brain)
            && now >= measure
        {
            touched.measured(m.read(now));
            measure = now + MEASURE;
        }
        let press = brain.work(now);
        ask(&mut web, press);
        shown.work(&mut brain, now);
        if let (Some(w), Some(works)) = (&mut web, shown.works)
            && w.told != Some(works)
        {
            w.told = Some(works);
            // Only a few bytes, so there is always room, and a closed link shows below.
            let _ = link::send(&mut w.socket, &FromScreen::Works(works));
        }

        if let (Some(w), Brain::Colors { touched, .. }) = (&mut web, &brain) {
            let room = touched.room(now).filter(|_| shown.works == Some(true));
            if w.room != room {
                w.room = room;
                let _ = link::send(&mut w.socket, &FromScreen::Small(room));
            }
        }

        // A display that does not answer needs no pictures before the next try.
        let next = match shown.next_try {
            Some(t) => Some(t),
            None => brain.next(now),
        };
        let next = match (&meter, next) {
            (None, n) => n,
            (Some(_), n) => Some(n.map_or(measure, |n| n.min(measure))),
        };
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
        let touched = fingers.as_ref().map(|f| f.panel.fd());
        fds.extend(touched.iter().map(|f| PollFd::new(f, PollFlags::IN)));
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
                        if let Brain::Tiny(k) = &mut brain {
                            k.press(now);
                        }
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
        // Before the time counts at the start of the next round, see `Touched::touch`.
        if fingers.is_some()
            && ready.last() == Some(&true)
            && let Some(f) = &mut fingers
        {
            loop {
                match f.next() {
                    Ok(Some(touch)) => {
                        shown.hurry();
                        if let Brain::Colors { touched, .. } = &mut brain {
                            let press = touched.touch(touch, now);
                            ask(&mut web, press);
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        gluur_core::log!("screen: the touch screen is gone: {e}");
                        // No finger may hold a key for ever.
                        if let Brain::Colors { touched, .. } = &mut brain {
                            touched.touch(Touch::Lost, now);
                        }
                        fingers = None;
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
                    Ok(Some(ToScreen::Seen(seen))) => {
                        brain.seen(seen, std::mem::take(&mut w.first), now);
                    }
                    Ok(Some(ToScreen::Facts(facts))) => {
                        if let Brain::Colors { touched, .. } = &mut brain {
                            touched.facts(facts);
                        }
                    }
                    Ok(Some(ToScreen::Small(small))) => {
                        if let Brain::Colors { touched, .. } = &mut brain {
                            touched.live(small);
                        }
                    }
                    Ok(Some(ToScreen::Main(main))) => match &mut brain {
                        Brain::Tiny(k) => k.main(main, now),
                        Brain::Colors { touched, .. } => touched.main(main, now),
                    },
                    Ok(Some(ToScreen::Turn(n))) => {
                        let turn = Turn::clockwise(n);
                        if turn != shown.turn {
                            shown.turn(turn);
                            if let Some(f) = &mut fingers {
                                f.more = (turn, shown.size);
                            }
                            brain.resized(turn.size(shown.size), now);
                        }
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
                brain.alone(now);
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
                        room: None,
                    });
                }
                Some(ToRole::Place(p)) => brain.place(p, now),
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
    let wiring = match wiring {
        Wiring::Tiny(t) => t,
        Wiring::Colors(_) => return test_colors(seconds, options),
    };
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
        let one = Tiny {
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
        let picture = Picture::Mono(gluur_screen::check(w, h, &sign));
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
        display.show(&Picture::Mono(Mono::new(w, h)))?;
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

/// The same for a touch screen with colours. It shows where the finger is, so a person can see whether that is right.
fn test_colors(seconds: u64, options: &Options) -> io::Result<bool> {
    let options = &Options {
        video: false,
        ..options.clone()
    };
    crate::start::folders(options)?;
    let parts = open(options).ok_or_else(|| io::Error::other("no display"))?;
    let Some(mut display) = parts.display else {
        say!("FAIL  the display cannot be opened");
        return Ok(false);
    };
    let mut fingers = parts.fingers;
    sandbox::begin()?;
    processor_time();
    let layers = sandbox::Layers {
        filter: options.filter,
        ..sandbox::Layers::ALL
    };
    sandbox::enter(&sandbox::Place::new(Role::Screen, options), layers)?;
    let (w, h) = parts.size;
    say!("info  {w}x{h}, with colours");
    let page = gluur_screen::sample(w, h);
    let before = (Instant::now(), processor_time());
    let shown = display
        .show(&Picture::Colors(page.clone()))
        .and_then(|()| display.contrast(BRIGHT))
        .and_then(|()| display.power(true));
    if let Err(e) = shown {
        say!("FAIL  the display does not take a picture: {e}");
        return Ok(false);
    }
    let (time, processor) = (before.0.elapsed(), processor_time() - before.1);
    say!("ok    a whole picture took {time:.1?}, and {processor:.1?} of the processor");
    say!(
        "look  for {seconds} s: a white frame around all pixels, a dark ground, and red, green and blue with their names. Is it complete, upright and not mirrored?"
    );
    say!("look  touch the screen: a white point must be under your finger");
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut touches = 0;
    while let Some(f) = &mut fingers {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let timeout = Timespec {
            tv_sec: left.as_secs() as i64,
            tv_nsec: left.subsec_nanos().into(),
        };
        let _ = poll(
            &mut [PollFd::new(&f.panel.fd(), PollFlags::IN)],
            Some(&timeout),
        );
        let mut last = None;
        while let Some(t) = f.next()? {
            if let Touch::At(x, y) = t {
                last = Some((x, y));
            } else {
                touches += 1;
            }
        }
        if let Some((x, y)) = last {
            say!("ok    a finger at {x}, {y}");
            let mut p = page.clone();
            let white = tiny_screen::Rgb(255, 255, 255);
            tiny_screen::smooth::disc(&mut p, x as f32, y as f32, 12., white);
            display.show(&Picture::Colors(p))?;
        }
    }
    if fingers.is_none() {
        std::thread::sleep(end.saturating_duration_since(Instant::now()));
    }
    // What the moving eyes cost: a picture of them, drawn and sent again and again.
    let now = Instant::now();
    let mut touched = Touched::new(Keeper::new(443, now), (w, h), now);
    let place = Place {
        name: "gluur.local".into(),
        address: Some(Ipv4Addr::new(192, 0, 2, 34)),
        v6: false,
    };
    touched.place(place, now);
    let before = (Instant::now(), processor_time());
    for i in 0..20 {
        // A blink.
        let at = now + Duration::from_millis(4700 + 15 * i);
        let mut scene = touched.scene(at);
        if let gluur_screen::Scene::Main { face, .. } = &mut scene {
            (face.mood, face.lids) = (gluur_screen::Mood::Awake, (i % 9) as u8);
        }
        display.show(&Picture::Colors(gluur_screen::paint(&scene, w, h)))?;
    }
    let (time, processor) = (before.0.elapsed() / 20, (processor_time() - before.1) / 20);
    say!(
        "ok    a picture of the moving eyes took {time:.1?}, and {processor:.1?} of the processor"
    );
    display.show(&Picture::Colors(Colors::new(w, h)))?;
    display.power(false)?;
    if touches == 0 {
        say!("FAIL  no finger was noticed");
    }
    say!("look  the display is dark now");
    Ok(touches > 0)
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
        let mut keeper = Brain::Tiny(Keeper::new(443, t));
        let display = AnyDisplay::Tiny(Box::new(glass.clone()));
        let mut s = Shown::new(Some(display), (64, 32));
        assert_eq!(s.works, None);
        s.work(&mut keeper, t);
        assert_eq!(s.works, Some(true));
        assert!(glass.0.lock().unwrap().0.on);
        // Nothing new, so nothing is sent.
        s.work(&mut keeper, t);
        assert_eq!(glass.0.lock().unwrap().0.shown, 1);
        glass.0.lock().unwrap().1 = true;
        let Brain::Tiny(k) = &mut keeper else {
            unreachable!()
        };
        k.press(t);
        s.work(&mut keeper, t);
        assert_eq!((s.works, s.next_try), (Some(false), Some(t + RETRY)));
        glass.0.lock().unwrap().1 = false;
        s.work(&mut keeper, t + RETRY / 2);
        assert_eq!(s.works, Some(false));
        s.hurry();
        s.work(&mut keeper, t + RETRY / 2);
        assert_eq!(s.works, Some(true));
        let last = |g: &Shared| g.0.lock().unwrap().0.picture.clone();
        assert_eq!(
            last(&glass).map(Picture::Mono),
            Some(keeper.picture((64, 32), t))
        );
        // Dark, and dark at the end too.
        keeper.work(t + Duration::from_secs(600));
        s.work(&mut keeper, t + Duration::from_secs(600));
        assert!(!glass.0.lock().unwrap().0.on);
        s.end();
        assert_eq!(Shown::new(None, (64, 32)).works, Some(false));
    }
}
