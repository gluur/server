use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::time::{Duration, Instant};

use gluur_core::board::VideoSource;
use gluur_core::input::ToInput;
use gluur_core::link::Message;
use gluur_core::video::{Picture, Signal};
use gluur_core::wire::Fields;

use crate::mit::h264::H264Encoder;
use crate::screen::{HEIGHT, Screen, WIDTH};

const FPS: u16 = 30;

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
}

impl SimVideo {
    pub(crate) fn new(socket: &Path, every: u32) -> io::Result<Self> {
        match std::fs::remove_file(socket) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let input = UnixDatagram::bind(socket)?;
        input.set_nonblocking(true)?;
        // The input role may be another user.
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o666))?;
        Ok(SimVideo {
            start: Instant::now(),
            tick: 0,
            screen: Screen::new(),
            encoder: H264Encoder::new(WIDTH, HEIGHT, u32::from(FPS)),
            input,
            every,
            since: 0,
        })
    }
}

impl VideoSource for SimVideo {
    fn signal(&mut self) -> Signal {
        Signal::Active {
            width: WIDTH as u16,
            height: HEIGHT as u16,
            fps: FPS,
        }
    }

    fn next_picture(&mut self, complete: bool, timeout: Duration) -> io::Result<Option<Picture>> {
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

        let mut buf = [0; 32];
        while let Ok(n) = self.input.recv(&mut buf) {
            if let Ok(event) = ToInput::read(&mut Fields(&buf[..n])) {
                self.screen.input(&event);
            }
        }
        let time = self.start.elapsed();
        self.since += 1;
        let complete = complete || self.since >= self.every;
        let (data, complete) = self.encoder.encode(self.screen.draw(time), complete);
        if complete {
            self.since = 0;
        }
        Ok(Some(Picture {
            complete,
            time: time.as_micros() as u64,
            data,
        }))
    }
}
