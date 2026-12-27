//! Between the web role and the role of the tiny screen on the device.
//!
//! Only counts and states go there. No name of a user, password, token or code can be said with these messages.

use std::net::Ipv4Addr;

use crate::link::Message;
use crate::power::Computer;
use crate::sizes::Size;
use crate::video::Signal;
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
}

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
        Ok(Seen {
            setup,
            signal,
            computer,
            viewers,
            control: there.then_some(control),
            taken,
            dark,
        })
    }
}

/// From the screen: whether it answers. Nobody but a person can say whether it shows something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Works(pub bool);

impl Message for Works {
    const MAX: usize = 1;

    fn write(&self, out: &mut Vec<u8>) {
        out.push(self.0.into());
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        f.flag().map(Works)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                    };
                    let mut out = Vec::new();
                    s.write(&mut out);
                    assert!(out.len() <= Seen::MAX);
                    assert_eq!(Seen::read(&mut Fields(&out)), Ok(s));
                    for (at, bad) in [(0, 3), (1, 9), (3, 2), (10, 2)] {
                        let mut wrong = out.clone();
                        wrong[at] = bad;
                        assert!(Seen::read(&mut Fields(&wrong)).is_err(), "{at}");
                    }
                }
            }
        }
        assert_eq!(Dark::from_minutes(2), None);
        assert_eq!(Dark::default().minutes(), 5);
    }
}
