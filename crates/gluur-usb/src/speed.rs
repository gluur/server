//! How fast the USB device is. The kernel takes a new speed only while the device is not connected.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use gluur_core::usb_speed::{Speed, rate};

use crate::device::{CONTROLLERS, GADGETS, NAME, connected, controller, trimmed, write};

/// The kernel for the NanoKVM boards has this file. 1: slow at first, and fast when the computer asks for it. It counts from the next time that
/// the device is connected.
const AUTOMATIC: &str = "/sys/bus/platform/devices/4340000.usb/auto_speed";
pub(crate) const LIMIT: &str = "max_speed";

/// What the kernel takes as the limit. The first one is what it has by itself.
pub(crate) fn limit(speed: Speed) -> &'static str {
    match speed {
        Speed::Automatic | Speed::Fast => "super-speed-plus",
        Speed::Compatible => "full-speed",
    }
}

/// The files that decide about it, and those that say what it is.
pub struct SpeedFiles {
    device: PathBuf,
    automatic: PathBuf,
    controllers: PathBuf,
}

impl Default for SpeedFiles {
    fn default() -> Self {
        SpeedFiles {
            device: Path::new(GADGETS).join(NAME),
            automatic: AUTOMATIC.into(),
            controllers: CONTROLLERS.into(),
        }
    }
}

impl SpeedFiles {
    /// All in one folder, for a simulation.
    pub fn at(folder: &Path) -> Self {
        SpeedFiles {
            device: folder.into(),
            automatic: folder.join("auto_speed"),
            controllers: folder.join("udc"),
        }
    }

    /// Whether our device is there and this kernel lets us choose.
    pub fn is_possible(&self) -> bool {
        self.device.join(LIMIT).exists()
    }

    pub fn has_automatic(&self) -> bool {
        self.automatic.exists()
    }

    /// What counts when somebody wanted this, or nothing. Another kernel can offer less than the one for which it was stored.
    pub fn choose(&self, wish: Option<Speed>) -> Speed {
        match wish {
            None | Some(Speed::Automatic) if self.has_automatic() => Speed::Automatic,
            None | Some(Speed::Automatic) => Speed::Fast,
            Some(s) => s,
        }
    }

    /// The other file, if it matters for this choice.
    fn switch(&self, speed: Speed) -> Option<&'static [u8]> {
        let value: &[u8] = match speed {
            Speed::Automatic => b"1",
            Speed::Fast => b"0",
            Speed::Compatible => return None,
        };
        self.has_automatic().then_some(value)
    }

    /// Whether that file says something else.
    pub(crate) fn is_switched(&self, speed: Speed) -> bool {
        let is = |v: &[u8]| fs::read(&self.automatic).is_ok_and(|now| trimmed(now) == v);
        self.switch(speed).is_none_or(is)
    }

    /// Only before the device is connected.
    pub(crate) fn set_switch(&self, speed: Speed) -> io::Result<()> {
        self.switch(speed)
            .map_or(Ok(()), |v| write(&self.automatic, v))
    }

    /// Takes the device away from the computer for a moment and gives it back with this speed. Nobody may have its keyboard and mice open:
    /// those files do not work any more afterwards. The images stay in the drives.
    pub fn change(&self, speed: Speed) -> io::Result<()> {
        self.change_with(speed, &mut write)
            .and_then(|()| connected())
    }

    fn change_with(
        &self,
        speed: Speed,
        write: &mut dyn FnMut(&Path, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let controller = controller(&self.controllers)?;
        let port = self.device.join("UDC");
        // The kernel calls it a mistake to take away what is not connected.
        if !trimmed(fs::read(&port)?).is_empty() {
            write(&port, b"\n")?;
        }
        let limit = write(&self.device.join(LIMIT), limit(speed).as_bytes());
        let switch = self.switch(speed);
        let set = limit.and_then(|()| switch.map_or(Ok(()), |v| write(&self.automatic, v)));
        // Also when that failed: a slow keyboard is better than none.
        set.and(write(&port, controller.as_bytes()))
    }

    /// The speed in use, in Mbit/s.
    pub fn now(&self) -> Option<u16> {
        let controller = controller(&self.controllers).ok()?;
        let file = self.controllers.join(controller).join("current_speed");
        rate(&fs::read_to_string(file).ok()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A device that is connected.
    fn device(name: &str, automatic: bool) -> (Folder, SpeedFiles) {
        let d = std::env::temp_dir().join(format!("gluur-speed-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("udc/port")).unwrap();
        fs::write(d.join("UDC"), "port\n").unwrap();
        fs::write(d.join(LIMIT), "super-speed-plus\n").unwrap();
        fs::write(d.join("udc/port/current_speed"), "high-speed\n").unwrap();
        if automatic {
            fs::write(d.join("auto_speed"), "1\n").unwrap();
        }
        let files = SpeedFiles::at(&d);
        (Folder(d), files)
    }

    /// What is written, in that order. The write to `broken` fails.
    fn writes(files: &SpeedFiles, speed: Speed, broken: &str) -> (Vec<String>, bool) {
        let mut all = Vec::new();
        let done = files.change_with(speed, &mut |path, value| {
            let name = path.file_name().unwrap().to_str().unwrap();
            let value = std::str::from_utf8(value).unwrap();
            all.push(format!("{name}={}", value.trim()));
            match name == broken {
                true => Err(io::ErrorKind::PermissionDenied.into()),
                false => Ok(()),
            }
        });
        (all, done.is_ok())
    }

    #[test]
    fn each_choice_is_written_while_the_device_is_away() {
        let (_f, files) = device("writes", true);
        for (speed, wanted) in [
            (
                Speed::Automatic,
                &["max_speed=super-speed-plus", "auto_speed=1"][..],
            ),
            (Speed::Fast, &["max_speed=super-speed-plus", "auto_speed=0"]),
            (Speed::Compatible, &["max_speed=full-speed"]),
        ] {
            let (all, done) = writes(&files, speed, "");
            assert!(done);
            assert_eq!(all.first().unwrap(), "UDC=", "it is taken away first");
            assert_eq!(all.last().unwrap(), "UDC=port", "it comes back last");
            assert_eq!(&all[1..all.len() - 1], wanted);
        }
    }

    #[test]
    fn a_device_that_is_away_is_not_taken_away_again() {
        let (f, files) = device("away", true);
        fs::write(f.0.join("UDC"), "\n").unwrap();
        let (all, _) = writes(&files, Speed::Compatible, "");
        assert_eq!(all, ["max_speed=full-speed", "UDC=port"]);
    }

    #[test]
    fn the_device_comes_back_when_the_speed_cannot_be_set() {
        let (_f, files) = device("broken", true);
        for broken in ["max_speed", "auto_speed"] {
            let (all, done) = writes(&files, Speed::Fast, broken);
            assert!(!done, "{broken}");
            assert_eq!(all.last().unwrap(), "UDC=port", "{broken}");
        }
        assert!(!writes(&files, Speed::Fast, "UDC").1);
    }

    #[test]
    fn without_the_file_there_is_no_automatic() {
        let (_f, files) = device("without", false);
        assert!(files.is_possible() && !files.has_automatic());
        assert_eq!(files.choose(None), Speed::Fast);
        assert_eq!(files.choose(Some(Speed::Automatic)), Speed::Fast);
        assert_eq!(files.choose(Some(Speed::Compatible)), Speed::Compatible);
        let (all, done) = writes(&files, Speed::Fast, "");
        assert!(done && files.is_switched(Speed::Fast));
        assert_eq!(all, ["UDC=", "max_speed=super-speed-plus", "UDC=port"]);

        let (f, files) = device("with", true);
        assert_eq!(files.choose(None), Speed::Automatic);
        assert_eq!(files.choose(Some(Speed::Fast)), Speed::Fast);
        assert!(files.is_switched(Speed::Automatic) && !files.is_switched(Speed::Fast));
        // An older kernel without the limit has no choices at all.
        fs::remove_file(f.0.join(LIMIT)).unwrap();
        assert!(!files.is_possible());
    }

    #[test]
    fn the_files_have_the_choice_and_say_the_speed() {
        let (f, files) = device("files", true);
        assert_eq!(files.now(), Some(480));
        files.change(Speed::Compatible).unwrap();
        let read = |name: &str| fs::read_to_string(f.0.join(name)).unwrap();
        assert_eq!((&read(LIMIT)[..], &read("UDC")[..]), ("full-speed", "port"));
        files.change(Speed::Fast).unwrap();
        assert_eq!(read(LIMIT), "super-speed-plus");
        assert_eq!(read("auto_speed"), "0");
        fs::write(f.0.join("udc/port/current_speed"), "UNKNOWN\n").unwrap();
        assert_eq!(files.now(), None);
    }
}
