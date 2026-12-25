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
use gluur_core::video::{Picture, Signal};
use gluur_core::wire::Fields;

use crate::drive;
use crate::input::open_computer;
use crate::mit::h264::H264Encoder;
use crate::screen::{HEIGHT, Screen, WIDTH};

const FPS: u16 = 30;
/// Bytes that each picture gets on top when the screen is busy: together about 2.5 Mbit/s.
const BUSY: usize = 10_000;

/// Puts data that means nothing in front of the picture itself. H.264, 7.3.2.3 and D.1.6: "user data unregistered".
fn pad(data: &mut Vec<u8>) {
    let starts = data.windows(4).rposition(|w| w == [0, 0, 0, 1]);
    let mut extra = vec![0, 0, 0, 1, 6, 5];
    extra.extend(std::iter::repeat_n(0xff, BUSY / 255));
    extra.push(0);
    extra.extend(std::iter::repeat_n(0x55, BUSY / 255 * 255));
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
    /// Pictures from one complete picture to the next, and since the last one.
    every: u32,
    since: u32,
    /// A file that a test can write, see `screen_file`. The role may not open it later.
    kind: File,
    /// Whether the simulated computer is on.
    computer: File,
    on: bool,
}

impl SimVideo {
    pub(crate) fn new(socket: &Path, kind: &Path, computer: &Path, every: u32) -> io::Result<Self> {
        match std::fs::remove_file(socket) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let input = UnixDatagram::bind(socket)?;
        input.set_nonblocking(true)?;
        // The input role may be another user.
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o666))?;
        let kind = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(kind)?;
        Ok(SimVideo {
            start: Instant::now(),
            tick: 0,
            screen: Screen::new(),
            encoder: H264Encoder::new(WIDTH, HEIGHT, u32::from(FPS)),
            input,
            every,
            since: 0,
            kind,
            computer: open_computer(computer)?,
            on: true,
        })
    }
}

impl VideoSource for SimVideo {
    fn signal(&mut self) -> Signal {
        let mut state = [0; 3];
        let read = self.computer.read_at(&mut state, 0);
        let on = !(read.is_ok() && state == *b"off");
        if on && !self.on {
            let disk = std::mem::take(&mut self.screen.disk);
            self.screen = Screen::new();
            self.screen.disk = disk;
        }
        self.on = on;
        if !on {
            return Signal::None;
        }
        Signal::Active {
            width: WIDTH as u16,
            height: HEIGHT as u16,
            fps: FPS,
        }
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
        let period = Duration::from_secs(1) / u32::from(FPS);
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
        if kind == b"stuck" || !self.on {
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
        let complete = complete || self.since >= self.every;
        let (mut data, complete) = self.encoder.encode(self.screen.draw(time), complete);
        if complete {
            self.since = 0;
        }
        if kind == b"busy" {
            pad(&mut data);
        }
        Ok(Some(Picture {
            complete,
            time: time.as_micros() as u64,
            data,
        }))
    }
}
