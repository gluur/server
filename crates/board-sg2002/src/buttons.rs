//! The power and reset buttons of the attached computer, and its power light. From `s8-host-control.md`, 2 and 3.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use gluur_core::board::PowerButtons;
use gluur_core::power::{Button, Computer, Light};

const POWER: u32 = 503;
const RESET: u32 = 505;
/// 0 is on.
const LIGHT: u32 = 504;

/// Where the system says what this device is, and where its lines are.
pub struct Places {
    pub lines: PathBuf,
    pub kind: PathBuf,
}

impl Default for Places {
    fn default() -> Self {
        Places {
            lines: "/sys/class/gpio".into(),
            kind: "/etc/kvm/hw".into(),
        }
    }
}

/// The lines were set up by the system. We never do that, and we never write to anything that is not an output already.
pub struct Buttons {
    power: File,
    reset: File,
    light: Option<File>,
    says: Light,
}

fn line(folder: &Path, number: u32, direction: &str) -> io::Result<File> {
    let folder = folder.join(format!("gpio{number}"));
    let is = fs::read_to_string(folder.join("direction"))
        .map_err(|e| io::Error::new(e.kind(), format!("line {number} is not set up: {e}")))?;
    if is.trim() != direction {
        let text = format!("line {number} is not set up as \"{direction}\"");
        return Err(io::Error::other(text));
    }
    let write = direction == "out";
    OpenOptions::new()
        .read(true)
        .write(write)
        .open(folder.join("value"))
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
        let mut b = Buttons {
            power: line(&places.lines, POWER, "out")?,
            reset: line(&places.lines, RESET, "out")?,
            light: line(&places.lines, LIGHT, "in").ok(),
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

    /// Ordinary files instead of lines.
    struct Fake(PathBuf);

    impl Fake {
        fn new(name: &str, kind: &str) -> Self {
            let id = std::process::id();
            let d = std::env::temp_dir().join(format!("gluur-lines-{name}-{id}"));
            let _ = fs::remove_dir_all(&d);
            for (n, direction, value) in [
                (503, "out\n", "1\n"),
                (505, "out\n", "1\n"),
                (504, "in\n", "0\n"),
            ] {
                let l = d.join(format!("gpio{n}"));
                fs::create_dir_all(&l).unwrap();
                fs::write(l.join("direction"), direction).unwrap();
                fs::write(l.join("value"), value).unwrap();
            }
            fs::write(d.join("hw"), kind).unwrap();
            Fake(d)
        }

        fn open(&self, board: &str) -> io::Result<Buttons> {
            let places = Places {
                lines: self.0.clone(),
                kind: self.0.join("hw"),
            };
            Buttons::open(&places, board)
        }

        fn write(&self, line: &str, text: &str) {
            fs::write(self.0.join(line), text).unwrap();
        }

        fn levels(&self) -> [u8; 2] {
            [503, 505].map(|n| fs::read(self.0.join(format!("gpio{n}/value"))).unwrap()[0] - b'0')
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
        f.write("gpio505/direction", "in\n");
        assert!(f.open("nanokvm-pcie").is_err());
        assert_eq!(f.levels(), [1, 1]);
        fs::remove_dir_all(f.0.join("gpio503")).unwrap();
        let e = f.open("nanokvm-pcie").err().unwrap();
        assert!(e.to_string().contains("503"), "{e}");
    }
}
