use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::time::{Duration, Instant};

use gluur_core::board::VideoSource;
use gluur_core::input::ToInput;
use gluur_core::link::Message;
use gluur_core::sizes::{COMMON, Next, Pace, Search, Seen, Size};
use gluur_core::video::{Colours, Mode, Picture, Rate, Signal, Small, Why};
use gluur_core::wire::Fields;

use crate::drive;
use crate::exact::h264::H264Encoder;
use crate::input::open_computer;
use crate::screen::Screen;

/// Pictures per second that the simulated computer sends.
const SENT: u32 = 60;
/// What the simulated computer uses if nobody says anything else.
const USUAL: Size = Size::new(1280, 720);
/// Nothing breaks when this starts again often.
const PACE: Pace = Pace {
    patience: Duration::from_millis(200),
    steady: Duration::from_millis(300),
    quiet: Duration::from_millis(1000),
    rest: Duration::from_secs(5),
};

/// Puts data that means nothing in front of the picture itself. H.264, 7.3.2.3 and D.1.6: "user data unregistered".
fn pad(data: &mut Vec<u8>, bytes: usize) {
    let starts = data.windows(4).rposition(|w| w == [0, 0, 0, 1]);
    let mut extra = vec![0, 0, 0, 1, 6, 5];
    extra.extend(std::iter::repeat_n(0xff, bytes / 255));
    extra.push(0);
    extra.extend(std::iter::repeat_n(0x55, bytes / 255 * 255));
    extra.push(0x80);
    let at = starts.unwrap_or(0);
    data.splice(at..at, extra);
}

/// Draws and encodes the simulated screen.
pub struct SimVideo {
    start: Instant,
    /// Pictures since `start`, also those that nobody asked for.
    tick: u64,
    screen: Screen,
    encoder: H264Encoder,
    input: UnixDatagram,
    rate: Rate,
    /// Pictures since the last complete one.
    since: u32,
    /// A file that a test can write, see `screen_file`. The role may not open it later.
    kind: File,
    /// Whether the simulated computer is on.
    computer: File,
    on: bool,
    /// Its size, see `size_file`.
    size: File,
    search: Search,
    /// The computer had another size for a while. The real capture does not go on by itself then.
    broken: bool,
    room: Option<(u16, u16)>,
    small: Option<Small>,
}

impl SimVideo {
    pub(crate) fn new(
        socket: &Path,
        kind: &Path,
        computer: &Path,
        size: &Path,
        rate: Rate,
        start: Option<Next>,
    ) -> io::Result<Self> {
        match std::fs::remove_file(socket) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let input = UnixDatagram::bind(socket)?;
        input.set_nonblocking(true)?;
        // The input role may be another user.
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o666))?;
        let open = |f| {
            OpenOptions::new()
                .read(true)
                .append(true)
                .create(true)
                .open(f)
        };
        let (kind, size) = (open(kind)?, open(size)?);
        let start = start.unwrap_or(USUAL.into());
        let Size { width, height } = start.size;
        Ok(SimVideo {
            start: Instant::now(),
            tick: 0,
            screen: Screen::new(start.size),
            encoder: H264Encoder::new(width.into(), height.into(), rate.fps),
            input,
            rate,
            since: 0,
            kind,
            computer: open_computer(computer)?,
            on: true,
            size,
            search: Search::new(COMMON.into(), start, PACE),
            broken: false,
            room: None,
            small: None,
        })
    }
}

impl SimVideo {
    fn period(&self) -> Duration {
        Duration::from_secs(1) / self.rate.fps.min(SENT)
    }

    /// What the computer uses, and what the receiver says about that.
    fn sizes(&self) -> (Size, Option<Size>) {
        let mut text = [0; 32];
        let n = self.size.read_at(&mut text, 0).unwrap_or(0);
        let text = String::from_utf8_lossy(&text[..n]).into_owned();
        let mut sizes = text.split_whitespace().map(str::parse);
        let mut next = || sizes.next().and_then(Result::ok);
        (next().unwrap_or(USUAL), next())
    }

    /// The pictures per second, if the file has a third word for them and they are too many.
    fn too_fast(&self) -> Option<u16> {
        let mut text = [0; 32];
        let n = self.size.read_at(&mut text, 0).unwrap_or(0);
        let text = String::from_utf8_lossy(&text[..n]).into_owned();
        let fps = text.split_whitespace().nth(2)?.parse().ok()?;
        (fps > 60).then_some(fps)
    }

    fn fits(&mut self) -> bool {
        self.broken |= self.sizes().0 != self.search.size();
        !self.broken
    }
}

impl VideoSource for SimVideo {
    fn set_rate(&mut self, rate: Rate) {
        if rate != self.rate {
            self.rate = rate;
            // A new encoder begins with a complete picture.
            let Size { width, height } = self.search.size();
            self.encoder = H264Encoder::new(width.into(), height.into(), rate.fps);
            self.tick = (self.start.elapsed().as_nanos() / self.period().as_nanos()) as u64;
        }
    }

    fn want_small(&mut self, room: Option<(u16, u16)>) {
        (self.room, self.small) = (room, None);
    }

    fn small(&mut self) -> Option<Small> {
        self.small.take()
    }

    fn signal(&mut self) -> Signal {
        let mut state = [0; 3];
        let read = self.computer.read_at(&mut state, 0);
        let on = !(read.is_ok() && state == *b"off");
        if on && !self.on {
            let disk = std::mem::take(&mut self.screen.disk);
            self.screen = Screen::new(self.search.size());
            self.screen.disk = disk;
        }
        self.on = on;
        if !on {
            return Signal::None;
        }
        if !self.fits() {
            let unusable = self.search.unusable();
            return unusable.map_or(Signal::Unknown, |s| Signal::Unusable(s.into()));
        }
        // More pictures per second than any board takes.
        if let Some(fps) = self.too_fast() {
            return Signal::Unusable(Mode {
                why: Why::Rate,
                size: Some(self.search.size()),
                fps,
            });
        }
        let Size { width, height } = self.search.size();
        Signal::Active {
            width,
            height,
            fps: self.rate.fps.min(SENT) as u16,
        }
    }

    fn start_again(&mut self) -> Option<Next> {
        let starts = self.signal() != Signal::None;
        let seen = Seen {
            starts,
            pictures: starts && self.fits(),
            told: self.sizes().1,
        };
        self.search.look(seen, true, Instant::now())
    }

    fn next_picture(&mut self, complete: bool, timeout: Duration) -> io::Result<Option<Picture>> {
        let hangs = || {
            let mut kind = [0; 5];
            self.kind.read_at(&mut kind, 0).is_ok() && kind == *b"hangs"
        };
        gluur_core::busy::during(|| {
            while hangs() {
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let period = self.period();
        let now = (self.start.elapsed().as_nanos() / period.as_nanos()) as u64;
        self.tick = now.max(self.tick + 1);
        let due = self.start + period * u32::try_from(self.tick).unwrap_or(u32::MAX);
        let wait = due.saturating_duration_since(Instant::now());
        if wait > timeout {
            std::thread::sleep(timeout);
            self.tick -= 1;
            return Ok(None);
        }
        std::thread::sleep(wait);

        let mut kind = [0; 5];
        let length = self.kind.read_at(&mut kind, 0)?;
        let kind = &kind[..length];
        if kind == b"stuck" || !self.on || !self.fits() || self.too_fast().is_some() {
            return Ok(None);
        }
        let mut buf = [0; 128];
        while let Ok(n) = self.input.recv(&mut buf) {
            if let Some(text) = drive::text(&buf[..n]) {
                self.screen.disk = text;
            } else if let Ok(event) = ToInput::read(&mut Fields(&buf[..n])) {
                self.screen.input(&event);
            }
        }
        let time = self.start.elapsed();
        self.since += 1;
        let complete = complete || self.since >= self.rate.group;
        let picture = self.screen.draw(time);
        if let Some(room) = self.room {
            let colours = Colours {
                new: true,
                full: false,
            };
            let (w, h) = (picture.width, picture.height);
            self.small = Small::make((w, h), room, colours, |x, y| {
                let c = y / 2 * (w / 2) + x / 2;
                [picture.y[y * w + x], picture.u[c], picture.v[c]]
            });
        }
        let (mut data, complete) = self.encoder.encode(picture, complete);
        if complete {
            self.since = 0;
        }
        if kind == b"busy" {
            // Together four fifths of what the encoder may use, for example 2.4 Mbit/s of 3.
            pad(&mut data, (self.rate.kbps * 100 / self.rate.fps) as usize);
        }
        Ok(Some(Picture {
            complete,
            time: time.as_micros() as u64,
            data,
        }))
    }
}
