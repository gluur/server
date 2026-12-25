use std::fs::File;
use std::io::{self, Write};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};

use gluur_core::board::InputSink;
use gluur_core::input::ToInput;
use gluur_core::link::Message;

/// Records all input and passes it on to the simulated screen.
pub struct SimInput {
    record: File,
    socket: UnixDatagram,
    screen: PathBuf,
}

impl SimInput {
    pub(crate) fn new(record: &Path, screen: PathBuf) -> io::Result<Self> {
        let socket = UnixDatagram::unbound()?;
        socket.set_nonblocking(true)?;
        Ok(SimInput {
            record: File::create(record)?,
            socket,
            screen,
        })
    }
}

impl InputSink for SimInput {
    fn send(&mut self, event: &ToInput) -> io::Result<()> {
        match event {
            ToInput::Keyboard { modifiers, keys } => {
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
            ToInput::Release => writeln!(self.record, "release")?,
        }
        let mut bytes = Vec::new();
        event.write(&mut bytes);
        // The screen may not be there; the input does not depend on it.
        let _ = self.socket.send_to(&bytes, &self.screen);
        Ok(())
    }
}
