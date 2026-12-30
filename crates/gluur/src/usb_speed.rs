//! The speed of our USB device, for the starting process: which one somebody chose, and the change to another one.
//!
//! The choice is in the file `usb-speed` in the state folder. Without the file it is as if nobody chose anything.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gluur_core::handoff::ToRole;
use gluur_core::usb_speed::{Speed, State};
use gluur_usb::SpeedFiles;

use crate::{Options, sandbox, system};

/// How often we look which speed is in use.
const LOOK: Duration = Duration::from_secs(1);
/// The input role must let go of the old device within this time.
const LONGEST: Duration = Duration::from_secs(3);

fn file(state: &Path) -> PathBuf {
    state.join("usb-speed")
}

/// What somebody chose last. Anything that we do not know counts as nothing.
pub fn stored(state: &Path) -> Option<Speed> {
    let text = fs::read_to_string(file(state)).ok()?;
    Speed::from_name(text.strip_suffix('\n')?)
}

/// The files of the kernel as normal files. What is there already stays.
fn simulate(folder: &Path) -> io::Result<()> {
    if folder.exists() {
        return Ok(());
    }
    fs::create_dir_all(folder.join("udc/sim"))?;
    fs::write(folder.join("UDC"), "sim")?;
    fs::write(folder.join("max_speed"), "super-speed-plus")?;
    fs::write(folder.join("auto_speed"), "1")?;
    fs::write(folder.join("udc/sim/current_speed"), "high-speed\n")
}

pub struct UsbSpeed {
    /// `None`: nobody can choose here.
    files: Option<SpeedFiles>,
    file: PathBuf,
    chosen: Speed,
    /// It comes when the input role has let go of the device.
    wish: Option<Speed>,
    /// Until when that role may take to end by itself.
    end: Option<Instant>,
    works: bool,
    done: u8,
    /// The web role waits for an answer.
    asked: bool,
    now: Option<u16>,
    looked: Instant,
}

impl UsbSpeed {
    /// After the device was made, with the speed that is stored.
    pub fn new(options: &Options) -> Self {
        let wish = stored(&options.state);
        let files = match options.usb {
            None => None,
            Some(_) if options.is_simulated() => {
                let folder = options.state.join("sim/usb");
                let files = SpeedFiles::at(&folder);
                let ready = simulate(&folder).and_then(|()| files.change(files.choose(wish)));
                ready.is_ok().then_some(files)
            }
            Some(_) => sandbox::is_root().then(SpeedFiles::default),
        };
        let files = files.filter(SpeedFiles::is_possible);
        let mut speed = UsbSpeed {
            chosen: files.as_ref().map_or(Speed::Fast, |f| f.choose(wish)),
            files,
            file: file(&options.state),
            wish: None,
            end: None,
            works: true,
            done: 0,
            asked: false,
            now: None,
            looked: Instant::now(),
        };
        speed.look();
        speed
    }

    fn look(&mut self) -> bool {
        self.looked = Instant::now();
        let now = self.files.as_ref().and_then(SpeedFiles::now);
        std::mem::replace(&mut self.now, now) != now
    }

    fn state(&self) -> ToRole {
        ToRole::UsbSpeed(State {
            done: self.done,
            possible: self.files.is_some(),
            automatic: self.files.as_ref().is_some_and(SpeedFiles::has_automatic),
            works: self.works,
            chosen: self.chosen,
            now: self.now,
        })
    }

    /// For a new web role.
    pub fn first(&mut self) -> ToRole {
        self.done = 0;
        self.state()
    }

    /// Whether the input role must end now, and then [`UsbSpeed::apply`] comes.
    pub fn choose(&mut self, speed: Speed) -> bool {
        let offered = self
            .files
            .as_ref()
            .is_some_and(|f| f.choose(Some(speed)) == speed);
        // The computer does not lose its keyboard for nothing.
        if !offered || (speed == self.chosen && self.works && self.wish.is_none()) {
            self.answer(offered);
            return false;
        }
        self.wish = Some(speed);
        self.end = Some(Instant::now() + LONGEST);
        true
    }

    pub fn is_waiting(&self) -> bool {
        self.wish.is_some()
    }

    /// The input role does not end by itself. Says it once: a role that hangs in a driver does not end either when it is killed.
    pub fn too_long(&mut self) -> bool {
        self.end.take_if(|t| Instant::now() > *t).is_some()
    }

    /// Only while no input role runs: it would keep the files of a keyboard that is gone.
    pub fn apply(&mut self) {
        self.end = None;
        let (Some(speed), Some(files)) = (self.wish.take(), &self.files) else {
            return;
        };
        let store = |s: Speed| system::replace(&self.file, &format!("{}\n", s.name()), 0o600);
        let before = fs::read_to_string(&self.file).ok();
        let done = store(speed).and_then(|()| {
            files.change(speed).inspect_err(|_| {
                // As it was before.
                let _ = match before {
                    Some(text) => system::replace(&self.file, &text, 0o600),
                    None => fs::remove_file(&self.file),
                };
                if let Err(e) = files.change(self.chosen) {
                    gluur_core::log!("start: the computer may have no keyboard and mouse now: {e}");
                }
            })
        });
        match &done {
            Ok(()) => {
                gluur_core::log!(
                    "start: the USB device is there again, speed: {}",
                    speed.name()
                );
                self.chosen = speed;
            }
            Err(e) => gluur_core::log!("start: the speed of the USB device stays: {e}"),
        }
        self.answer(done.is_ok());
    }

    fn answer(&mut self, works: bool) {
        self.works = works;
        self.done = self.done.wrapping_add(1);
        self.asked = true;
    }

    /// What to tell the web role now.
    pub fn work(&mut self) -> Option<ToRole> {
        let new = (self.asked || self.looked.elapsed() >= LOOK) && self.look();
        (std::mem::take(&mut self.asked) || new).then(|| self.state())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_folder_from_before_has_no_choice() {
        let folder = std::env::temp_dir().join(format!("gluur-usb-speed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        assert_eq!(stored(&folder), None);
        fs::create_dir(&folder).unwrap();
        // What an older server had there.
        fs::write(folder.join("usb-serial"), "0123456789AB").unwrap();
        assert_eq!(stored(&folder), None);
        for speed in Speed::ALL {
            fs::write(file(&folder), format!("{}\n", speed.name())).unwrap();
            assert_eq!(stored(&folder), Some(speed));
        }
        for bad in ["", "fast", "quick\n", "fast\nfast\n"] {
            fs::write(file(&folder), bad).unwrap();
            assert_eq!(stored(&folder), None, "{bad:?}");
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}
