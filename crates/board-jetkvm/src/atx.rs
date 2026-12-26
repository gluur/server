//! The ATX board.
//!
//! It does what it is told and has no time limit of its own: a button that is down stays down until somebody says otherwise, also when
//! our program ends. So two processes use it. The starting process reads its reports, which say what the buttons really do, and lets go
//! when the other one does not. The input role gets a line that it can only write to, and copies of the reports. Whatever happens to
//! that role, it cannot hide a button from the starting process.

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gluur_core::board::PowerButtons;
use gluur_core::handoff::{self, ToRole};
use gluur_core::power::{Button, Computer, Light};
use rustix::fs::OFlags;
use rustix::net::{RecvFlags, SendFlags};

use crate::port::{self, Lines};

/// What the board says at each change, and every second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    pub disk_light: bool,
    pub power_light: bool,
    pub reset_down: bool,
    pub power_down: bool,
}

impl Report {
    /// Four digits. A light is on at `0`, because it pulls the input down, and a button is down at `1`.
    pub fn read(line: &str) -> Option<Self> {
        let &[disk, power_light, reset, power] = line.as_bytes() else {
            return None;
        };
        let is = |b: u8, yes: u8| matches!(b, b'0' | b'1').then_some(b == yes);
        Some(Report {
            disk_light: is(disk, b'0')?,
            power_light: is(power_light, b'0')?,
            reset_down: is(reset, b'1')?,
            power_down: is(power, b'1')?,
        })
    }

    fn write(self) -> [u8; 4] {
        let digit = |yes: bool| b'0' + u8::from(yes);
        [
            digit(!self.disk_light),
            digit(!self.power_light),
            digit(self.reset_down),
            digit(self.power_down),
        ]
    }

    fn is_down(self, button: Button) -> bool {
        match button {
            Button::Power => self.power_down,
            Button::Reset => self.reset_down,
        }
    }
}

/// The board sends every second. After this time without a report nothing is known.
const SILENT: Duration = Duration::from_millis(3500);

/// Where the reports come from.
enum Source {
    Board {
        path: PathBuf,
        text: RefCell<Lines>,
        /// Gets copies.
        role: RefCell<Option<OwnedFd>>,
    },
    /// From the process that reads the line.
    Copies(OwnedFd),
}

pub struct Buttons {
    line: File,
    source: Source,
    last: Cell<Option<(Report, Instant)>>,
    says: Light,
}

const RELEASE: [&str; 2] = ["BTN_PWR_OFF", "BTN_RST_OFF"];

impl Buttons {
    /// Lets go of both buttons and waits for the board to answer. An error says why there are no buttons.
    pub fn open(path: &Path) -> io::Result<Self> {
        let named = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", path.display()));
        let line = port::open(path, OFlags::RDWR).map_err(named)?;
        port::forget_unread(&line).map_err(named)?;
        let buttons = Buttons {
            line,
            source: Source::Board {
                path: path.to_owned(),
                text: RefCell::default(),
                role: RefCell::default(),
            },
            last: Cell::new(None),
            says: Light::default(),
        };
        buttons.let_go().map_err(named)?;
        let end = Instant::now() + SILENT;
        while buttons.last.get().is_none() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let text = format!("{}: no ATX board answers", path.display());
                return Err(io::Error::new(io::ErrorKind::NotFound, text));
            }
            port::wait(&buttons.line, left)?;
            buttons.update().map_err(named)?;
        }
        Ok(buttons)
    }

    /// From [`PowerButtons::share`] of the process that opened the board.
    pub fn from_fd(fd: OwnedFd) -> io::Result<Self> {
        let Some(ToRole::Buttons(Some(line))) = handoff::receive_in_role(&fd)? else {
            return Err(io::Error::other("no line for the ATX board"));
        };
        Ok(Buttons {
            line: line.into(),
            source: Source::Copies(fd),
            last: Cell::new(None),
            says: Light::default(),
        })
    }

    fn let_go(&self) -> io::Result<()> {
        // Another process can have filled the line. A role has no right to throw away what others sent, and only its own wishes wait there.
        if let Source::Board { .. } = &self.source {
            port::forget_unsent(&self.line)?;
        }
        port::send(&self.line, &RELEASE)
    }

    /// Reads what has arrived.
    fn update(&self) -> io::Result<()> {
        let note = |r: Report| self.last.set(Some((r, Instant::now())));
        match &self.source {
            Source::Board { text, role, .. } => {
                let mut role = role.borrow_mut();
                text.borrow_mut().read(&self.line, |line| {
                    let Some(report) = Report::read(line) else {
                        return;
                    };
                    note(report);
                    // A role that does not read misses some, and one that is gone needs none.
                    let how = SendFlags::DONTWAIT | SendFlags::NOSIGNAL;
                    if let Some(r) = &*role
                        && let Err(e) = rustix::net::send(r, &report.write(), how)
                        && e != rustix::io::Errno::AGAIN
                    {
                        *role = None;
                    }
                })
            }
            Source::Copies(from) => {
                let mut copy = [0; 5];
                loop {
                    match rustix::net::recv(from, &mut copy, RecvFlags::DONTWAIT) {
                        Ok((0, _)) => return Err(io::ErrorKind::UnexpectedEof.into()),
                        Ok((n, _)) => {
                            let text = std::str::from_utf8(&copy[..n]).unwrap_or("");
                            Report::read(text).into_iter().for_each(note);
                        }
                        Err(rustix::io::Errno::AGAIN) => return Ok(()),
                        Err(rustix::io::Errno::INTR) => {}
                        Err(e) => return Err(e.into()),
                    }
                }
            }
        }
    }

    /// The newest report, if it is not too old.
    pub fn report(&self) -> io::Result<Option<Report>> {
        self.update()?;
        let fresh = |(_, t): &(Report, Instant)| t.elapsed() < SILENT;
        Ok(self.last.get().filter(fresh).map(|(r, _)| r))
    }
}

impl PowerButtons for Buttons {
    fn set(&mut self, button: Button, down: bool) -> io::Result<()> {
        let command = match (button, down) {
            (Button::Power, true) => "BTN_PWR_ON",
            (Button::Power, false) => "BTN_PWR_OFF",
            (Button::Reset, true) => "BTN_RST_ON",
            (Button::Reset, false) => "BTN_RST_OFF",
        };
        if down {
            let Some(now) = self.report()? else {
                return Err(io::Error::other("the ATX board does not answer"));
            };
            let other = Button::ALL.into_iter().find(|b| *b != button);
            if other.is_some_and(|b| now.is_down(b)) {
                return Err(io::Error::other("the other button is down"));
            }
        }
        port::send(&self.line, &[command])
    }

    fn release(&mut self) -> io::Result<()> {
        // A board that was pulled out during a press says nothing new. Its last report must not count for ever.
        if self.last.get().is_some_and(|(_, t)| t.elapsed() >= SILENT) {
            self.last.set(None);
        }
        self.let_go()
    }

    fn share(&self) -> io::Result<Option<OwnedFd>> {
        let Source::Board { path, role, .. } = &self.source else {
            return Ok(None);
        };
        let (ours, theirs) = handoff::pair()?;
        let line = port::only_write(path)?;
        handoff::send_to_role(&ours, ToRole::Buttons(Some(line)))?;
        // Otherwise a press would fail until the next report comes.
        if let Some(r) = self.report()? {
            rustix::net::send(&ours, &r.write(), SendFlags::DONTWAIT | SendFlags::NOSIGNAL)?;
        }
        *role.borrow_mut() = Some(ours);
        Ok(Some(theirs))
    }

    /// As the board says. If it stopped answering while a button was down, that still counts as down.
    fn is_down(&self) -> io::Result<bool> {
        self.update()?;
        let last = self.last.get();
        Ok(last.is_some_and(|(r, _)| r.power_down || r.reset_down))
    }

    fn computer(&mut self, now: Instant) -> Computer {
        match self.report() {
            Ok(Some(r)) => self.says.note(r.power_light, now),
            _ => {
                self.says = Light::default();
                Computer::Unknown
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulated::{Board, soon};

    #[test]
    fn a_report_is_four_digits() {
        let r = Report::read("1001").unwrap();
        assert!(!r.disk_light && r.power_light && !r.reset_down && r.power_down);
        for n in 0..16 {
            let text = format!("{n:04b}");
            assert_eq!(Report::read(&text).unwrap().write(), text.as_bytes());
        }
        for bad in ["", "110", "11000", "1102", "110a", " 110", "1;12.0;0;0;0"] {
            assert_eq!(Report::read(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_buttons_go_down_and_up() {
        let board = Board::atx();
        let mut b = Buttons::open(board.path()).unwrap();
        assert!(!b.is_down().unwrap());
        for button in Button::ALL {
            b.set(button, true).unwrap();
            soon(|| b.is_down().unwrap());
            let r = b.report().unwrap().unwrap();
            assert_eq!(r.power_down, button == Button::Power);
            assert_eq!(r.reset_down, button == Button::Reset);
            for other in Button::ALL.into_iter().filter(|o| *o != button) {
                assert!(b.set(other, true).is_err(), "only one at a time");
            }
            b.set(button, false).unwrap();
            soon(|| !b.is_down().unwrap());
        }
    }

    #[test]
    fn what_another_program_left_down_goes_up() {
        let board = Board::atx();
        let other = port::open(board.path(), OFlags::RDWR).unwrap();
        // The last line is not complete.
        port::send(&other, &["BTN_PWR_ON", "BTN_RST_ON"]).unwrap();
        rustix::io::write(&other, b"BTN_").unwrap();
        soon(|| board.down() == (true, true));
        let b = Buttons::open(board.path()).unwrap();
        soon(|| board.down() == (false, false));
        drop(b);
    }

    #[test]
    fn the_starting_process_sees_and_ends_a_press_of_the_role() {
        let board = Board::atx();
        let mut start = Buttons::open(board.path()).unwrap();
        let mut role = Buttons::from_fd(start.share().unwrap().unwrap()).unwrap();
        // At once, without a new report.
        role.set(Button::Power, true).unwrap();
        soon(|| start.is_down().unwrap());
        soon(|| role.is_down().unwrap());
        // The role cannot take the reports away from the starting process.
        let error = Lines::default().read(&role.line, |_| ()).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(9), "bad file descriptor");
        drop(role);
        assert!(start.is_down().unwrap());
        start.release().unwrap();
        soon(|| !start.is_down().unwrap());
        // And for the next one.
        let role = Buttons::from_fd(start.share().unwrap().unwrap()).unwrap();
        soon(|| {
            start.is_down().unwrap();
            role.report().unwrap().is_some()
        });
    }

    #[test]
    fn a_role_that_fills_the_line_cannot_stop_the_release() {
        let board = Board::atx();
        let mut start = Buttons::open(board.path()).unwrap();
        let mut role = Buttons::from_fd(start.share().unwrap().unwrap()).unwrap();
        soon(|| {
            start.is_down().unwrap();
            role.report().unwrap().is_some()
        });
        role.set(Button::Power, true).unwrap();
        soon(|| start.is_down().unwrap());
        board.stop_reading(true);
        // One line at a time, and then single bytes, until not even one more fits.
        for piece in [&b"BTN_PWR_ON\n"[..], b"\n"] {
            let full = (0..100_000).find(|_| rustix::io::write(&role.line, piece).is_err());
            assert!(full.is_some(), "the line is never full");
        }
        assert!(role.release().is_err(), "otherwise this test shows nothing");
        start.release().unwrap();
        board.stop_reading(false);
        soon(|| !start.is_down().unwrap());
        assert_eq!(board.down(), (false, false));
    }

    #[test]
    fn a_board_that_is_pulled_out_counts_as_down_until_the_release() {
        let board = Board::atx();
        let mut b = Buttons::open(board.path()).unwrap();
        b.set(Button::Power, true).unwrap();
        soon(|| b.is_down().unwrap());
        board.pull_out();
        soon(|| b.report().unwrap().is_none());
        assert!(b.is_down().unwrap());
        b.release().unwrap();
        assert!(!b.is_down().unwrap());
    }

    #[test]
    fn a_role_that_does_not_read_stops_nobody() {
        let board = Board::atx();
        let mut start = Buttons::open(board.path()).unwrap();
        let _role = start.share().unwrap().unwrap();
        for _ in 0..600 {
            start.set(Button::Power, true).unwrap();
            soon(|| start.is_down().unwrap());
            start.set(Button::Power, false).unwrap();
            soon(|| !start.is_down().unwrap());
        }
    }

    #[test]
    fn the_light_says_whether_the_computer_is_on() {
        let board = Board::atx();
        let mut b = Buttons::open(board.path()).unwrap();
        for (lit, says) in [(true, Computer::On), (false, Computer::Off)] {
            board.light(lit);
            soon(|| b.report().unwrap().unwrap().power_light == lit);
            soon(|| b.computer(Instant::now()) == says);
        }
        board.pull_out();
        soon(|| b.computer(Instant::now()) == Computer::Unknown);
        assert!(b.set(Button::Power, true).is_err());
    }

    #[test]
    fn what_waited_on_the_line_is_no_answer() {
        let board = Board::atx();
        // Nobody reads for some time.
        std::thread::sleep(Duration::from_millis(500));
        board.pull_out();
        std::thread::sleep(Duration::from_millis(50));
        assert!(Buttons::open(board.path()).is_err());
    }

    #[test]
    fn no_board_is_an_error_and_no_wait_without_end() {
        let silent = Board::silent();
        let before = Instant::now();
        let error = Buttons::open(silent.path()).err().unwrap();
        assert!(error.to_string().contains("no ATX board answers"));
        assert!(before.elapsed() < SILENT * 2);
        // The other board is not this one.
        let error = Buttons::open(Board::dc().path()).err().unwrap();
        assert!(error.to_string().contains("no ATX board answers"));
        assert!(Buttons::open(Path::new("/dev/not-there")).is_err());
        assert!(Buttons::open(Path::new("/dev/null")).is_err());
    }
}
