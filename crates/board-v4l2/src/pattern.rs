//! Pictures that we make ourselves, to try the encoder, the network and the browser on a board without a video input.

use std::io;
use std::time::{Duration, Instant};

use gluur_core::board::VideoSource;
use gluur_core::video::{Picture, Rate, Signal};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::encoder::{Encoder, Raw};
use crate::node::{Code, Format};
use crate::picture::Yuv;

pub const WIDTH: usize = 1920;
pub const HEIGHT: usize = 1080;
const BOX: usize = 160;
/// White, yellow, cyan, green, magenta, red, blue and black, three quarters bright, in BT.709 with the range of a video.
const BARS: [[u8; 3]; 8] = [
    [180, 128, 128],
    [168, 44, 136],
    [145, 147, 44],
    [133, 63, 52],
    [63, 193, 204],
    [51, 109, 212],
    [28, 212, 120],
    [16, 128, 128],
];

pub fn format() -> Format {
    Format {
        code: Code::YU12,
        width: WIDTH as u32,
        height: HEIGHT as u32,
        // BT.709, limited range.
        colours: [3, 2, 2, 1],
        ..Format::default()
    }
}

/// Bars above, something like small letters below, and a white box that moves over both.
pub struct Screen {
    empty: Yuv,
    pub now: Yuv,
}

impl Screen {
    pub fn new() -> Self {
        let mut p = Yuv::new(WIDTH, HEIGHT);
        let (light, colours) = p.data.split_at_mut(WIDTH * HEIGHT);
        for (i, v) in light.iter_mut().enumerate() {
            let (x, line) = (i % WIDTH, i / WIDTH);
            let letter = (x / 2 * 7 + line / 2 * 13 + x / 10 * (line / 20)) % 5 < 2;
            *v = match line {
                0..720 => BARS[x * 8 / WIDTH][0],
                _ if line % 20 < 14 && x % 10 < 8 && letter => 40,
                _ => 220,
            };
        }
        let size = colours.len() / 2;
        for (i, v) in colours.iter_mut().enumerate() {
            let (which, at) = (i / size, i % size);
            let (x, line) = (at % (WIDTH / 2), at / (WIDTH / 2));
            if line < 360 {
                *v = BARS[x * 16 / WIDTH][1 + which];
            }
        }
        Screen {
            now: p.clone(),
            empty: p,
        }
    }

    /// Where the box is in a picture.
    pub fn place(number: u64) -> (usize, usize) {
        let there_and_back =
            |n: usize, room: usize| (n % (2 * room)).min(2 * room - n % (2 * room));
        let n = number as usize % 1_000_000;
        (
            there_and_back(8 * n, WIDTH - BOX) & !1,
            there_and_back(4 * n, HEIGHT - BOX) & !1,
        )
    }

    fn lines(&mut self, (x, y): (usize, usize), fill: bool) {
        for line in y..y + BOX {
            let at = line * WIDTH + x;
            let to = &mut self.now.data[at..at + BOX];
            if fill {
                to.fill(235);
            } else {
                to.copy_from_slice(&self.empty.data[at..at + BOX]);
            }
        }
    }

    pub fn draw(&mut self, before: u64, number: u64) {
        self.lines(Self::place(before), false);
        self.lines(Self::place(number), true);
    }
}

pub struct Pattern {
    encoder: Box<dyn Encoder>,
    rate: Rate,
    screen: Screen,
    /// For the times of the pictures.
    zero: Instant,
    began: Instant,
    /// The number of the last picture since then.
    number: u64,
    runs: bool,
    wanted: bool,
}

impl Pattern {
    pub fn new(encoder: Box<dyn Encoder>, rate: Rate) -> Self {
        Pattern {
            encoder,
            rate,
            screen: Screen::new(),
            zero: Instant::now(),
            began: Instant::now(),
            number: 0,
            runs: false,
            wanted: true,
        }
    }

    fn try_next(&mut self, complete: bool, end: Instant) -> io::Result<Option<Picture>> {
        if !self.runs {
            self.encoder.start(&format(), self.rate)?;
            (self.runs, self.wanted) = (true, true);
        } else if complete && !self.wanted {
            self.encoder.complete()?;
            self.wanted = true;
        }
        let period = Duration::from_secs(1) / self.rate.fps.max(1);
        loop {
            while let Some(p) = self.encoder.take()? {
                if p.complete || !self.wanted {
                    self.wanted = false;
                    return Ok(Some(p));
                }
            }
            let since = self.began.elapsed();
            let number = (since.as_nanos() / period.as_nanos()) as u64;
            if number > self.number {
                self.screen.draw(self.number, number);
                self.number = number;
                let time = self.zero.elapsed().as_micros() as u64;
                self.encoder.encode(Raw::Ours(&self.screen.now), time)?;
                continue;
            }
            let next = self.began + period * u32::try_from(number + 1).unwrap_or(u32::MAX);
            let left = next.min(end).saturating_duration_since(Instant::now());
            if end <= Instant::now() {
                return Ok(None);
            }
            match self.encoder.fd() {
                None => std::thread::sleep(left),
                Some(fd) => {
                    let time = Timespec {
                        tv_sec: 0,
                        tv_nsec: left.subsec_nanos().into(),
                    };
                    let mut fds = [PollFd::from_borrowed_fd(fd, PollFlags::IN)];
                    match poll(&mut fds, Some(&time)) {
                        Ok(_) | Err(rustix::io::Errno::INTR) => {}
                        Err(e) => return Err(e.into()),
                    }
                    if fds[0].revents().contains(PollFlags::ERR) {
                        std::thread::sleep(left.min(Duration::from_millis(5)));
                    }
                }
            }
        }
    }
}

impl VideoSource for Pattern {
    fn signal(&mut self) -> Signal {
        Signal::Active {
            width: WIDTH as u16,
            height: HEIGHT as u16,
            fps: self.rate.fps as u16,
        }
    }

    fn next_picture(&mut self, complete: bool, timeout: Duration) -> io::Result<Option<Picture>> {
        let result = self.try_next(complete, Instant::now() + timeout);
        if result.is_err() {
            self.pause();
        }
        result
    }

    fn set_rate(&mut self, rate: Rate) {
        if rate != self.rate {
            self.pause();
            self.rate = rate;
            self.screen.draw(self.number, 0);
            (self.began, self.number) = (Instant::now(), 0);
        }
    }

    fn pause(&mut self) {
        self.encoder.stop();
        self.runs = false;
    }
}
