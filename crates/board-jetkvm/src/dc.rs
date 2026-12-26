//! The DC board: a switch in the supply of a small computer, with a meter.
//!
//! This is no button. The computer loses its power at once, so a page should ask first.

use std::fs::File;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::fs::OFlags;

use crate::port::{self, Lines};

/// What the board does when it gets power itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterPowerCut {
    Off,
    On,
    /// As it was before.
    Same,
}

/// What the board says every second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    pub on: bool,
    pub millivolts: i32,
    /// Negative when the current goes the other way.
    pub milliamps: i32,
    pub milliwatts: i32,
    /// Older boards cannot do this.
    pub after_power_cut: Option<AfterPowerCut>,
}

/// A number with a point, such as `12034.50`, without the part after the point.
fn whole(text: &str) -> Option<i32> {
    let (whole, part) = text.split_once('.').unwrap_or((text, "0"));
    let digits = whole.strip_prefix('-').unwrap_or(whole);
    let good = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (good(digits) && good(part)).then(|| whole.parse().ok())?
}

impl Report {
    /// On or off, millivolts, milliamperes, milliwatts, and what comes after a power cut, with `;` in between.
    pub fn read(line: &str) -> Option<Self> {
        let mut parts = line.split(';');
        let on = match parts.next()? {
            "0" => false,
            "1" => true,
            _ => return None,
        };
        let mut number = || whole(parts.next()?);
        let (millivolts, milliamps, milliwatts) = (number()?, number()?, number()?);
        let after_power_cut = match parts.next() {
            None => None,
            Some("0") => Some(AfterPowerCut::Off),
            Some("1") => Some(AfterPowerCut::On),
            Some("2") => Some(AfterPowerCut::Same),
            Some(_) => return None,
        };
        parts.next().is_none().then_some(Report {
            on,
            millivolts,
            milliamps,
            milliwatts,
            after_power_cut,
        })
    }
}

/// The board sends every second. After this time without a report nothing is known.
const SILENT: Duration = Duration::from_millis(3500);

pub struct Supply {
    line: File,
    text: Lines,
    last: Option<(Report, Instant)>,
}

impl Supply {
    /// Waits for the board to say something, and changes nothing. An error says why there is none.
    pub fn open(path: &Path) -> io::Result<Self> {
        let named = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", path.display()));
        let mut supply = Supply {
            line: port::open(path, OFlags::RDWR).map_err(named)?,
            text: Lines::default(),
            last: None,
        };
        port::forget_unread(&supply.line).map_err(named)?;
        let end = Instant::now() + SILENT;
        while supply.report().map_err(named)?.is_none() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let text = format!("{}: no DC board answers", path.display());
                return Err(io::Error::new(io::ErrorKind::NotFound, text));
            }
            port::wait(&supply.line, left)?;
        }
        Ok(supply)
    }

    /// The newest report, if it is not too old.
    pub fn report(&mut self) -> io::Result<Option<Report>> {
        let last = &mut self.last;
        self.text.read(&self.line, |line| {
            if let Some(r) = Report::read(line) {
                *last = Some((r, Instant::now()));
            }
        })?;
        let fresh = |(_, t): &(Report, Instant)| t.elapsed() < SILENT;
        Ok(self.last.filter(fresh).map(|(r, _)| r))
    }

    /// The next report says whether it happened.
    pub fn switch(&mut self, on: bool) -> io::Result<()> {
        port::send(&self.line, &[if on { "PWR_ON" } else { "PWR_OFF" }])
    }

    pub fn after_power_cut(&mut self, what: AfterPowerCut) -> io::Result<()> {
        let command = match what {
            AfterPowerCut::Off => "RESTORE_MODE_OFF",
            AfterPowerCut::On => "RESTORE_MODE_ON",
            AfterPowerCut::Same => "RESTORE_MODE_LAST_STATE",
        };
        port::send(&self.line, &[command])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulated::{Board, soon};

    #[test]
    fn a_report_has_four_or_five_parts() {
        let r = Report::read("1;12034.50;501.25;6032.00;2").unwrap();
        assert!(r.on);
        assert_eq!(
            (r.millivolts, r.milliamps, r.milliwatts),
            (12034, 501, 6032)
        );
        assert_eq!(r.after_power_cut, Some(AfterPowerCut::Same));
        let old = Report::read("0;0.00;-0.10;0.00").unwrap();
        assert_eq!(
            (old.on, old.milliamps, old.after_power_cut),
            (false, 0, None)
        );
        assert_eq!(Report::read("0;0;-12.0;0").unwrap().milliamps, -12);
        for bad in [
            "",
            "1",
            "2;1.0;1.0;1.0;0",
            "1;1.0;1.0;1.0;3",
            "1;1.0;1.0;1.0;0;0",
            "1;1.0;1.0;1.0;",
            "1;nan;1.0;1.0;0",
            "1;1.0;;1.0;0",
            "1;1.;1.0;1.0;0",
            "1;+1.0;1.0;1.0;0",
            "1;99999999999.0;1.0;1.0;0",
            "1100",
            "Error reading INA219",
            "EXTVER;jetkvm-dc;1.0",
        ] {
            assert_eq!(Report::read(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn it_switches_and_measures() {
        let board = Board::dc();
        let mut s = Supply::open(board.path()).unwrap();
        assert!(!s.report().unwrap().unwrap().on, "opening changes nothing");
        s.switch(true).unwrap();
        soon(|| {
            s.report()
                .unwrap()
                .is_some_and(|r| r.on && r.millivolts == 12_000)
        });
        for what in [AfterPowerCut::On, AfterPowerCut::Same, AfterPowerCut::Off] {
            s.after_power_cut(what).unwrap();
            soon(|| s.report().unwrap().unwrap().after_power_cut == Some(what));
        }
        s.switch(false).unwrap();
        soon(|| {
            s.report()
                .unwrap()
                .is_some_and(|r| !r.on && r.millivolts == 0)
        });
        board.pull_out();
        soon(|| s.report().unwrap().is_none());
    }

    #[test]
    fn the_other_board_is_not_this_one() {
        let error = Supply::open(Board::atx().path()).err().unwrap();
        assert!(error.to_string().contains("no DC board answers"));
    }
}
