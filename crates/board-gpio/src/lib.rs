//! The power and reset buttons of the attached computer, and its power light, on lines of a GPIO chip. For boards on which the owner
//! connects them, such as a Raspberry Pi. Everything here is from the public documentation of the kernel.
//!
//! The kernel gives lines to one user at a time, and they keep their level as long as that one has them. So the starting process takes
//! them and gives a copy to the role that presses. When that role is killed, the starting process still has the lines and lets go.

mod chip;
mod key;
mod touch;

use std::fs::{File, OpenOptions};
use std::io;
use std::ops::RangeInclusive;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant};

use gluur_core::board::PowerButtons;
use gluur_core::power::{Button, Computer, Light};

pub use chip::REQUESTS;
use chip::{Line, Lines};
pub use key::{ButtonAt, open_key};
pub use touch::open_touch;

/// Where something is connected: `23`, or `23:low` if a low level means "pressed" or "lit".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pin {
    pub number: u32,
    pub low: bool,
}

impl FromStr for Pin {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        let (number, low) = match s.strip_suffix(":low") {
            Some(n) => (n, true),
            None => (s, false),
        };
        if number.is_empty() || number.len() > 4 || !number.bytes().all(|b| b.is_ascii_digit()) {
            return Err(());
        }
        let number = number.parse().map_err(|_| ())?;
        Ok(Pin { number, low })
    }
}

/// What the owner has connected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pins {
    pub power: Option<Pin>,
    pub reset: Option<Pin>,
    pub light: Option<Pin>,
}

impl Pins {
    fn named(&self) -> impl Iterator<Item = (&'static str, bool, Pin)> {
        let all = [
            ("the power button", true, self.power),
            ("the reset button", true, self.reset),
            ("the power light", false, self.light),
        ];
        all.into_iter()
            .filter_map(|(name, output, pin)| Some((name, output, pin?)))
    }

    pub fn is_empty(&self) -> bool {
        self.named().next().is_none()
    }

    /// Whether one of them is connected to this pin.
    pub fn uses(&self, number: u32) -> bool {
        self.named().any(|(_, _, pin)| pin.number == number)
    }

    fn check(&self, header: &Header) -> Result<(), String> {
        for (i, (name, _, pin)) in self.named().enumerate() {
            if !header.pins.contains(&pin.number) {
                return Err(format!(
                    "GPIO {} for {name} is not on the header; it must be from {} to {}",
                    pin.number,
                    header.pins.start(),
                    header.pins.end()
                ));
            }
            if let Some((other, ..)) = self.named().take(i).find(|o| o.2.number == pin.number) {
                let n = pin.number;
                return Err(format!("GPIO {n} is given for {other} and for {name}"));
            }
        }
        Ok(())
    }

    /// Which buttons may be down while no program holds their pins: the resting level presses them.
    fn down_at_rest(&self, header: &Header) -> Vec<String> {
        self.named()
            .filter(|(_, output, pin)| *output && header.high_at_rest.contains(&pin.number) != pin.low)
            .map(|(name, _, pin)| {
                format!(
                    "GPIO {} rests at a {} level, so {name} may be down while this program does not run, also while the device starts",
                    pin.number,
                    if pin.low { "low" } else { "high" },
                )
            })
            .collect()
    }
}

/// How long to wait for lines that another process of ours still has.
const ENDING: Duration = Duration::from_secs(3);

/// The connector of a board.
pub struct Header {
    /// The labels of the chips that can have it. The numbers of the chips change with the kernel.
    pub chips: &'static [&'static str],
    /// The numbers that the owner may use. They are those of the lines on the chip too.
    pub pins: RangeInclusive<u32>,
    /// These have a high level while nobody uses them, and the others a low one.
    pub high_at_rest: RangeInclusive<u32>,
}

fn find(folder: &Path, labels: &[&str]) -> io::Result<(PathBuf, File, u32)> {
    let mut seen = Vec::new();
    let mut paths: Vec<PathBuf> = std::fs::read_dir(folder)?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str());
            name.is_some_and(|n| n.starts_with("gpiochip"))
        })
        .collect();
    paths.sort();
    for path in paths {
        let file = OpenOptions::new().read(true).write(true).open(&path);
        let info = file.and_then(|f| chip::chip(&f).map(|(label, lines)| (f, label, lines)));
        match info {
            Ok((f, label, lines)) if labels.contains(&label.as_str()) => {
                return Ok((path, f, lines));
            }
            Ok((_, label, _)) => seen.push(label),
            Err(e) => seen.push(format!("{}: {e}", path.display())),
        }
    }
    let seen = if seen.is_empty() {
        "none".into()
    } else {
        seen.join(", ")
    };
    Err(io::Error::other(format!(
        "there is no GPIO chip {}; found: {seen}",
        labels.join(" or ")
    )))
}

/// Takes these lines, all or none. An error says what is wrong, with the names of what they are for.
fn take(header: &Header, chip: Option<&str>, wanted: &[(&str, Line)]) -> io::Result<Lines> {
    let labels = chip.as_slice();
    let labels = if labels.is_empty() {
        header.chips
    } else {
        labels
    };
    let (path, file, lines) = find(Path::new("/dev"), labels)?;
    for (name, line) in wanted {
        let n = line.number;
        if n >= lines {
            let text = format!(
                "GPIO {n} for {name} does not exist: {} has {lines}",
                path.display()
            );
            return Err(io::Error::other(text));
        }
        // The last processes of the server before us may still be ending, for example after an update.
        let end = Instant::now() + ENDING;
        while chip::user(&file, n)?.as_deref() == Some(chip::US) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        if let Some(user) = chip::user(&file, n)? {
            let user = if user.is_empty() {
                "something".into()
            } else {
                format!("\"{user}\"")
            };
            let text = format!("GPIO {n} for {name} is in use by {user}");
            return Err(io::Error::new(io::ErrorKind::ResourceBusy, text));
        }
    }
    let wanted: Vec<Line> = wanted.iter().map(|w| w.1).collect();
    Lines::take(&file, &wanted)
        .map_err(|e| io::Error::new(e.kind(), format!("cannot use the GPIO lines: {e}")))
}

/// A line of the board itself that must have one level while the server runs.
#[derive(Debug, Clone, Copy)]
pub struct Fixed {
    pub name: &'static str,
    pub number: u32,
    pub high: bool,
}

/// Lines that keep their levels as long as this exists.
pub struct Held(#[allow(dead_code)] Lines);

/// Takes these lines, all or none, with their levels from the first moment.
pub fn hold(header: &Header, chip: Option<&str>, fixed: &[Fixed]) -> io::Result<Held> {
    let wanted: Vec<(&str, Line)> = fixed
        .iter()
        .map(|f| {
            // An output begins with "not pressed", and with `low` that is the high level.
            let line = Line {
                number: f.number,
                low: f.high,
                output: true,
                edges: false,
            };
            (f.name, line)
        })
        .collect();
    take(header, chip, &wanted).map(Held)
}

/// Whether something gives this line a level. Asking changes nothing.
pub fn is_driven(header: &Header, chip: Option<&str>, number: u32) -> io::Result<bool> {
    let labels = chip.as_slice();
    let labels = if labels.is_empty() {
        header.chips
    } else {
        labels
    };
    let (_, file, _) = find(Path::new("/dev"), labels)?;
    chip::is_driven(&file, number)
}

/// Our lines, in the order of [`Pins::named`].
pub struct Buttons {
    lines: Lines,
    power: Option<u64>,
    reset: Option<u64>,
    light: Option<u64>,
    says: Light,
}

impl Buttons {
    /// Takes the lines, with both buttons up from the first moment. `chip` is another label than those of the header, for tests.
    /// An error says why there are no buttons, and then no line was changed.
    pub fn open(pins: &Pins, header: &Header, chip: Option<&str>) -> io::Result<Self> {
        pins.check(header).map_err(io::Error::other)?;
        for text in pins.down_at_rest(header) {
            gluur_core::log!("start: {text}");
        }
        let wanted: Vec<(&str, Line)> = pins
            .named()
            .map(|(name, output, pin)| {
                let line = Line {
                    number: pin.number,
                    low: pin.low,
                    output,
                    edges: false,
                };
                (name, line)
            })
            .collect();
        let lines = take(header, chip, &wanted)?;
        Ok(Buttons::with(lines, pins))
    }

    /// From [`PowerButtons::share`] of another process with the same options.
    pub fn from_fd(fd: OwnedFd, pins: &Pins) -> Self {
        Buttons::with(Lines::from_fd(fd), pins)
    }

    fn with(lines: Lines, pins: &Pins) -> Self {
        let mut next = 1;
        let mut bit = |pin: Option<Pin>| {
            pin.map(|_| {
                let this = next;
                next <<= 1;
                this
            })
        };
        Buttons {
            power: bit(pins.power),
            reset: bit(pins.reset),
            light: bit(pins.light),
            lines,
            says: Light::default(),
        }
    }

    fn both(&self) -> u64 {
        self.power.unwrap_or(0) | self.reset.unwrap_or(0)
    }
}

impl PowerButtons for Buttons {
    fn set(&mut self, button: Button, down: bool) -> io::Result<()> {
        let (this, other) = match button {
            Button::Power => (self.power, self.reset),
            Button::Reset => (self.reset, self.power),
        };
        let Some(this) = this else {
            // To let go of what is not there is fine.
            return if down {
                Err(io::Error::other("this button is not connected"))
            } else {
                Ok(())
            };
        };
        if down
            && let Some(other) = other
            && self.lines.get(other)? != 0
        {
            return Err(io::Error::other("the other button is down"));
        }
        self.lines.set(if down { this } else { 0 }, this)
    }

    fn has(&self, button: Button) -> bool {
        match button {
            Button::Power => self.power.is_some(),
            Button::Reset => self.reset.is_some(),
        }
    }

    fn release(&mut self) -> io::Result<()> {
        match self.both() {
            0 => Ok(()),
            both => self.lines.set(0, both),
        }
    }

    fn is_down(&self) -> io::Result<bool> {
        match self.both() {
            0 => Ok(false),
            both => Ok(self.lines.get(both)? != 0),
        }
    }

    fn computer(&mut self, now: Instant) -> Computer {
        match self.light.map(|l| self.lines.get(l)) {
            Some(Ok(lit)) => self.says.note(lit != 0, now),
            _ => Computer::Unknown,
        }
    }

    fn share(&self) -> io::Result<Option<OwnedFd>> {
        self.lines.copy().map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: Header = Header {
        chips: &["one", "two"],
        pins: 2..=27,
        high_at_rest: 0..=8,
    };

    fn pins(power: &str, reset: &str, light: &str) -> Pins {
        let pin = |s: &str| (!s.is_empty()).then(|| s.parse().unwrap());
        Pins {
            power: pin(power),
            reset: pin(reset),
            light: pin(light),
        }
    }

    #[test]
    fn a_pin_is_a_number_and_perhaps_low() {
        let pin = |number, low| Ok(Pin { number, low });
        assert_eq!("23".parse(), pin(23, false));
        assert_eq!("4:low".parse(), pin(4, true));
        for bad in [
            "", ":low", "low", "-1", "+1", " 1", "1 ", "23:", "23:high", "23:LOW", "99999", "0x17",
        ] {
            assert!(bad.parse::<Pin>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn wrong_pins_are_named() {
        assert!(pins("", "", "").is_empty());
        for good in [
            pins("23", "27", "24"),
            pins("2", "", ""),
            pins("", "", "27:low"),
        ] {
            assert_eq!(good.check(&HEADER), Ok(()));
            assert!(!good.is_empty());
        }
        for (bad, says) in [
            (
                pins("23", "23", ""),
                "GPIO 23 is given for the power button and for the reset button",
            ),
            (
                pins("23", "27", "27:low"),
                "GPIO 27 is given for the reset button and for the power light",
            ),
            (pins("28", "", ""), "GPIO 28 for the power button"),
            (pins("", "1", ""), "GPIO 1 for the reset button"),
        ] {
            let e = bad.check(&HEADER).unwrap_err();
            assert!(e.contains(says), "{e}");
        }
    }

    #[test]
    fn it_says_which_button_may_be_down_without_us() {
        assert!(pins("23", "27", "5").down_at_rest(&HEADER).is_empty());
        assert!(pins("5:low", "9", "").down_at_rest(&HEADER).is_empty());
        let says = pins("8", "9:low", "").down_at_rest(&HEADER);
        assert!(says[0].contains("GPIO 8 rests at a high") && says[0].contains("power button"));
        assert!(says[1].contains("GPIO 9 rests at a low") && says[1].contains("reset button"));
    }

    #[test]
    fn the_bits_follow_the_order_of_the_request() {
        let null = || File::open("/dev/null").unwrap().into();
        let b = Buttons::from_fd(null(), &pins("", "27", "24"));
        assert_eq!((b.power, b.reset, b.light), (None, Some(1), Some(2)));
        assert!(!b.has(Button::Power) && b.has(Button::Reset));
        let mut b = Buttons::from_fd(null(), &pins("", "", "24"));
        // Nothing to let go of, and nothing that could be pressed.
        b.release().unwrap();
        b.set(Button::Power, false).unwrap();
        assert!(b.set(Button::Power, true).is_err());
        assert!(!b.is_down().unwrap());
        // A light that cannot be read says nothing.
        assert_eq!(b.computer(Instant::now()), Computer::Unknown);
    }
}
