//! The DC board: a switch in the supply of a small computer, with a meter.
//!
//! This is no button. The computer loses its power at once, so a page should ask first.

use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::{Duration, Instant};

use gluur_core::board::PowerSupply;
use gluur_core::power::{AfterCut, SupplyAsk, SupplyState};
use rustix::fs::OFlags;

use crate::port::{self, Lines};

/// A number with a point, such as `12034.50`, without the part after the point.
fn whole(text: &str) -> Option<i32> {
    let (whole, part) = text.split_once('.').unwrap_or((text, "0"));
    let digits = whole.strip_prefix('-').unwrap_or(whole);
    let good = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (good(digits) && good(part)).then(|| whole.parse().ok())?
}

/// A report: on or off, millivolts, milliamperes, milliwatts, and what comes after a power cut, with `;` in between. Older boards leave out the
/// last one. A report comes every second.
fn report(line: &str) -> Option<SupplyState> {
    // Version 0.2.0 says `Error reading ina`, older ones name the chip.
    if line.starts_with("Error reading ") {
        return Some(SupplyState::BLIND);
    }
    let mut parts = line.split(';');
    let on = match parts.next()? {
        "0" => Some(false),
        "1" => Some(true),
        _ => return None,
    };
    let mut number = || whole(parts.next()?);
    let (millivolts, milliamps, milliwatts) = (number()?, number()?, number()?);
    let after_cut = match parts.next() {
        None => None,
        Some("0") => Some(AfterCut::Off),
        Some("1") => Some(AfterCut::On),
        Some("2") => Some(AfterCut::Same),
        Some(_) => return None,
    };
    parts.next().is_none().then_some(SupplyState {
        on,
        millivolts,
        milliamps,
        milliwatts,
        after_cut,
    })
}

/// The board sends every second. After this time without a report nothing is known.
const SILENT: Duration = Duration::from_millis(3500);

/// Listens, and says nothing before somebody asks for it. So it does no harm when another thing is at the connector.
pub struct Supply {
    line: File,
    text: Lines,
    last: Option<(SupplyState, Instant)>,
}

/// The line for [`Supply::new`]. This changes nothing on the board.
pub fn open(path: &Path) -> io::Result<OwnedFd> {
    let named = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", path.display()));
    let line = port::open(path, OFlags::RDWR).map_err(named)?;
    port::forget_unread(&line).map_err(named)?;
    Ok(line.into())
}

impl Supply {
    /// The board may be there, or come later.
    pub fn new(line: OwnedFd) -> Self {
        Supply {
            line: line.into(),
            text: Lines::default(),
            last: None,
        }
    }
}

impl PowerSupply for Supply {
    fn state(&mut self) -> io::Result<Option<SupplyState>> {
        let last = &mut self.last;
        self.text.read(&self.line, |line| {
            if let Some(r) = report(line) {
                let now = Instant::now();
                // The meter may miss a turn.
                let knows = |(l, t): &(SupplyState, Instant)| l.on.is_some() && now < *t + SILENT;
                if r.on.is_some() || !last.as_ref().is_some_and(knows) {
                    *last = Some((r, now));
                }
            }
        })?;
        let fresh = |(_, t): &(SupplyState, Instant)| t.elapsed() < SILENT;
        Ok(self.last.filter(fresh).map(|(r, _)| r))
    }

    /// Only a board that was heard gets something.
    fn ask(&mut self, what: SupplyAsk) -> io::Result<()> {
        if self.state()?.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no DC board answers",
            ));
        }
        let command = match what {
            SupplyAsk::Switch(true) => "PWR_ON",
            SupplyAsk::Switch(false) => "PWR_OFF",
            SupplyAsk::AfterCut(AfterCut::Off) => "RESTORE_MODE_OFF",
            SupplyAsk::AfterCut(AfterCut::On) => "RESTORE_MODE_ON",
            SupplyAsk::AfterCut(AfterCut::Same) => "RESTORE_MODE_LAST_STATE",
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
        let r = report("1;12034.50;501.25;6032.00;2").unwrap();
        assert_eq!(r.on, Some(true));
        assert_eq!(
            (r.millivolts, r.milliamps, r.milliwatts),
            (12034, 501, 6032)
        );
        assert_eq!(r.after_cut, Some(AfterCut::Same));
        let old = report("0;0.00;-0.10;0.00").unwrap();
        assert_eq!(
            (old.on, old.milliamps, old.after_cut),
            (Some(false), 0, None)
        );
        assert_eq!(report("0;0;-12.0;0").unwrap().milliamps, -12);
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
            "EXTVER;jetkvm-dc;1.0",
        ] {
            assert_eq!(report(bad), None, "{bad:?}");
        }
    }

    fn on(path: &Path) -> Supply {
        Supply::new(open(path).unwrap())
    }

    #[test]
    fn it_switches_and_measures() {
        let board = Board::dc();
        let mut s = on(board.path());
        soon(|| s.state().unwrap().is_some());
        assert_eq!(
            s.state().unwrap().unwrap().on,
            Some(false),
            "opening changes nothing"
        );
        s.ask(SupplyAsk::Switch(true)).unwrap();
        soon(|| {
            let state = s.state().unwrap();
            state.is_some_and(|r| r.on == Some(true) && r.millivolts == 12_000)
        });
        for what in [AfterCut::On, AfterCut::Same, AfterCut::Off] {
            s.ask(SupplyAsk::AfterCut(what)).unwrap();
            soon(|| s.state().unwrap().unwrap().after_cut == Some(what));
        }
        s.ask(SupplyAsk::Switch(false)).unwrap();
        soon(|| {
            let state = s.state().unwrap();
            state.is_some_and(|r| r.on == Some(false) && r.millivolts == 0)
        });
        board.pull_out();
        soon(|| s.state().unwrap().is_none());
    }

    #[test]
    fn a_board_without_its_meter_is_still_a_board() {
        for text in ["Error reading INA219", "Error reading ina"] {
            assert_eq!(report(text), Some(SupplyState::BLIND));
        }
    }

    #[test]
    fn nothing_is_said_to_another_board() {
        for board in [Board::atx(), Board::silent()] {
            let mut s = on(board.path());
            std::thread::sleep(Duration::from_millis(400));
            assert_eq!(s.state().unwrap(), None);
            assert!(s.ask(SupplyAsk::Switch(true)).is_err());
        }
    }
}
