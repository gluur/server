use std::io;

use crate::{Connection, Display, Mono};

/// A display without hardware, for tests and simulators.
#[derive(Debug, Default)]
pub struct Memory {
    /// What it got last, also while it is off.
    pub picture: Option<Mono>,
    pub on: bool,
    pub contrast: Option<u8>,
    /// How many pictures it got.
    pub shown: usize,
    /// The next call fails with this.
    pub fails: Option<io::ErrorKind>,
}

impl Memory {
    fn works(&mut self) -> io::Result<()> {
        self.fails.take().map_or(Ok(()), |e| Err(e.into()))
    }
}

impl Display for Memory {
    type Picture = Mono;

    fn show(&mut self, picture: &Mono) -> io::Result<()> {
        self.works()?;
        self.shown += 1;
        self.picture = Some(picture.clone());
        Ok(())
    }

    fn power(&mut self, on: bool) -> io::Result<()> {
        self.works()?;
        self.on = on;
        Ok(())
    }

    fn contrast(&mut self, level: u8) -> io::Result<()> {
        self.works()?;
        self.contrast = Some(level);
        Ok(())
    }
}

/// A connection that ends in memory: what a driver would send. The first byte says what follows, 0x00 for commands and 0x40 for data,
/// as on I2C.
#[derive(Debug, Default)]
pub struct Wire {
    pub sent: Vec<Vec<u8>>,
    /// Everything fails with this until it is taken away.
    pub fails: Option<io::ErrorKind>,
}

impl Wire {
    fn send(&mut self, kind: u8, bytes: &[u8]) -> io::Result<()> {
        if let Some(e) = self.fails {
            return Err(e.into());
        }
        self.sent.push([&[kind], bytes].concat());
        Ok(())
    }
}

impl Connection for Wire {
    fn command(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.send(0x00, bytes)
    }

    fn data(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.send(0x40, bytes)
    }
}
