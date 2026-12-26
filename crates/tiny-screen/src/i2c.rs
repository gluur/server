//! I2C through the `i2c-dev` driver of Linux. The only part with `unsafe` code.
#![allow(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::path::Path;

use crate::Connection;

// Of `linux/i2c-dev.h`. They are older than the scheme that puts the size into the number.
const I2C_RETRIES: u32 = 0x0701;
const I2C_TIMEOUT: u32 = 0x0702;
const I2C_SLAVE: u32 = 0x0703;

/// One device on one bus. After [`I2c::open`] it only writes to the open file, so a program can give up all other rights.
#[derive(Debug)]
pub struct I2c {
    bus: File,
    buffer: Vec<u8>,
}

impl I2c {
    /// Opens `/dev/i2c-5` or another bus, for the device with this address of 7 bits. It fails if a driver of the kernel uses the device.
    /// Nothing is sent, so this does not say whether the device is there. No other address is ever used.
    pub fn open(bus: impl AsRef<Path>, address: u8) -> io::Result<Self> {
        // The others have a special meaning.
        if !(0x08..=0x77).contains(&address) {
            let text = format!("0x{address:02x} is no address of an I2C device");
            return Err(io::Error::new(io::ErrorKind::InvalidInput, text));
        }
        let bus = OpenOptions::new().read(true).write(true).open(bus)?;
        set(&bus, I2C_SLAVE, address.into())?;
        // For drivers that know them: do not wait long for a broken device. The time is in units of 10 ms.
        let _ = set(&bus, I2C_TIMEOUT, 10);
        let _ = set(&bus, I2C_RETRIES, 1);
        Ok(I2c {
            bus,
            buffer: Vec::new(),
        })
    }

    fn send(&mut self, kind: u8, bytes: &[u8]) -> io::Result<()> {
        self.buffer.clear();
        self.buffer.push(kind);
        self.buffer.extend(bytes);
        // Each call is one transfer, from the start to the stop condition.
        let n = self.bus.write(&self.buffer)?;
        if n < self.buffer.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }
}

fn set(bus: &File, request: u32, value: libc::c_ulong) -> io::Result<()> {
    // SAFETY: these three requests take a number and no address.
    let r = unsafe { libc::ioctl(bus.as_raw_fd(), request as _, value) };
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// The control byte of the SSD1306 and SH1106: only commands, or only data, until the end of the transfer.
impl Connection for I2c {
    fn command(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.send(0x00, bytes)
    }

    fn data(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.send(0x40, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_addresses_are_refused_before_anything_is_opened() {
        for a in [0, 7, 0x78, 0xff] {
            let e = I2c::open("/does/not/exist", a).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        }
        let e = I2c::open("/does/not/exist", 0x3c).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        assert!(I2c::open("/dev/null", 0x3c).is_err(), "that is no bus");
    }
}
