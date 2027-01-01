use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::Instant;

use gluur_core::board::{InputSink, PowerButtons, PowerSupply};
use gluur_core::input::ToInput;
use gluur_core::link::Message;
use gluur_core::power::{AfterCut, Button, Computer, Locks, SupplyAsk, SupplyState, Usb};

/// Records all input and passes it on to the simulated screen.
pub struct SimInput {
    record: File,
    keys: File,
    socket: UnixDatagram,
    screen: PathBuf,
    computer: File,
    /// How it treats Num, Caps and Scroll Lock, see [`crate::lights_file`].
    lights: File,
    /// These are on now.
    on: u8,
    /// The keys that are down, and since when.
    down: Vec<(u8, Instant)>,
}

impl SimInput {
    pub(crate) fn new(
        record: &Path,
        keys: &Path,
        screen: PathBuf,
        computer: &Path,
    ) -> io::Result<Self> {
        let socket = UnixDatagram::unbound()?;
        socket.set_nonblocking(true)?;
        Ok(SimInput {
            record: File::create(record)?,
            keys: File::create(keys)?,
            socket,
            screen,
            computer: open_computer(computer)?,
            lights: open_computer(&computer.with_file_name("sim-lights"))?,
            on: 0,
            down: Vec::new(),
        })
    }

    /// These are all that are down now.
    fn hold(&mut self, keys: &[u8], now: Instant) -> io::Result<()> {
        for (k, since) in self.down.extract_if(.., |(k, _)| !keys.contains(k)) {
            let time = now.saturating_duration_since(since);
            writeln!(self.keys, "{k:02x} {}", time.as_millis())?;
        }
        for k in keys.iter().filter(|k| **k != 0) {
            if !self.down.iter().any(|(d, _)| d == k) {
                self.down.push((*k, now));
            }
        }
        Ok(())
    }

    fn lights_are(&self, word: &[u8; 3]) -> bool {
        let mut w = [0; 3];
        self.lights.read_at(&mut w, 0).is_ok() && w == *word
    }
}

impl InputSink for SimInput {
    fn send(&mut self, event: &ToInput, now: Instant) -> io::Result<()> {
        if self.usb() == Some(Usb::Asleep) {
            // As with a real one, the key that wakes it does not arrive.
            let mut state = [0; 3];
            let light = self.computer.read_at(&mut state, 0).is_ok() && state == *b"nap";
            if light && matches!(event, ToInput::Keyboard { .. } | ToInput::Typed { .. }) {
                self.computer.rewind()?;
                self.computer.write_all(b"on ")?;
            }
            return Ok(());
        }
        match event {
            ToInput::Keyboard { modifiers, keys }
            | ToInput::Typed {
                modifiers, keys, ..
            } => {
                for (key, light) in [(0x53, 1), (0x39, 2), (0x47, 4)] {
                    let new = keys.contains(&key) && !self.down.iter().any(|(k, _)| *k == key);
                    if new && !self.lights_are(b"bad") {
                        self.on ^= light;
                    }
                }
                self.hold(keys, now)?;
                write!(self.record, "keyboard {modifiers:02x}")?;
                for k in keys.iter().filter(|k| **k != 0) {
                    write!(self.record, " {k:02x}")?;
                }
                writeln!(self.record)?;
            }
            ToInput::Mouse {
                buttons,
                x,
                y,
                wheel,
            } => {
                writeln!(self.record, "mouse {buttons:02x} {x} {y} {wheel}")?;
            }
            ToInput::Move {
                buttons,
                dx,
                dy,
                wheel,
            } => writeln!(self.record, "move {buttons:02x} {dx} {dy} {wheel}")?,
            ToInput::Release | ToInput::Silent => {
                self.hold(&[], now)?;
                writeln!(self.record, "release")?
            }
            ToInput::Press(_) | ToInput::Supply(_) => return Ok(()),
        }
        let mut bytes = Vec::new();
        event.write(&mut bytes);
        // The screen may not be there; the input does not depend on it.
        let _ = self.socket.send_to(&bytes, &self.screen);
        Ok(())
    }

    fn usb(&self) -> Option<Usb> {
        let mut state = [0; 3];
        let read = self.computer.read_at(&mut state, 0);
        Some(match &state {
            _ if read.is_err() => Usb::Ready,
            b"off" => Usb::Unplugged,
            // `nap` ends with a key, `zzz` does not.
            b"nap" | b"zzz" => Usb::Asleep,
            b"mum" => Usb::Quiet,
            _ => Usb::Ready,
        })
    }

    fn locks(&self) -> Option<Locks> {
        let says = !self.lights_are(b"no ") && self.usb() != Some(Usb::Unplugged);
        says.then(|| Locks::from_lights(self.on))
    }
}

/// Records the buttons, and turns the simulated computer on and off.
pub struct SimPower {
    record: File,
    /// `off`, or anything else for on. The simulated screen reads it too.
    computer: File,
    /// With anything in this file, the power light stays dark, as if nobody had connected it.
    dark: File,
    on: bool,
    /// The power button is down, and the computer was on before.
    down: Option<bool>,
    /// What is connected: the power button, the reset button and the light.
    there: [bool; 3],
}

impl SimPower {
    /// As on a board where the owner did not connect everything.
    pub fn only(self, power: bool, reset: bool, light: bool) -> Self {
        SimPower {
            there: [power, reset, light],
            ..self
        }
    }

    pub(crate) fn new(record: &Path, computer: &Path) -> io::Result<Self> {
        let record = OpenOptions::new().append(true).create(true).open(record)?;
        let dark = open_computer(&computer.with_file_name("sim-dark"))?;
        let mut computer = open_computer(computer)?;
        let mut state = String::new();
        computer.read_to_string(&mut state)?;
        Ok(SimPower {
            record,
            computer,
            dark,
            on: state != "off",
            down: None,
            there: [true; 3],
        })
    }

    fn turn(&mut self, on: bool) -> io::Result<()> {
        self.on = on;
        self.computer.rewind()?;
        // The same length, so that nothing is left of the old word.
        self.computer.write_all(if on { b"on " } else { b"off" })
    }
}

/// Made by whichever role comes first.
pub(crate) fn open_computer(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

impl PowerButtons for SimPower {
    fn set(&mut self, button: Button, down: bool) -> io::Result<()> {
        let name = match button {
            Button::Power => "power",
            Button::Reset => "reset",
        };
        let way = if down { "down" } else { "up" };
        // In one piece, and before anything else happens.
        self.record
            .write_all(format!("{name} {way}\n").as_bytes())?;
        if button == Button::Power {
            if down {
                self.down = Some(self.on);
                self.turn(true)?;
            } else if self.down.take() == Some(true) {
                // A short press asks the system to shut down, and the simulated one is quick.
                self.turn(false)?;
            }
        }
        Ok(())
    }

    fn has(&self, button: Button) -> bool {
        self.there[button as usize]
    }

    fn computer(&mut self, _: Instant) -> Computer {
        if !self.there[2] {
            Computer::Unknown
        } else if self.on && !matches!(self.dark.read_at(&mut [0], 0), Ok(1)) {
            Computer::On
        } else {
            Computer::Off
        }
    }
}

/// A board in the supply. It is there while its file has something in it: 1 or 0 for on or off or ? without a meter, and 0, 1 or 2 for what comes after a power cut.
/// Nothing else depends on it: the simulated computer stays on.
pub struct SimSupply(File);

impl SimSupply {
    pub(crate) fn new(path: &Path) -> io::Result<Self> {
        Ok(SimSupply(open_computer(path)?))
    }
}

impl PowerSupply for SimSupply {
    fn state(&mut self) -> io::Result<Option<SupplyState>> {
        let mut b = [0; 2];
        if self.0.read_at(&mut b, 0)? < 2 {
            return Ok(None);
        }
        if b[0] == b'?' {
            return Ok(Some(SupplyState::BLIND));
        }
        let on = b[0] == b'1';
        let after_cut = AfterCut::ALL.get(usize::from(b[1].wrapping_sub(b'0')));
        Ok(Some(SupplyState {
            on: Some(on),
            millivolts: if on { 12_034 } else { 0 },
            milliamps: if on { 501 } else { 0 },
            milliwatts: if on { 6032 } else { 0 },
            after_cut: after_cut.copied(),
        }))
    }

    fn ask(&mut self, what: SupplyAsk) -> io::Result<()> {
        match what {
            SupplyAsk::Switch(on) => {
                self.0.rewind()?;
                self.0.write_all(if on { b"1" } else { b"0" })
            }
            SupplyAsk::AfterCut(a) => {
                self.0.seek(io::SeekFrom::Start(1))?;
                self.0.write_all(&[b'0' + a as u8])
            }
        }
    }
}
