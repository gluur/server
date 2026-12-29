//! Video between the video role and the web role.

use crate::link::Message;
use crate::sizes::Size;
use crate::wire::{Bad, Fields};

/// The largest encoded picture we accept.
pub const MAX_PICTURE: usize = 4 * 1024 * 1024;
const MAX_SIDE: u16 = 8192;
const MAX_FPS: u16 = 240;

/// What the person chose for the video. It is the same for everybody who watches, because each picture is encoded once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Quality {
    /// Few pictures and few bits.
    Slow,
    #[default]
    Sharp,
    /// As many pictures as possible, each with as many bits as with `Sharp`.
    Smooth,
}

/// What the encoder has to make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    /// Pictures per second, if the computer sends that many.
    pub fps: u32,
    pub kbps: u32,
    /// Pictures from one complete picture to the next.
    pub group: u32,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Slow, Quality::Sharp, Quality::Smooth];

    pub fn name(self) -> &'static str {
        match self {
            Quality::Slow => "slow",
            Quality::Sharp => "sharp",
            Quality::Smooth => "smooth",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|q| q.name() == name)
    }

    pub fn rate(self) -> Rate {
        match self {
            // A complete picture may have 170 kB. Every two seconds these would need most of the bits, so they come every twelve; who
            // needs one asks for it. The bits must not all go to the other pictures then: see notes/slow-networks.md.
            Quality::Slow => Rate {
                fps: 10,
                kbps: 500,
                group: 120,
            },
            Quality::Sharp => Rate::new(30, 3000),
            Quality::Smooth => Rate::new(60, 6000),
        }
    }
}

impl Rate {
    /// With a complete picture every two seconds, so that a stream recovers even if nobody asks.
    pub fn new(fps: u32, kbps: u32) -> Self {
        Rate {
            fps,
            kbps,
            group: 2 * fps,
        }
    }
}

/// From the web role to the video role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToVideo {
    /// Somebody watches: send pictures, beginning with a complete one.
    Start,
    /// Nobody watches any more.
    Stop,
    /// The next picture must be complete in itself.
    Keyframe,
    /// Only a choice and no numbers, so that the web role cannot ask for something that the hardware does not take.
    Quality(Quality),
    /// The screen on the device wants small pictures that fit into this, also if nobody watches. `None`: no more.
    Small(Option<(u16, u16)>),
}

impl Message for ToVideo {
    const MAX: usize = 5;

    fn write(&self, out: &mut Vec<u8>) {
        if let ToVideo::Small(Some((width, height))) = self {
            out.push(7);
            out.extend(width.to_le_bytes());
            out.extend(height.to_le_bytes());
            return;
        }
        out.push(match self {
            ToVideo::Start => 1,
            ToVideo::Stop => 2,
            ToVideo::Keyframe => 3,
            ToVideo::Quality(Quality::Slow) => 4,
            ToVideo::Quality(Quality::Sharp) => 5,
            ToVideo::Quality(Quality::Smooth) => 6,
            ToVideo::Small(_) => 8,
        });
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        Ok(match f.u8()? {
            1 => ToVideo::Start,
            2 => ToVideo::Stop,
            3 => ToVideo::Keyframe,
            4 => ToVideo::Quality(Quality::Slow),
            5 => ToVideo::Quality(Quality::Sharp),
            6 => ToVideo::Quality(Quality::Smooth),
            7 => {
                let room = (f.u16()?, f.u16()?);
                if !Small::may_be(room) {
                    return Err(Bad::Value("small picture"));
                }
                ToVideo::Small(Some(room))
            }
            8 => ToVideo::Small(None),
            k => return Err(Bad::Kind(k)),
        })
    }
}

/// What the video input sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Signal {
    /// Not measured yet.
    #[default]
    Unknown,
    /// No computer is connected, or it is off.
    None,
    Active {
        width: u16,
        height: u16,
        fps: u16,
    },
    /// The computer sends something that the board cannot capture.
    Unusable(Mode),
}

/// What is wrong with a signal that the board cannot capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Nobody knows, or something else than the other two, such as half pictures.
    Signal,
    Size,
    /// The size would work, but not with so many pictures per second.
    Rate,
}

/// What the computer sends, as far as the board knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    pub why: Why,
    pub size: Option<Size>,
    /// Pictures per second, or 0.
    pub fps: u16,
}

impl From<Option<Size>> for Mode {
    /// A size that does not work, or nobody knows what it is.
    fn from(size: Option<Size>) -> Self {
        let why = if size.is_some() {
            Why::Size
        } else {
            Why::Signal
        };
        Mode { why, size, fps: 0 }
    }
}

/// One picture: an H.264 access unit with start codes. A complete picture carries its parameter sets.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub complete: bool,
    /// Microseconds since some moment that stays the same while the role runs.
    pub time: u64,
    pub data: Vec<u8>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Picture")
            .field("complete", &self.complete)
            .field("time", &self.time)
            .field("len", &self.data.len())
            .finish()
    }
}

/// A small copy of the picture, for the screen on the device. Each dot has 16 bits: 5 red, 6 green, 5 blue.
#[derive(Clone, PartialEq, Eq)]
pub struct Small {
    pub width: u16,
    pub height: u16,
    pub dots: Vec<u16>,
}

impl std::fmt::Debug for Small {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Small({}x{})", self.width, self.height)
    }
}

/// How the brightness and the two colours become red, green and blue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colours {
    /// BT.709, and not BT.601.
    pub new: bool,
    /// From 0 to 255, and not from 16 to 235.
    pub full: bool,
}

impl Small {
    /// The largest one, for all displays that we know.
    pub const MOST: (u16, u16) = (320, 240);
    /// In bytes of a message.
    pub const BYTES: usize = 4 + 2 * Self::MOST.0 as usize * Self::MOST.1 as usize;

    /// Whether a display may ask for that.
    pub fn may_be((width, height): (u16, u16)) -> bool {
        (16..=Self::MOST.0).contains(&width) && (16..=Self::MOST.1).contains(&height)
    }

    /// The size of a small one in this room, with the same shape.
    pub fn fit((width, height): (usize, usize), room: (u16, u16)) -> Option<(usize, usize)> {
        if width < 16 || height < 16 || !Self::may_be(room) {
            return None;
        }
        let (w, h) = (
            usize::from(room.0).min(width),
            usize::from(room.1).min(height),
        );
        Some(if w * height > h * width {
            ((h * width / height).max(1), h)
        } else {
            (w, (w * height / width).max(1))
        })
    }

    /// Makes one that fits into `room`. `at` gives brightness, blue and red for a place, which has an even `x`. It looks at two places
    /// for each dot, on two lines: that is enough to see what is there, and all of them would take too long.
    pub fn make(
        (width, height): (usize, usize),
        room: (u16, u16),
        colours: Colours,
        at: impl Fn(usize, usize) -> [u8; 3],
    ) -> Option<Small> {
        let (w, h) = Self::fit((width, height), room)?;
        let mut dots = Vec::with_capacity(w * h);
        for y in 0..h {
            // At a quarter and at three quarters of the part that becomes one dot.
            let lines = [1, 3].map(|q| (4 * y + q) * height / (4 * h));
            for x in 0..w {
                let columns = [1, 3].map(|q| ((4 * x + q) * width / (4 * w)) & !1);
                let mut sum = [0i32; 3];
                for (line, column) in lines.into_iter().zip(columns) {
                    for (s, v) in sum.iter_mut().zip(at(column, line)) {
                        *s += i32::from(v);
                    }
                }
                dots.push(colours.dot(sum));
            }
        }
        Some(Small {
            width: w as u16,
            height: h as u16,
            dots,
        })
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.reserve(4 + 2 * self.dots.len());
        out.extend(self.width.to_le_bytes());
        out.extend(self.height.to_le_bytes());
        out.extend(self.dots.iter().flat_map(|d| d.to_le_bytes()));
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        let (width, height) = (f.u16()?, f.u16()?);
        let data = f.rest();
        let dots = usize::from(width) * usize::from(height);
        if width > Self::MOST.0 || height > Self::MOST.1 || dots == 0 || data.len() != 2 * dots {
            return Err(Bad::Value("small picture"));
        }
        let dots = data.as_chunks::<2>().0;
        Ok(Small {
            width,
            height,
            dots: dots.iter().map(|d| u16::from_le_bytes(*d)).collect(),
        })
    }

    /// None is sent as one byte.
    pub fn write_maybe(small: Option<&Self>, out: &mut Vec<u8>) {
        out.push(small.is_some().into());
        if let Some(s) = small {
            s.write(out);
        }
    }

    pub fn read_maybe(f: &mut Fields<'_>) -> Result<Option<Self>, Bad> {
        f.flag()?.then(|| Self::read(f)).transpose()
    }
}

impl Colours {
    /// From the sums of two places. The factors are those of ITU-R BT.601 and BT.709, times 1024.
    fn dot(self, [y, blue, red]: [i32; 3]) -> u16 {
        let y = if self.full { 1024 * y } else { 1192 * (y - 32) };
        let (u, v) = (blue - 256, red - 256);
        let [rv, gu, gv, bu] = match (self.new, self.full) {
            (true, false) => [1836, 218, 546, 2163],
            (false, false) => [1634, 401, 832, 2066],
            (true, true) => [1613, 192, 479, 1900],
            (false, true) => [1436, 352, 731, 1815],
        };
        let byte = |v: i32| ((v + 1024) >> 11).clamp(0, 255) as u16;
        let (r, g, b) = (
            byte(y + rv * v),
            byte(y - gu * u - gv * v),
            byte(y + bu * u),
        );
        (r >> 3) << 11 | (g >> 2) << 5 | b >> 3
    }
}

/// From the video role to the web role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromVideo {
    Signal(Signal),
    Picture(Picture),
    Small(Small),
    /// How many pictures per second the computer sends, or 0.
    Sent(u16),
}

impl Message for FromVideo {
    const MAX: usize = MAX_PICTURE + 16;

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            FromVideo::Signal(Signal::None) => out.push(1),
            FromVideo::Signal(Signal::Unknown) => out.push(5),
            FromVideo::Signal(Signal::Active { width, height, fps }) => {
                out.push(2);
                for v in [width, height, fps] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
            FromVideo::Signal(Signal::Unusable(mode)) => {
                let s = mode.size.unwrap_or(Size::new(0, 0));
                out.extend([4, mode.why as u8]);
                out.extend_from_slice(&mode.fps.to_le_bytes());
                out.extend_from_slice(&s.width.to_le_bytes());
                out.extend_from_slice(&s.height.to_le_bytes());
            }
            FromVideo::Sent(fps) => {
                out.push(7);
                out.extend_from_slice(&fps.to_le_bytes());
            }
            FromVideo::Small(s) => {
                out.push(6);
                s.write(out);
            }
            FromVideo::Picture(p) => {
                out.reserve(p.data.len() + 10);
                out.extend_from_slice(&[3, u8::from(p.complete)]);
                out.extend_from_slice(&p.time.to_le_bytes());
                out.extend_from_slice(&p.data);
            }
        }
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        Ok(match f.u8()? {
            1 => FromVideo::Signal(Signal::None),
            2 => {
                let (width, height) = size(f)?;
                let fps = f.u16()?;
                if !(1..=MAX_FPS).contains(&fps) {
                    return Err(Bad::Value("picture rate"));
                }
                FromVideo::Signal(Signal::Active { width, height, fps })
            }
            3 => {
                let complete = f.flag()?;
                let time = f.u64()?;
                let data = f.rest();
                if data.len() < 5 || data.len() > MAX_PICTURE || !data.starts_with(&[0, 0, 0, 1]) {
                    return Err(Bad::Value("picture"));
                }
                FromVideo::Picture(Picture {
                    complete,
                    time,
                    data: data.to_vec(),
                })
            }
            4 => {
                let why = match f.u8()? {
                    0 => Why::Signal,
                    1 => Why::Size,
                    2 => Why::Rate,
                    _ => return Err(Bad::Value("kind of signal")),
                };
                let fps = f.u16()?;
                // It can be larger than anything that we show.
                let size = match (f.u16()?, f.u16()?) {
                    (0, 0) => None,
                    (0, _) | (_, 0) => return Err(Bad::Value("picture size")),
                    (width, height) => Some(Size { width, height }),
                };
                FromVideo::Signal(Signal::Unusable(Mode { why, size, fps }))
            }
            5 => FromVideo::Signal(Signal::Unknown),
            6 => FromVideo::Small(Small::read(f)?),
            7 => FromVideo::Sent(f.u16()?),
            k => return Err(Bad::Kind(k)),
        })
    }
}

fn size(f: &mut Fields<'_>) -> Result<(u16, u16), Bad> {
    let (width, height) = (f.u16()?, f.u16()?);
    let fits = |side| (16..=MAX_SIDE).contains(&side);
    if fits(width) && fits(height) {
        Ok((width, height))
    } else {
        Err(Bad::Value("picture size"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::{Inbox, encode};

    fn round(m: FromVideo) {
        let mut bytes = Vec::new();
        encode(&m, &mut bytes);
        let mut inbox = Inbox::default();
        inbox.space().extend_from_slice(&bytes);
        assert_eq!(inbox.next(), Ok(Some(m)));
    }

    #[test]
    fn small_pictures_keep_the_shape_and_the_colours() {
        let new = Colours {
            new: true,
            full: false,
        };
        // The left half is white, the right one red, and the last line of all is black.
        let at = |x: usize, y: usize| match (x, y) {
            (_, 1079) => [16, 128, 128],
            (0..960, _) => [235, 128, 128],
            _ => [63, 102, 240],
        };
        let s = Small::make((1920, 1080), (240, 136), new, at).unwrap();
        assert_eq!((s.width, s.height, s.dots.len()), (240, 135, 240 * 135));
        assert_eq!(
            (s.dots[0], s.dots[119], s.dots[120]),
            (0xffff, 0xffff, 0xf800)
        );
        // Higher than wide, and one that is not made larger.
        let s = Small::make((1080, 1920), (240, 136), new, at).unwrap();
        assert_eq!((s.width, s.height), (76, 136));
        let s = Small::make((64, 48), (240, 136), new, at).unwrap();
        assert_eq!((s.width, s.height), (64, 48));
        assert_eq!(Small::make((1920, 1080), (4, 4), new, at), None);
        for (level, full, wanted) in [(16, false, 0), (0, true, 0), (255, true, 0xffff)] {
            for new in [false, true] {
                let grey = |_, _| [level, 128, 128];
                let s = Small::make((64, 48), (16, 16), Colours { new, full }, grey).unwrap();
                assert_eq!(s.dots[0], wanted);
            }
        }
        round(FromVideo::Small(s));
        let mut fields = [2, 0, 1, 0, 9, 9];
        assert!(Small::read(&mut Fields(&fields)).is_err());
        fields[0] = 1;
        assert!(Small::read(&mut Fields(&fields)).is_ok());
    }

    #[test]
    fn round_trip() {
        round(FromVideo::Signal(Signal::None));
        round(FromVideo::Sent(60));
        round(FromVideo::Signal(Signal::Unknown));
        for (why, size, fps) in [
            (Why::Signal, None, 0),
            (Why::Size, Some(Size::new(3840, 2160)), 30),
            (Why::Rate, Some(Size::new(1920, 1080)), 120),
        ] {
            round(FromVideo::Signal(Signal::Unusable(Mode { why, size, fps })));
        }
        round(FromVideo::Signal(Signal::Active {
            width: 1920,
            height: 1080,
            fps: 60,
        }));
        round(FromVideo::Picture(Picture {
            complete: true,
            time: 1 << 40,
            data: vec![0, 0, 0, 1, 9],
        }));
    }

    #[test]
    fn bad_values_are_refused() {
        let read = |b: &[u8]| FromVideo::read(&mut Fields(b));
        assert_eq!(
            read(&[2, 0, 0, 0, 1, 60, 0]),
            Err(Bad::Value("picture size"))
        );
        assert_eq!(
            read(&[2, 0, 1, 0, 1, 0, 0]),
            Err(Bad::Value("picture rate"))
        );
        assert_eq!(
            read(&[3, 2, 0, 0, 0, 0, 0, 0, 0, 0]),
            Err(Bad::Value("flag"))
        );
        assert_eq!(
            read(&[3, 1, 0, 0, 0, 0, 0, 0, 0, 0, 7, 7, 7, 7, 7]),
            Err(Bad::Value("picture"))
        );
        assert_eq!(ToVideo::read(&mut Fields(&[9])), Err(Bad::Kind(9)));
    }

    #[test]
    fn choices_keep_their_names_and_numbers() {
        for q in Quality::ALL {
            let mut bytes = Vec::new();
            ToVideo::Quality(q).write(&mut bytes);
            assert_eq!(ToVideo::read(&mut Fields(&bytes)), Ok(ToVideo::Quality(q)));
            assert_eq!(Quality::from_name(q.name()), Some(q));
        }
        assert_eq!(Quality::from_name("Sharp"), None);
    }
}
