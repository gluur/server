//! The power extension of the GL.iNet Comet, the GL-ATXPC: a small board with its own USB cable that presses the power and reset buttons
//! of a computer and sees its power light. `notes/extension-boards.md` says where each fact about it comes from.
//!
//! It times each press itself. So a press ends also when our program does not run any more, and nobody has to watch it. But a press cannot
//! be cut short either.

#[cfg(test)]
mod simulated;

use std::fs::File;
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use board_jetkvm::port::{self, Lines};
use gluur_core::board::PowerButtons;
use gluur_core::power::{Button, Computer, Press};
use rustix::fs::OFlags;

/// Its number on USB.
const VENDOR: &str = "1209";
const PRODUCT: &str = "c550";
/// Where Linux lists the serial lines.
const LINES: &str = "/sys/class/tty";

const ASK: &str = "GET_POWER_STATE";
/// It repeats each command after this, before the answer.
const HEARD: &str = "RCV: ";

/// How often to ask for the light.
const EVERY: Duration = Duration::from_secs(1);
/// After this time without an answer nothing is known.
const SILENT: Duration = Duration::from_millis(3500);

/// The device nodes of all extensions that are plugged in. This only reads what Linux knows, and sends nothing to any device.
fn find(lines: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(lines)?.flatten() {
        let name = entry.file_name();
        if !name.to_str().is_some_and(|n| n.starts_with("ttyACM")) {
            continue;
        }
        // `device` is the interface, and the folder above it is the USB device.
        let Ok(interface) = entry.path().join("device").canonicalize() else {
            continue;
        };
        let is = |file: &str, what: &str| {
            let text = interface
                .parent()
                .map(|d| std::fs::read_to_string(d.join(file)));
            matches!(text, Some(Ok(t)) if t.trim().eq_ignore_ascii_case(what))
        };
        if is("idVendor", VENDOR) && is("idProduct", PRODUCT) {
            found.push(Path::new("/dev").join(name));
        }
    }
    found.sort();
    Ok(found)
}

/// Understands what the board says.
#[derive(Debug, Default)]
struct Answers {
    /// The next line is the state of the light.
    expected: bool,
}

/// The light, as the board sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Light {
    Dark,
    Lit,
    Blinks,
}

impl Answers {
    fn read(&mut self, line: &str) -> Option<Light> {
        if let Some(command) = line.strip_prefix(HEARD) {
            self.expected = command.trim_end() == ASK;
            return None;
        }
        // Other answers can be a number too, such as that to the question for the serial number.
        if !std::mem::take(&mut self.expected) {
            return None;
        }
        match line.trim_end() {
            "0" => Some(Light::Dark),
            "1" => Some(Light::Lit),
            "2" => Some(Light::Blinks),
            _ => None,
        }
    }
}

fn command(press: Press) -> String {
    match press {
        Press::Short => "POWER_SW".into(),
        Press::Long => format!("POWER_SW_FORCE {}", press.time().as_millis()),
        Press::Reset => "POWER_RESET".into(),
    }
}

/// Sends one command, complete or as an error.
///
/// The other boards get an empty line first. Not this one: it would complete a command that another program left there half written, and one
/// command of this board starts its loader.
fn send(mut line: &File, command: &str) -> io::Result<()> {
    let text = format!("{command}\n");
    match line.write(text.as_bytes())? {
        n if n == text.len() => Ok(()),
        _ => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "the power extension takes no more",
        )),
    }
}

pub struct Buttons {
    line: File,
    /// It was found by its number on USB, so it can be found again.
    found: bool,
    text: Lines,
    answers: Answers,
    asked: Option<Instant>,
    last: Option<(Light, Instant)>,
    /// The light was on at some time, so it is connected.
    exists: bool,
}

impl Buttons {
    /// Finds the extension and asks for the light, which presses nothing. An error says why there are no buttons.
    pub fn open() -> io::Result<Self> {
        match find(Path::new(LINES))?.as_slice() {
            [one] => Ok(Buttons {
                found: true,
                ..Self::open_at(one)?
            }),
            [] => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no power extension is plugged in",
            )),
            // They can belong to different computers.
            _ => Err(io::Error::other(
                "there are several power extensions, and nobody can say which one is for this computer",
            )),
        }
    }

    /// The caller knows that it is one.
    pub fn open_at(path: &Path) -> io::Result<Self> {
        let named = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", path.display()));
        let line = port::open(path, OFlags::RDWR).map_err(named)?;
        port::forget_unread(&line).map_err(named)?;
        let mut b = Self::with(line);
        let end = Instant::now() + SILENT;
        while b.light(Instant::now()).map_err(named)?.is_none() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let text = format!("{}: the power extension does not answer", path.display());
                return Err(io::Error::new(io::ErrorKind::NotFound, text));
            }
            port::wait(&b.line, left.min(EVERY))?;
        }
        Ok(b)
    }

    /// From [`PowerButtons::share`] of the process that opened it. That process does not use it any more.
    pub fn from_fd(fd: OwnedFd) -> Self {
        Self::with(fd.into())
    }

    fn with(line: File) -> Self {
        Buttons {
            line,
            found: false,
            text: Lines::default(),
            answers: Answers::default(),
            asked: None,
            last: None,
            exists: false,
        }
    }

    /// The newest answer, if it is not too old. Asks again when it is time.
    fn light(&mut self, now: Instant) -> io::Result<Option<Light>> {
        let (answers, last) = (&mut self.answers, &mut self.last);
        self.text.read(&self.line, |line| {
            if let Some(l) = answers.read(line) {
                *last = Some((l, now));
            }
        })?;
        if self.asked.is_none_or(|t| now >= t + EVERY) {
            self.asked = Some(now);
            send(&self.line, ASK)?;
        }
        let fresh = |(_, t): &(Light, Instant)| now < *t + SILENT;
        Ok(self.last.filter(fresh).map(|(l, _)| l))
    }
}

impl PowerButtons for Buttons {
    fn press(&mut self, press: Press) -> io::Result<()> {
        send(&self.line, &command(press))
    }

    /// A button comes up by itself, so to let go of it is fine at any time.
    fn set(&mut self, _button: Button, down: bool) -> io::Result<()> {
        if down {
            let text = "the power extension only takes complete presses";
            return Err(io::Error::new(io::ErrorKind::Unsupported, text));
        }
        Ok(())
    }

    fn share(&self) -> io::Result<Option<OwnedFd>> {
        // It may have been pulled out and plugged in again since the last role, and then our line leads nowhere.
        if self.found
            && let [one] = find(Path::new(LINES))?.as_slice()
            && let Ok(line) = port::open(one, OFlags::RDWR)
        {
            return Ok(Some(line.into()));
        }
        self.line.try_clone().map(|l| Some(l.into()))
    }

    fn computer(&mut self, now: Instant) -> Computer {
        let Ok(Some(light)) = self.light(now) else {
            return Computer::Unknown;
        };
        self.exists |= light != Light::Dark;
        match light {
            Light::Lit => Computer::On,
            Light::Blinks => Computer::Blinking,
            Light::Dark if self.exists => Computer::Off,
            // Perhaps nobody connected it.
            Light::Dark => Computer::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulated::{Board, soon};

    #[test]
    fn only_the_answer_to_our_question_counts() {
        let mut a = Answers::default();
        let mut all = |lines: &[&str]| lines.iter().filter_map(|l| a.read(l)).collect::<Vec<_>>();
        assert_eq!(all(&["RCV: GET_POWER_STATE", "1"]), [Light::Lit]);
        assert_eq!(all(&["RCV: GET_POWER_STATE", "0"]), [Light::Dark]);
        assert_eq!(all(&["RCV: GET_POWER_STATE", "2"]), [Light::Blinks]);
        assert_eq!(all(&["1"]), []);
        assert_eq!(all(&["RCV: GET_SN", "1"]), []);
        assert_eq!(all(&["RCV: GET_POWER_STATE", "7", "1"]), []);
        assert_eq!(all(&["RCV: GET_POWER_STATE", "RCV: POWER_SW", "1"]), []);
    }

    #[test]
    fn each_press_is_one_command_with_its_whole_time() {
        assert_eq!(command(Press::Short), "POWER_SW");
        assert_eq!(command(Press::Long), "POWER_SW_FORCE 6000");
        assert_eq!(command(Press::Reset), "POWER_RESET");
    }

    #[test]
    fn a_press_arrives_and_opening_presses_nothing() {
        let board = Board::new();
        let mut b = Buttons::open_at(board.path()).unwrap();
        assert_eq!(board.pressed(), Vec::<String>::new());
        for (press, n) in Press::ALL.into_iter().zip(1..) {
            b.press(press).unwrap();
            soon(|| board.pressed().len() == n);
            b.set(press.button(), false).unwrap();
            b.release().unwrap();
            assert!(b.set(press.button(), true).is_err());
        }
        let all = ["POWER_SW", "POWER_SW_FORCE 6000", "POWER_RESET"];
        assert_eq!(board.pressed(), all);
    }

    #[test]
    fn half_a_command_of_another_program_never_starts_the_loader() {
        let board = Board::new();
        let other = port::open(board.path(), OFlags::RDWR).unwrap();
        rustix::io::write(&other, b"UPDATE").unwrap();
        // Our first question is lost with it, and the second one is answered.
        let _b = Buttons::open_at(board.path()).unwrap();
        assert!(!board.was_updated());
    }

    #[test]
    fn the_input_role_gets_the_line() {
        let board = Board::new();
        let start = Buttons::open_at(board.path()).unwrap();
        let mut role = Buttons::from_fd(start.share().unwrap().unwrap());
        role.press(Press::Reset).unwrap();
        soon(|| board.pressed() == ["POWER_RESET"]);
        board.light(1);
        soon(|| role.computer(Instant::now()) == Computer::On);
        // The board ends the press, so there is nothing to watch.
        assert!(!start.is_down().unwrap());
    }

    #[test]
    fn the_light_says_whether_the_computer_is_on() {
        let board = Board::new();
        let mut b = Buttons::open_at(board.path()).unwrap();
        // Dark from the start: perhaps the light is not connected.
        assert_eq!(b.computer(Instant::now()), Computer::Unknown);
        for (light, says) in [
            (1, Computer::On),
            (2, Computer::Blinking),
            (0, Computer::Off),
        ] {
            board.light(light);
            soon(|| b.computer(Instant::now()) == says);
        }
        board.pull_out();
        soon(|| b.computer(Instant::now()) == Computer::Unknown);
    }

    #[test]
    fn a_silent_device_is_an_error_and_no_wait_without_end() {
        let board = Board::new();
        board.pull_out();
        let before = Instant::now();
        let error = Buttons::open_at(board.path()).err().unwrap();
        assert!(error.to_string().contains("does not answer"), "{error}");
        assert!(before.elapsed() < SILENT * 2);
        assert!(Buttons::open_at(Path::new("/dev/not-there")).is_err());
    }

    #[test]
    fn only_devices_with_the_right_number_are_found() {
        let top = std::env::temp_dir().join(format!("gluur-usb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let lines = top.join("tty");
        for (name, vendor, product) in [
            ("ttyACM0", "1209", "0001"),
            ("ttyACM1", "1209", "C550"),
            ("ttyACM2", "2341", "c550"),
            ("ttyS0", "1209", "c550"),
        ] {
            let usb = top.join(name);
            std::fs::create_dir_all(usb.join("interface")).unwrap();
            std::fs::write(usb.join("idVendor"), format!("{vendor}\n")).unwrap();
            std::fs::write(usb.join("idProduct"), format!("{product}\n")).unwrap();
            std::fs::create_dir_all(lines.join(name)).unwrap();
            let to = lines.join(name).join("device");
            std::os::unix::fs::symlink(usb.join("interface"), to).unwrap();
        }
        // Without a USB device behind it.
        std::fs::create_dir_all(lines.join("ttyACM9")).unwrap();
        assert_eq!(find(&lines).unwrap(), [Path::new("/dev/ttyACM1")]);
        std::fs::remove_dir_all(&top).unwrap();
    }
}
