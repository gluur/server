//! The power and reset buttons of the attached computer, and a switch in its supply.
//!
//! The input role times each press itself and limits how often it presses. So a web role that hangs or was taken over can neither
//! hold a button for ever nor press it all the time.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::link::Message;
use crate::wire::{Bad, Fields};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Power,
    Reset,
}

impl Button {
    pub const ALL: [Button; 2] = [Button::Power, Button::Reset];
}

/// What a page can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// The power button, short: turns the computer on, or asks its system to shut down.
    Short,
    /// The power button, long enough to cut the power.
    Long,
    /// The reset button, short.
    Reset,
}

impl Press {
    pub const ALL: [Press; 3] = [Press::Short, Press::Long, Press::Reset];

    pub fn button(self) -> Button {
        match self {
            Press::Short | Press::Long => Button::Power,
            Press::Reset => Button::Reset,
        }
    }

    pub fn time(self) -> Duration {
        match self {
            Press::Short | Press::Reset => Duration::from_millis(500),
            // ACPI, "power button override": more than four seconds.
            Press::Long => Duration::from_secs(6),
        }
    }

    pub(crate) fn number(self) -> u8 {
        match self {
            Press::Short => 1,
            Press::Long => 2,
            Press::Reset => 3,
        }
    }

    pub(crate) fn from_number(n: u8) -> Result<Self, Bad> {
        Press::ALL
            .into_iter()
            .find(|p| p.number() == n)
            .ok_or(Bad::Value("press"))
    }
}

/// What the power light says about the computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Computer {
    /// Not known, or not yet.
    Unknown,
    On,
    Off,
    /// The light blinks. Many computers do that while they sleep.
    Blinking,
}

impl Computer {
    const ALL: [Computer; 4] = [
        Computer::Unknown,
        Computer::On,
        Computer::Off,
        Computer::Blinking,
    ];

    /// What may be said when the computer shows that it `runs`: it sends a picture or uses our keyboard. A light that says something else is
    /// wrong or not connected. Whoever believes it may press the button to turn the computer on, and that would shut it down.
    pub fn checked(self, runs: bool) -> Self {
        match self {
            Computer::Off | Computer::Blinking if runs => Computer::Unknown,
            c => c,
        }
    }

    pub(crate) fn from_number(n: u8) -> Option<Self> {
        Computer::ALL.get(usize::from(n)).copied()
    }
}

/// A light must stay the same for so long to mean on or off.
const STEADY: Duration = Duration::from_secs(3);

/// Tells from the power light whether the computer is on.
#[derive(Debug)]
pub struct Light {
    says: Computer,
    lit: bool,
    since: Option<Instant>,
    /// Changes since it was steady.
    changes: u32,
    /// It was on at some time, so there is one. A dark light can also be one that nobody connected.
    exists: bool,
}

impl Default for Light {
    fn default() -> Self {
        Light {
            says: Computer::Unknown,
            lit: false,
            since: None,
            changes: 0,
            exists: false,
        }
    }
}

impl Light {
    /// Call this often: a light that blinks faster than that can look steady.
    pub fn note(&mut self, lit: bool, now: Instant) -> Computer {
        if self.since.is_none() || lit != self.lit {
            self.changes += u32::from(self.since.is_some());
            (self.lit, self.since) = (lit, Some(now));
        }
        if self.since.is_some_and(|t| now >= t + STEADY) {
            self.changes = 0;
            self.exists |= lit;
            self.says = match lit {
                true => Computer::On,
                false if self.exists => Computer::Off,
                false => Computer::Unknown,
            };
        } else if self.changes > 1 {
            self.says = Computer::Blinking;
        }
        self.says
    }
}

/// How the computer sees our keyboard and mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usb {
    /// No computer, or it is off.
    Unplugged,
    Asleep,
    Ready,
    /// It is connected, but the computer fetches no keys. A BIOS does so for some seconds while it starts.
    Quiet,
}

/// Whether a button can be pressed now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    No,
    Pressing(Press),
    /// The last press was too short ago, or there were too many.
    Waiting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerState {
    pub computer: Computer,
    pub busy: Busy,
    /// Which buttons are connected. Without any of them there can still be a light.
    pub power: bool,
    pub reset: bool,
}

impl PowerState {
    pub fn has(&self, press: Press) -> bool {
        match press.button() {
            Button::Power => self.power,
            Button::Reset => self.reset,
        }
    }
}

/// What a board in the supply does when it gets power itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterCut {
    Off,
    On,
    /// As it was before.
    Same,
}

impl AfterCut {
    pub const ALL: [AfterCut; 3] = [AfterCut::Off, AfterCut::On, AfterCut::Same];

    fn from_number(n: u8) -> Option<Self> {
        AfterCut::ALL.get(usize::from(n)).copied()
    }
}

/// What a board in the supply of the computer says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupplyState {
    /// `None`: the board is there and listens, but its meter does not answer, so nothing else is known either.
    pub on: Option<bool>,
    pub millivolts: i32,
    /// Negative when the current goes the other way.
    pub milliamps: i32,
    pub milliwatts: i32,
    /// `None`: this board cannot do it.
    pub after_cut: Option<AfterCut>,
}

/// What a page can ask of it. Without supply the computer is off at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupplyAsk {
    Switch(bool),
    AfterCut(AfterCut),
}

impl SupplyState {
    /// Without an answer of the meter.
    pub const BLIND: SupplyState = SupplyState {
        on: None,
        millivolts: 0,
        milliamps: 0,
        milliwatts: 0,
        after_cut: None,
    };
}

impl SupplyAsk {
    pub const ALL: [SupplyAsk; 5] = [
        SupplyAsk::Switch(false),
        SupplyAsk::Switch(true),
        SupplyAsk::AfterCut(AfterCut::Off),
        SupplyAsk::AfterCut(AfterCut::On),
        SupplyAsk::AfterCut(AfterCut::Same),
    ];

    pub(crate) fn number(self) -> u8 {
        match self {
            SupplyAsk::Switch(on) => u8::from(on),
            SupplyAsk::AfterCut(a) => 2 + a as u8,
        }
    }

    pub(crate) fn from_number(n: u8) -> Result<Self, Bad> {
        let ask = SupplyAsk::ALL.get(usize::from(n)).copied();
        ask.ok_or(Bad::Value("supply"))
    }
}

/// How often the supply may be told something, so that a web role that was taken over can neither rattle with the switch nor wear out the
/// memory of the board. What comes too early is refused and not kept for later.
#[derive(Debug, Default)]
pub struct Patience {
    /// The last times, the oldest first.
    begun: VecDeque<Instant>,
}

impl Patience {
    pub fn allows(&mut self, now: Instant) -> bool {
        let last = self.begun.back().is_some_and(|t| now < *t + PAUSE);
        let many = self.begun.len() == MOST && now < self.begun[0] + WINDOW;
        if last || many {
            return false;
        }
        if self.begun.len() == MOST {
            self.begun.pop_front();
        }
        self.begun.push_back(now);
        true
    }
}

/// What the lights of our keyboard show: the computer sends them, HID Usage Tables, 11. It decides alone what is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Locks {
    pub num: bool,
    pub caps: bool,
    pub scroll: bool,
}

impl Locks {
    /// From the report of the computer. The other bits are for lights that nobody needs here.
    pub fn from_lights(b: u8) -> Self {
        let [num, caps, scroll] = [1, 2, 4].map(|bit| b & bit != 0);
        Locks { num, caps, scroll }
    }

    pub fn lights(self) -> u8 {
        u8::from(self.num) | u8::from(self.caps) << 1 | u8::from(self.scroll) << 2
    }
}

/// From the input role to the web role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromInput {
    /// `None`: this board has no power buttons.
    Power(Option<PowerState>),
    /// `None`: there is no USB device for the computer.
    Usb(Option<Usb>),
    /// `None`: the computer has not said it since it was connected, and maybe never will.
    Locks(Option<Locks>),
    /// `None`: no board is in the supply of the computer, or it is silent.
    Supply(Option<SupplyState>),
}

impl Message for FromInput {
    const MAX: usize = 16;

    fn write(&self, out: &mut Vec<u8>) {
        let state = match self {
            FromInput::Power(state) => state,
            FromInput::Usb(u) => {
                let u = match u {
                    None => 0,
                    Some(Usb::Unplugged) => 1,
                    Some(Usb::Asleep) => 2,
                    Some(Usb::Ready) => 3,
                    Some(Usb::Quiet) => 4,
                };
                return out.extend_from_slice(&[3, u]);
            }
            FromInput::Locks(l) => {
                return out.extend_from_slice(&[4, l.map_or(8, Locks::lights)]);
            }
            FromInput::Supply(None) => return out.push(5),
            FromInput::Supply(Some(s)) => {
                let after = s.after_cut.map_or(3, |a| a as u8);
                out.extend_from_slice(&[6, s.on.map_or(2, u8::from), after]);
                for v in [s.millivolts, s.milliamps, s.milliwatts] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
                return;
            }
        };
        let Some(s) = state else {
            return out.push(1);
        };
        let busy = match s.busy {
            Busy::No => 0,
            Busy::Pressing(p) => p.number(),
            Busy::Waiting => 4,
        };
        let has = u8::from(s.power) | u8::from(s.reset) << 1;
        out.extend_from_slice(&[2, s.computer as u8, busy, has]);
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        match f.u8()? {
            1 => Ok(FromInput::Power(None)),
            2 => {
                let n = f.u8()?;
                let computer = Computer::ALL.into_iter().find(|c| *c as u8 == n);
                let computer = computer.ok_or(Bad::Value("power"))?;
                let busy = match f.u8()? {
                    0 => Busy::No,
                    4 => Busy::Waiting,
                    n => Busy::Pressing(Press::from_number(n)?),
                };
                let has = f.u8()?;
                if has > 3 {
                    return Err(Bad::Value("buttons"));
                }
                Ok(FromInput::Power(Some(PowerState {
                    computer,
                    busy,
                    power: has & 1 != 0,
                    reset: has & 2 != 0,
                })))
            }
            3 => Ok(FromInput::Usb(match f.u8()? {
                0 => None,
                1 => Some(Usb::Unplugged),
                2 => Some(Usb::Asleep),
                3 => Some(Usb::Ready),
                4 => Some(Usb::Quiet),
                _ => return Err(Bad::Value("usb")),
            })),
            4 => match f.u8()? {
                b @ 0..8 => Ok(FromInput::Locks(Some(Locks::from_lights(b)))),
                8 => Ok(FromInput::Locks(None)),
                _ => Err(Bad::Value("lights")),
            },
            5 => Ok(FromInput::Supply(None)),
            6 => {
                let on = match f.u8()? {
                    0 => Some(false),
                    1 => Some(true),
                    2 => None,
                    _ => return Err(Bad::Value("supply")),
                };
                let after_cut = match f.u8()? {
                    3 => None,
                    n => Some(AfterCut::from_number(n).ok_or(Bad::Value("supply"))?),
                };
                let mut number = || f.array().map(i32::from_le_bytes);
                Ok(FromInput::Supply(Some(SupplyState {
                    on,
                    millivolts: number()?,
                    milliamps: number()?,
                    milliwatts: number()?,
                    after_cut,
                })))
            }
            k => Err(Bad::Kind(k)),
        }
    }
}

/// From the end of a press to the next one.
const PAUSE: Duration = Duration::from_secs(2);
/// So many presses can begin within [`WINDOW`].
const MOST: usize = 6;
const WINDOW: Duration = Duration::from_secs(60);

/// Decides when a button goes down and up. It does not touch the buttons itself.
#[derive(Debug, Default)]
pub struct Presser {
    down: Option<(Press, Instant)>,
    ended: Option<Instant>,
    /// The last presses, the oldest first.
    begun: VecDeque<Instant>,
}

impl Presser {
    /// `true`: press the button now. Presses that come too early are refused and not kept for later.
    pub fn ask(&mut self, press: Press, now: Instant) -> bool {
        if self.busy(now) != Busy::No {
            return false;
        }
        if self.begun.len() == MOST {
            self.begun.pop_front();
        }
        self.begun.push_back(now);
        self.down = Some((press, now + press.time()));
        true
    }

    /// The button that must be let go now.
    pub fn end(&mut self, now: Instant) -> Option<Button> {
        let (press, _) = self.down.take_if(|(_, end)| now >= *end)?;
        self.ended = Some(now);
        Some(press.button())
    }

    pub fn busy(&self, now: Instant) -> Busy {
        match (self.down, self.free_at()) {
            (Some((press, _)), _) => Busy::Pressing(press),
            (None, Some(t)) if now < t => Busy::Waiting,
            _ => Busy::No,
        }
    }

    fn free_at(&self) -> Option<Instant> {
        let oldest = self.begun.front().filter(|_| self.begun.len() == MOST);
        self.ended
            .map(|t| t + PAUSE)
            .max(oldest.map(|t| *t + WINDOW))
    }

    /// When something changes by itself.
    pub fn next(&self, now: Instant) -> Option<Instant> {
        match self.down {
            Some((_, end)) => Some(end),
            None => self.free_at().filter(|t| *t > now),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::Random;

    #[test]
    fn a_press_ends_by_itself_and_the_next_one_waits() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let mut p = Presser::default();
        assert!(p.ask(Press::Long, t));
        assert!(!p.ask(Press::Reset, t + ms(100)), "one at a time");
        assert_eq!(p.end(t + ms(5999)), None);
        assert_eq!(p.busy(t + ms(5999)), Busy::Pressing(Press::Long));
        assert_eq!(p.next(t), Some(t + ms(6000)));
        assert_eq!(p.end(t + ms(6000)), Some(Button::Power));
        assert_eq!(p.end(t + ms(6000)), None);
        assert_eq!(p.busy(t + ms(7999)), Busy::Waiting);
        assert!(!p.ask(Press::Short, t + ms(7999)));
        assert_eq!(p.next(t + ms(7000)), Some(t + ms(8000)));
        assert_eq!(p.next(t + ms(8000)), None);
        assert!(p.ask(Press::Reset, t + ms(8000)));
        assert_eq!(p.end(t + ms(8500)), Some(Button::Reset));
    }

    #[test]
    fn nobody_can_rattle_with_the_supply() {
        let t = Instant::now();
        let mut p = Patience::default();
        let times = (0..1200).map(|n| n * 100);
        let good: Vec<u64> = times
            .filter(|ms| p.allows(t + Duration::from_millis(*ms)))
            .collect();
        let first = [0, 2000, 4000, 6000, 8000, 10_000];
        assert_eq!(good, [first, first.map(|ms| ms + 60_000)].concat());
    }

    #[test]
    fn a_light_must_be_steady() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut l = Light::default();
        assert_eq!(l.note(true, at(0)), Computer::Unknown);
        assert_eq!(l.note(true, at(2900)), Computer::Unknown);
        assert_eq!(l.note(true, at(3000)), Computer::On);
        // One change is a computer that goes off, as soon as that is sure.
        assert_eq!(l.note(false, at(3100)), Computer::On);
        assert_eq!(l.note(false, at(6100)), Computer::Off);
        for n in 0..20 {
            let says = l.note(n % 2 == 0, at(7000 + n * 500));
            assert!(n == 0 || says == Computer::Blinking);
        }
        assert_eq!(l.note(false, at(19_400)), Computer::Blinking);
        assert_eq!(l.note(false, at(19_500)), Computer::Off);
    }

    #[test]
    fn a_light_that_was_never_on_says_nothing() {
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        let mut l = Light::default();
        for s in 0..100 {
            assert_eq!(l.note(false, at(s)), Computer::Unknown);
        }
        // Too short to be a light, like a disturbance on an open line.
        l.note(true, at(100));
        l.note(false, at(101));
        assert_eq!(l.note(false, at(105)), Computer::Unknown);
        l.note(true, at(110));
        assert_eq!(l.note(true, at(113)), Computer::On);
        l.note(false, at(114));
        assert_eq!(l.note(false, at(117)), Computer::Off);
    }

    #[test]
    fn a_computer_that_runs_is_never_called_off() {
        use Computer::{Blinking, Off, On, Unknown};
        for (light, says) in [
            (On, On),
            (Off, Unknown),
            (Blinking, Unknown),
            (Unknown, Unknown),
        ] {
            assert_eq!(light.checked(true), says);
            assert_eq!(light.checked(false), light);
        }
    }

    /// Whoever asks all the time gets no more than the limits allow, and no press is longer than it should be.
    #[test]
    fn nobody_can_press_without_end() {
        let mut random = Random::new(1);
        let start = Instant::now();
        let (mut p, mut now) = (Presser::default(), start);
        let mut begun: Vec<(Instant, Press)> = Vec::new();
        let mut ended = start;
        while now < start + Duration::from_secs(3600) {
            now += Duration::from_millis(random.below(200));
            if p.end(now).is_some() {
                let (t, press) = begun.last().unwrap();
                assert!(now - *t < press.time() + Duration::from_millis(200));
                ended = now;
            }
            let press = Press::ALL[random.below(3) as usize];
            if p.ask(press, now) {
                assert!(begun.is_empty() || now >= ended + PAUSE);
                begun.push((now, press));
            }
        }
        for w in begun.windows(MOST + 1) {
            assert!(w[MOST].0 - w[0].0 >= WINDOW);
        }
        assert!(begun.len() > 300, "{}", begun.len());
    }
}
