//! Between the web role and the role of the tiny screen on the device.
//!
//! Only counts and states go there. No name of a user, password, token or code can be said with these messages.

use std::net::Ipv4Addr;

use crate::link::Message;
use crate::power::{Computer, Locks, Press, Usb};
use crate::sizes::Size;
use crate::video::{Signal, Small};
use crate::wire::{Bad, Fields};

/// How long the screen stays on after somebody pressed its button, or something happened that a person at the device should see.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum Dark {
    One = 1,
    #[default]
    Five = 5,
    Fifteen = 15,
    Sixty = 60,
    /// These screens burn in, so that is not a good choice.
    Never = 0,
}

impl Dark {
    pub const ALL: [Dark; 5] = [
        Dark::One,
        Dark::Five,
        Dark::Fifteen,
        Dark::Sixty,
        Dark::Never,
    ];

    /// 0 is never.
    pub fn minutes(self) -> u8 {
        self as u8
    }

    pub fn from_minutes(minutes: u8) -> Option<Self> {
        Dark::ALL.into_iter().find(|d| d.minutes() == minutes)
    }
}

/// Where the device can be found. The starting process says that, so it also works without the web and net roles.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Place {
    /// Like `gluur.local`. Empty if no name is known under which the network finds the device.
    pub name: String,
    pub address: Option<Ipv4Addr>,
    /// Without an address of IPv4 it has one of IPv6, which is too long for the screen.
    pub v6: bool,
}

impl Place {
    /// The longest name of a computer, and `.local`.
    pub const NAME_MAX: usize = 70;

    /// Only letters that the screen has.
    pub fn is_name(name: &str) -> bool {
        name.len() <= Place::NAME_MAX && name.bytes().all(|b| b.is_ascii_graphic())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Setup {
    /// There is a user.
    Done,
    /// The first visitor of the page makes the administrator.
    Open,
    /// The settings on the card did not work, so nobody can do the setup.
    Closed,
}

/// To the screen: everything that it can say about the server, each time that something of it changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub setup: Setup,
    pub signal: Signal,
    pub computer: Computer,
    pub viewers: u8,
    /// Somebody controls the computer, for so many seconds.
    pub control: Option<u32>,
    /// Another number than before: somebody has just taken control, and the screen should say that.
    pub taken: u32,
    pub dark: Dark,
    /// What somebody at a touch screen may do with the attached computer.
    pub keys: Keys,
    /// An update is being installed, and so many percent are done.
    pub update: Option<u8>,
    /// The last one did not work, a short time ago.
    pub failed: bool,
    /// Another number than before: somebody has just logged in.
    pub logins: u8,
    /// Another number than before: somebody in the page wants the screen to be on now.
    pub wanted: u8,
}

/// The buttons of the attached computer that a touch screen may offer. Normally none: an administrator allows that in the settings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Keys {
    pub power: bool,
    pub reset: bool,
}

impl Keys {
    pub const NONE: Keys = Keys {
        power: false,
        reset: false,
    };

    pub fn allows(self, press: Press) -> bool {
        match press {
            Press::Short | Press::Long => self.power,
            Press::Reset => self.reset,
        }
    }
}

/// Space for files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    /// Whether it is on a memory card. `None`: nobody knows.
    pub card: Option<bool>,
    /// Megabytes.
    pub free: u32,
    pub all: u32,
}

/// What only a screen with colours shows. It changes all the time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// Pictures of the video in a second, and its kilobits.
    pub pictures: u16,
    pub kilobits: u32,
    pub usb: Option<Usb>,
    pub locks: Option<Locks>,
    /// For the images, and for the settings.
    pub images: Option<Space>,
    pub settings: Option<Space>,
    /// The image in the virtual drive. No other name goes this way.
    pub drive: String,
}

impl Facts {
    /// A longer name loses its end.
    pub const DRIVE_MAX: usize = 60;
}

/// Everything that the web role says to the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToScreen {
    Seen(Seen),
    Facts(Facts),
    /// How far the picture is turned, in quarters clockwise.
    Turn(u8),
    Main(Main),
    /// What the attached computer shows now. `None`: there is no picture, or nobody may see it here.
    Small(Option<Small>),
}

/// The page that comes first: when somebody wakes the screen, and when nothing else is more important.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Main {
    Face,
    Vitals,
    Traffic,
    Picture,
    Storage,
    Computer,
    Events,
    Address,
    Status,
}

impl Main {
    /// On a touch screen with colours. The first one is there without a choice.
    pub const COLORS: &'static [Main] = &[
        Main::Face,
        Main::Vitals,
        Main::Traffic,
        Main::Picture,
        Main::Storage,
        Main::Computer,
        Main::Events,
    ];
    /// On a tiny display.
    pub const TINY: &'static [Main] = &[Main::Address, Main::Status, Main::Face];

    pub fn name(self) -> &'static str {
        match self {
            Main::Face => "face",
            Main::Vitals => "vitals",
            Main::Traffic => "traffic",
            Main::Picture => "picture",
            Main::Storage => "storage",
            Main::Computer => "computer",
            Main::Events => "events",
            Main::Address => "address",
            Main::Status => "status",
        }
    }
}

impl Message for ToScreen {
    const MAX: usize = 2 + Small::BYTES;

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            ToScreen::Seen(s) => {
                out.push(0);
                s.write(out);
            }
            ToScreen::Facts(f) => {
                out.push(1);
                out.extend(f.pictures.to_le_bytes());
                out.extend(u64::from(f.kilobits).to_le_bytes());
                out.push(f.usb.map_or(0, |u| u as u8 + 1));
                out.push(f.locks.map_or(NO_LOCKS, Locks::lights));
                for s in [f.images, f.settings] {
                    let s = s.unwrap_or(Space {
                        card: None,
                        free: 0,
                        all: 0,
                    });
                    out.push(s.card.map_or(0, |c| 1 + u8::from(c)));
                    out.extend(u64::from(s.free).to_le_bytes());
                    out.extend(u64::from(s.all).to_le_bytes());
                }
                let mut end = f.drive.len().min(Facts::DRIVE_MAX);
                while !f.drive.is_char_boundary(end) {
                    end -= 1;
                }
                out.push(end as u8);
                out.extend(&f.drive.as_bytes()[..end]);
            }
            ToScreen::Turn(n) => out.extend([2, *n]),
            ToScreen::Main(m) => out.extend([3, *m as u8]),
            ToScreen::Small(s) => {
                out.push(4);
                Small::write_maybe(s.as_ref(), out);
            }
        }
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        let kind = f.u8()?;
        if kind == 0 {
            return Seen::read(f).map(ToScreen::Seen);
        }
        if kind == 2 {
            return match f.u8()? {
                n @ 0..=3 => Ok(ToScreen::Turn(n)),
                _ => Err(Bad::Value("turn")),
            };
        }
        if kind == 4 {
            return Small::read_maybe(f).map(ToScreen::Small);
        }
        if kind == 3 {
            let n = f.u8()?;
            let mut all = Main::COLORS.iter().chain(Main::TINY);
            let main = all.find(|m| **m as u8 == n);
            return main.map(|m| ToScreen::Main(*m)).ok_or(Bad::Value("main"));
        }
        if kind != 1 {
            return Err(Bad::Value("kind"));
        }
        let small = |n: u64| u32::try_from(n).map_err(|_| Bad::Value("number"));
        let pictures = f.u16()?;
        let kilobits = small(f.u64()?)?;
        let usb = match f.u8()? {
            0 => None,
            1 => Some(Usb::Unplugged),
            2 => Some(Usb::Asleep),
            3 => Some(Usb::Ready),
            4 => Some(Usb::Quiet),
            _ => return Err(Bad::Value("usb")),
        };
        let locks = match f.u8()? {
            NO_LOCKS => None,
            n @ 0..=7 => Some(Locks::from_lights(n)),
            _ => return Err(Bad::Value("locks")),
        };
        let mut space = || {
            let card = match f.u8()? {
                0 => None,
                n @ 1..=2 => Some(n == 2),
                _ => return Err(Bad::Value("card")),
            };
            let (free, all) = (small(f.u64()?)?, small(f.u64()?)?);
            Ok((all > 0).then_some(Space { card, free, all }))
        };
        let (images, settings) = (space()?, space()?);
        let length = usize::from(f.u8()?);
        if length > Facts::DRIVE_MAX {
            return Err(Bad::Value("name"));
        }
        let name = (0..length).map(|_| f.u8()).collect::<Result<_, _>>()?;
        Ok(ToScreen::Facts(Facts {
            pictures,
            kilobits,
            usb,
            locks,
            images,
            settings,
            drive: String::from_utf8(name).map_err(|_| Bad::Value("name"))?,
        }))
    }
}

const NO_LOCKS: u8 = 255;
const NO_UPDATE: u8 = 255;

impl Message for Seen {
    const MAX: usize = 32;

    fn write(&self, out: &mut Vec<u8>) {
        let size = match self.signal {
            Signal::Unknown => [0, 0, 0],
            Signal::None => [0, 0, 1],
            // The display does not say more than that.
            Signal::Unusable(m) => m.size.map_or([0, 0, 2], |s| [s.width, s.height, 0]),
            Signal::Active { width, height, fps } => [width, height, fps],
        };
        out.extend([
            self.setup as u8,
            self.computer as u8,
            self.viewers,
            self.dark.minutes(),
        ]);
        out.extend(size.map(u16::to_le_bytes).concat());
        out.push(self.control.is_some().into());
        out.extend(u64::from(self.control.unwrap_or(0)).to_le_bytes());
        out.extend(u64::from(self.taken).to_le_bytes());
        out.extend([
            u8::from(self.keys.power) | u8::from(self.keys.reset) << 1,
            self.update.unwrap_or(NO_UPDATE),
            self.failed.into(),
            self.logins,
            self.wanted,
        ]);
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        let setup = match f.u8()? {
            0 => Setup::Done,
            1 => Setup::Open,
            2 => Setup::Closed,
            _ => return Err(Bad::Value("setup")),
        };
        let computer = Computer::from_number(f.u8()?).ok_or(Bad::Value("computer"))?;
        let viewers = f.u8()?;
        let dark = Dark::from_minutes(f.u8()?).ok_or(Bad::Value("dark"))?;
        let signal = match (f.u16()?, f.u16()?, f.u16()?) {
            (0, 0, 0) => Signal::Unknown,
            (0, 0, 1) => Signal::None,
            (0, 0, 2) => Signal::Unusable(None.into()),
            (0, ..) | (_, 0, _) => return Err(Bad::Value("size")),
            (width, height, 0) => Signal::Unusable(Some(Size { width, height }).into()),
            (width, height, fps) => Signal::Active { width, height, fps },
        };
        let there = f.flag()?;
        let mut small = || u32::try_from(f.u64()?).map_err(|_| Bad::Value("number"));
        let (control, taken) = (small()?, small()?);
        let keys = match f.u8()? {
            n @ 0..=3 => Keys {
                power: n & 1 > 0,
                reset: n & 2 > 0,
            },
            _ => return Err(Bad::Value("keys")),
        };
        let update = match f.u8()? {
            NO_UPDATE => None,
            n @ 0..=100 => Some(n),
            _ => return Err(Bad::Value("update")),
        };
        Ok(Seen {
            setup,
            signal,
            computer,
            viewers,
            control: there.then_some(control),
            taken,
            dark,
            keys,
            update,
            failed: f.flag()?,
            logins: f.u8()?,
            wanted: f.u8()?,
        })
    }
}

/// From the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FromScreen {
    /// Whether it answers. Nobody but a person can say whether it shows something.
    Works(bool),
    /// Somebody at the device wants this, since [`monotonic`] was `at`. The web role checks whether that is allowed.
    Press { press: Press, at: u64 },
    /// It wants to show what the attached computer shows, in this room. `None`: not any more.
    Small(Option<(u16, u16)>),
}

/// Milliseconds of a clock that never jumps and is the same in all processes.
pub fn monotonic() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    t.tv_sec as u64 * 1000 + t.tv_nsec as u64 / 1_000_000
}

impl Message for FromScreen {
    const MAX: usize = 10;

    fn write(&self, out: &mut Vec<u8>) {
        match *self {
            FromScreen::Works(works) => out.extend([0, works.into()]),
            FromScreen::Press { press, at } => {
                out.extend([1, press.number()]);
                out.extend(at.to_le_bytes());
            }
            FromScreen::Small(room) => {
                let (width, height) = room.unwrap_or((0, 0));
                out.push(2);
                out.extend(width.to_le_bytes());
                out.extend(height.to_le_bytes());
            }
        }
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        match f.u8()? {
            0 => f.flag().map(FromScreen::Works),
            1 => Ok(FromScreen::Press {
                press: Press::from_number(f.u8()?)?,
                at: f.u64()?,
            }),
            2 => match (f.u16()?, f.u16()?) {
                (0, 0) => Ok(FromScreen::Small(None)),
                room if Small::may_be(room) => Ok(FromScreen::Small(Some(room))),
                _ => Err(Bad::Value("small picture")),
            },
            _ => Err(Bad::Value("kind")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_facts_survive_the_way() {
        let space = Space {
            card: Some(true),
            free: 5,
            all: u32::MAX,
        };
        let full = Facts {
            pictures: 60,
            kilobits: u32::MAX,
            usb: Some(Usb::Ready),
            locks: Some(Locks {
                num: true,
                caps: false,
                scroll: true,
            }),
            images: Some(space),
            settings: Some(Space {
                card: Some(false),
                ..space
            }),
            drive: "x".repeat(Facts::DRIVE_MAX),
        };
        let all = [
            ToScreen::Facts(full.clone()),
            ToScreen::Facts(Facts::default()),
            ToScreen::Turn(3),
            ToScreen::Main(Main::Face),
            ToScreen::Main(Main::Status),
            ToScreen::Small(None),
            ToScreen::Small(Some(Small {
                width: 320,
                height: 240,
                dots: vec![0x1234; 320 * 240],
            })),
        ];
        for m in all {
            let mut out = Vec::new();
            m.write(&mut out);
            assert!(out.len() <= ToScreen::MAX);
            assert_eq!(ToScreen::read(&mut Fields(&out)), Ok(m));
        }
        // A letter of three bytes is not cut in the middle.
        let long = Facts {
            drive: "\u{20ac}".repeat(30),
            ..full
        };
        let mut out = Vec::new();
        ToScreen::Facts(long.clone()).write(&mut out);
        let Ok(ToScreen::Facts(f)) = ToScreen::read(&mut Fields(&out)) else {
            panic!("not read")
        };
        assert!(long.drive.starts_with(&f.drive) && f.drive.len() == 60);
        assert!(ToScreen::read(&mut Fields(&[2, 4])).is_err());
    }

    #[test]
    fn the_state_survives_the_way() {
        let active = Signal::Active {
            width: 1920,
            height: 1080,
            fps: 60,
        };
        let odd = [None, Some(Size::new(1366, 768))].map(|s| Signal::Unusable(s.into()));
        let all = [Signal::Unknown, Signal::None, active, odd[0], odd[1]];
        for (i, signal) in all.into_iter().enumerate() {
            for setup in [Setup::Done, Setup::Open, Setup::Closed] {
                for dark in Dark::ALL {
                    let s = Seen {
                        setup,
                        signal,
                        computer: Computer::Off,
                        viewers: 8,
                        control: (i > 0).then_some(i as u32 * 1000),
                        taken: u32::MAX,
                        dark,
                        keys: Keys {
                            power: i % 2 == 0,
                            reset: i > 2,
                        },
                        update: (i > 3).then_some(100),
                        failed: i % 2 == 1,
                        logins: 255,
                        wanted: i as u8,
                    };
                    let mut out = Vec::new();
                    s.write(&mut out);
                    assert!(out.len() <= Seen::MAX);
                    assert_eq!(Seen::read(&mut Fields(&out)), Ok(s));
                    for (at, bad) in [(0, 3), (1, 9), (3, 2), (10, 2), (27, 4), (28, 101)] {
                        let mut wrong = out.clone();
                        wrong[at] = bad;
                        assert!(Seen::read(&mut Fields(&wrong)).is_err(), "{at}");
                    }
                }
            }
        }
        for m in [
            FromScreen::Works(true),
            FromScreen::Works(false),
            FromScreen::Press {
                press: Press::Short,
                at: u64::MAX,
            },
            FromScreen::Press {
                press: Press::Reset,
                at: 0,
            },
        ] {
            let mut out = Vec::new();
            m.write(&mut out);
            assert_eq!(FromScreen::read(&mut Fields(&out)), Ok(m));
        }
        for bad in [[0, 2], [1, 0], [2, 0]] {
            assert!(FromScreen::read(&mut Fields(&bad)).is_err());
        }
        assert_eq!(Dark::from_minutes(2), None);
        assert_eq!(Dark::default().minutes(), 5);
    }
}
