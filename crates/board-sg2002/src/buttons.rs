//! The power and reset buttons of the attached computer, and its power light. From `s8-host-control.md`, 2 and 3.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use gluur_core::board::PowerButtons;
use gluur_core::power::{Button, Computer, Light};

/// The chip with all three lines. The kernel numbers its chips as it likes, so only the label says which one it is.
const CHIP: &str = "3020000.gpio";
/// The numbers of the lines on that chip.
const POWER: u32 = 23;
const RESET: u32 = 25;
/// 0 is on.
const LIGHT: u32 = 24;

/// Where the system says what this device is, and where its lines are.
pub struct Places {
    /// The folder with `chip0`, `chip1` and so on.
    pub chips: PathBuf,
    pub kind: PathBuf,
}

impl Default for Places {
    fn default() -> Self {
        Places {
            chips: "/sys/class/gpio".into(),
            kind: "/etc/kvm/hw".into(),
        }
    }
}

/// The lines were set up by the system. We never do that, and we never write to anything that is not an output already.
pub struct Buttons {
    power: File,
    reset: File,
    light: Option<File>,
    /// Why there is no light, until it was said.
    no_light: Option<io::Error>,
    says: Light,
}

/// The folder of our chip. Never another one: its lines could do anything.
fn chip(chips: &Path) -> io::Result<PathBuf> {
    let failed = |e: io::Error| {
        let text = format!("no GPIO chip {CHIP}, {}: {e}", chips.display());
        io::Error::new(e.kind(), text)
    };
    let mut found = None;
    for entry in fs::read_dir(chips).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        // Not `gpiochip512`, which has a label too but no lines.
        let name = entry.file_name();
        let number = name.to_str().and_then(|n| n.strip_prefix("chip"));
        if number.is_none_or(|n| n.parse::<u32>().is_err()) {
            continue;
        }
        let label = fs::read_to_string(entry.path().join("label"));
        if label.is_ok_and(|l| l.trim() == CHIP) && found.replace(entry.path()).is_some() {
            return Err(io::Error::other(format!("two GPIO chips are {CHIP}")));
        }
    }
    found.ok_or_else(|| {
        let text = format!("there is no GPIO chip {CHIP} in {}", chips.display());
        io::Error::new(io::ErrorKind::NotFound, text)
    })
}

fn line(chip: &Path, number: u32, what: &str, direction: &str) -> io::Result<File> {
    let folder = chip.join(format!("gpio{number}"));
    let failed = |e: io::Error| {
        let text = format!("line {number} of {CHIP} for the {what} is not set up: {e}");
        io::Error::new(e.kind(), text)
    };
    let is = fs::read_to_string(folder.join("direction")).map_err(failed)?;
    if is.trim() != direction {
        let text =
            format!("line {number} of {CHIP} for the {what} is not set up as \"{direction}\"");
        return Err(io::Error::other(text));
    }
    let write = direction == "out";
    OpenOptions::new()
        .read(true)
        .write(write)
        .open(folder.join("value"))
        .map_err(failed)
}

fn level(f: &File) -> io::Result<bool> {
    let mut b = [0; 1];
    f.read_exact_at(&mut b, 0)?;
    match b[0] {
        b'0' => Ok(false),
        b'1' => Ok(true),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

fn set(f: &mut File, down: bool) -> io::Result<()> {
    f.seek(SeekFrom::Start(0))?;
    f.write_all(if down { b"1" } else { b"0" })
}

impl Buttons {
    /// Opens the lines and lets go of both buttons. An error says why this device has no buttons for us.
    pub fn open(places: &Places, board: &str) -> io::Result<Self> {
        let wanted = match board {
            "nanokvm-cube" => "beta",
            "nanokvm-pcie" => "pcie",
            _ => return Err(io::Error::other("this board has no known buttons")),
        };
        // On the type "alpha" one of these lines is an input that somebody else drives.
        let kind = fs::read_to_string(&places.kind).map_err(|e| {
            let text = format!(
                "the type of the device is not known, {}: {e}",
                places.kind.display()
            );
            io::Error::new(e.kind(), text)
        })?;
        if kind.trim() != wanted {
            return Err(io::Error::other(format!(
                "the device says it is \"{}\", not \"{wanted}\"",
                kind.trim().escape_default()
            )));
        }
        let chip = chip(&places.chips)?;
        let power = line(&chip, POWER, "power button", "out")?;
        let reset = line(&chip, RESET, "reset button", "out")?;
        let (light, no_light) = match line(&chip, LIGHT, "power light", "in") {
            Ok(f) => (Some(f), None),
            Err(e) => (None, Some(e)),
        };
        let mut b = Buttons {
            power,
            reset,
            light,
            no_light,
            says: Light::default(),
        };
        b.release()?;
        Ok(b)
    }
}

impl PowerButtons for Buttons {
    fn set(&mut self, button: Button, down: bool) -> io::Result<()> {
        let (this, other) = match button {
            Button::Power => (&mut self.power, &self.reset),
            Button::Reset => (&mut self.reset, &self.power),
        };
        if down && level(other)? {
            return Err(io::Error::other("the other button is down"));
        }
        set(this, down)
    }

    fn release(&mut self) -> io::Result<()> {
        let results = [set(&mut self.power, false), set(&mut self.reset, false)];
        results.into_iter().collect()
    }

    fn is_down(&self) -> io::Result<bool> {
        Ok(level(&self.power)? || level(&self.reset)?)
    }

    fn computer(&mut self, now: Instant) -> Computer {
        // Here, because only the input role asks. The starting process opens the lines too.
        if let Some(e) = self.no_light.take() {
            gluur_core::log!("input: no power light: {e}");
        }
        match self.light.as_ref().map(level) {
            Some(Ok(level)) => self.says.note(!level, now),
            _ => Computer::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Ordinary files instead of lines. Our chip is `chip7`, and `chip0` is another one with the same lines.
    struct Fake(PathBuf);

    impl Fake {
        fn new(name: &str, kind: &str) -> Self {
            let id = std::process::id();
            let d = std::env::temp_dir().join(format!("gluur-lines-{name}-{id}"));
            let _ = fs::remove_dir_all(&d);
            for (chip, label) in [("chip0", "3021000.gpio\n"), ("chip7", "3020000.gpio\n")] {
                for (n, direction, value) in [
                    (23, "out\n", "1\n"),
                    (25, "out\n", "1\n"),
                    (24, "in\n", "0\n"),
                ] {
                    let l = d.join(format!("{chip}/gpio{n}"));
                    fs::create_dir_all(&l).unwrap();
                    fs::write(l.join("direction"), direction).unwrap();
                    fs::write(l.join("value"), value).unwrap();
                }
                fs::write(d.join(chip).join("label"), label).unwrap();
            }
            fs::write(d.join("hw"), kind).unwrap();
            Fake(d)
        }

        fn open(&self, board: &str) -> io::Result<Buttons> {
            let places = Places {
                chips: self.0.clone(),
                kind: self.0.join("hw"),
            };
            Buttons::open(&places, board)
        }

        fn write(&self, line: &str, text: &str) {
            fs::write(self.0.join(line), text).unwrap();
        }

        fn levels(&self) -> [u8; 2] {
            self.levels_of("chip7")
        }

        fn levels_of(&self, chip: &str) -> [u8; 2] {
            [23, 25]
                .map(|n| fs::read(self.0.join(format!("{chip}/gpio{n}/value"))).unwrap()[0] - b'0')
        }

        /// Why it does not open, and that nothing was touched.
        fn refuses(&self) -> String {
            let e = self.open("nanokvm-pcie").err().unwrap().to_string();
            assert_eq!(self.levels_of("chip0"), [1, 1], "{e}");
            e
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn both_are_let_go_at_the_start_and_never_down_together() {
        let f = Fake::new("both", "beta\n");
        let mut b = f.open("nanokvm-cube").unwrap();
        assert_eq!(f.levels(), [0, 0]);
        b.set(Button::Power, true).unwrap();
        assert!(b.set(Button::Reset, true).is_err());
        assert_eq!(f.levels(), [1, 0]);
        assert!(b.is_down().unwrap());
        b.set(Button::Power, false).unwrap();
        b.set(Button::Reset, true).unwrap();
        assert_eq!(f.levels(), [0, 1]);
        b.release().unwrap();
        assert!(!b.is_down().unwrap());
        // 0 is on.
        let t = Instant::now();
        b.computer(t);
        assert_eq!(b.computer(t + Duration::from_secs(3)), Computer::On);
    }

    #[test]
    fn nothing_is_touched_where_the_lines_mean_something_else() {
        for (kind, board) in [
            ("alpha\n", "nanokvm-cube"),
            ("alpha\n", "nanokvm-pcie"),
            ("beta\n", "nanokvm-pcie"),
            ("", "nanokvm-cube"),
            // The Lite has none, whatever the device says.
            ("beta\n", "nanokvm-lite"),
            ("beta\n", "sim"),
        ] {
            let f = Fake::new("other", kind);
            assert!(f.open(board).is_err(), "{kind:?} {board}");
            assert_eq!(f.levels(), [1, 1]);
        }
        let f = Fake::new("no-kind", "beta");
        fs::remove_file(f.0.join("hw")).unwrap();
        assert!(f.open("nanokvm-cube").is_err());
        // Not set up, or only one of them.
        let f = Fake::new("input", "pcie");
        f.write("chip7/gpio25/direction", "in\n");
        let e = f.refuses();
        let text = "line 25 of 3020000.gpio for the reset button is not set up as \"out\"";
        assert_eq!(e, text);
        assert_eq!(f.levels(), [1, 1]);
        fs::remove_dir_all(f.0.join("chip7/gpio23")).unwrap();
        let e = f.refuses();
        let text = "line 23 of 3020000.gpio for the power button is not set up: ";
        assert!(e.starts_with(text), "{e}");
    }

    #[test]
    fn the_label_says_which_chip_it_is() {
        let f = Fake::new("number", "pcie");
        for now in ["chip1", "chip12"] {
            let before = if now == "chip1" { "chip7" } else { "chip1" };
            fs::rename(f.0.join(before), f.0.join(now)).unwrap();
            let mut b = f.open("nanokvm-pcie").unwrap();
            b.set(Button::Power, true).unwrap();
            assert_eq!(f.levels_of(now), [1, 0]);
            assert_eq!(f.levels_of("chip0"), [1, 1]);
        }
    }

    #[test]
    fn no_other_chip_is_taken() {
        let f = Fake::new("label", "pcie");
        let missing = format!("there is no GPIO chip 3020000.gpio in {}", f.0.display());
        for label in ["3020000.gpio2\n", "13020000.gpio\n", "gpio\n", ""] {
            f.write("chip7/label", label);
            assert_eq!(f.refuses(), missing, "{label:?}");
            assert_eq!(f.levels(), [1, 1]);
        }
        // The old kind of folder, and one that is no chip.
        f.write("chip7/label", "3020000.gpio\n");
        for name in ["gpiochip480", "chip", "chips"] {
            fs::rename(f.0.join("chip7"), f.0.join(name)).unwrap();
            assert_eq!(f.refuses(), missing, "{name}");
            fs::rename(f.0.join(name), f.0.join("chip7")).unwrap();
        }
        f.write("chip0/label", "3020000.gpio\n");
        assert_eq!(f.refuses(), "two GPIO chips are 3020000.gpio");
        assert_eq!(f.levels(), [1, 1]);
        fs::remove_file(f.0.join("chip0/label")).unwrap();
        assert!(f.open("nanokvm-pcie").is_ok());
        let places = Places {
            chips: f.0.join("nothing"),
            kind: f.0.join("hw"),
        };
        let e = Buttons::open(&places, "nanokvm-pcie").err().unwrap();
        assert!(
            e.to_string().starts_with("no GPIO chip 3020000.gpio, "),
            "{e}"
        );
    }

    #[test]
    fn without_the_light_the_buttons_work() {
        let f = Fake::new("light", "pcie");
        fs::remove_dir_all(f.0.join("chip7/gpio24")).unwrap();
        let mut b = f.open("nanokvm-pcie").unwrap();
        let e = b.no_light.as_ref().unwrap().to_string();
        let text = "line 24 of 3020000.gpio for the power light is not set up: ";
        assert!(e.starts_with(text), "{e}");
        assert_eq!(b.computer(Instant::now()), Computer::Unknown);
        assert!(b.no_light.is_none(), "it is said only once");
        b.set(Button::Power, true).unwrap();
        assert_eq!(f.levels(), [1, 0]);
    }
}
