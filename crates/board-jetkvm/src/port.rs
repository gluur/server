//! The serial line, and lines of text on it.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;

use rustix::fs::{Mode, OFlags};
use rustix::termios::{ControlModes, OptionalActions, QueueSelector};

/// Opens the line and sets it: 115200 bits per second, 8 bits, no parity, 1 stop bit, and nothing changes the bytes on the way.
/// Nobody waits for it, neither to read nor to write.
pub fn open(path: &Path, how: OFlags) -> io::Result<File> {
    let how = how | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let line = rustix::fs::open(path, how, Mode::empty())?;
    let mut set = rustix::termios::tcgetattr(&line)?;
    set.make_raw();
    set.control_modes -= ControlModes::CSTOPB | ControlModes::CRTSCTS | ControlModes::PARENB;
    set.control_modes |= ControlModes::CREAD | ControlModes::CLOCAL;
    set.set_speed(115_200)?;
    rustix::termios::tcsetattr(&line, OptionalActions::Now, &set)?;
    Ok(line.into())
}

/// Sends commands. An empty line goes first: it ends what another process may have left there half written.
pub fn send(mut line: &File, commands: &[&str]) -> io::Result<()> {
    let mut text = String::from("\n");
    for c in commands {
        text.push_str(c);
        text.push('\n');
    }
    match line.write(text.as_bytes())? {
        n if n == text.len() => Ok(()),
        _ => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "the serial line takes no more",
        )),
    }
}

/// Throws away what waits to be sent, so that there is room for something important. What was cut off in the middle does no harm, because
/// [`send`] begins with an empty line.
pub fn forget_unsent(line: &File) -> io::Result<()> {
    rustix::termios::tcflush(line, QueueSelector::OFlush).map_err(Into::into)
}

/// Throws away what arrived before now: the board may be gone since then.
pub fn forget_unread(line: &File) -> io::Result<()> {
    rustix::termios::tcflush(line, QueueSelector::IFlush).map_err(Into::into)
}

/// The boards send much shorter ones.
const LONGEST: usize = 128;

/// Makes lines from what arrives. A line that is too long is thrown away up to its end.
#[derive(Debug, Default)]
pub struct Lines {
    text: Vec<u8>,
    too_long: bool,
}

impl Lines {
    /// Gives each complete line that is there to `use_line`, without its end. It reads a limited amount, so that a line full of
    /// rubbish cannot keep it here.
    pub fn read(&mut self, mut from: &File, mut use_line: impl FnMut(&str)) -> io::Result<()> {
        let mut some = [0; 256];
        for _ in 0..16 {
            match from.read(&mut some) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.add(&some[..n], &mut use_line),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn add(&mut self, bytes: &[u8], use_line: &mut impl FnMut(&str)) {
        for b in bytes {
            match b {
                b'\n' => {
                    if !self.too_long
                        && let Ok(line) = std::str::from_utf8(&self.text)
                    {
                        use_line(line.trim_end_matches('\r'));
                    }
                    self.text.clear();
                    self.too_long = false;
                }
                _ if self.text.len() == LONGEST => self.too_long = true,
                b => self.text.push(*b),
            }
        }
    }
}

/// Waits until something can be read, but not longer than this.
pub fn wait(line: impl AsFd, most: std::time::Duration) -> io::Result<()> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let time = Timespec::try_from(most).map_err(io::Error::other)?;
    match poll(&mut [PollFd::new(&line, PollFlags::IN)], Some(&time)) {
        Err(rustix::io::Errno::INTR) | Ok(_) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// The line for a process that must not read from it.
pub fn only_write(path: &Path) -> io::Result<OwnedFd> {
    open(path, OFlags::WRONLY).map(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(parts: &[&[u8]]) -> Vec<String> {
        let (mut l, mut all) = (Lines::default(), Vec::new());
        for p in parts {
            l.add(p, &mut |s| all.push(s.to_owned()));
        }
        all
    }

    #[test]
    fn lines_come_in_any_pieces() {
        assert_eq!(lines(&[b"11", b"00\n0", b"100\r\n10"]), ["1100", "0100"]);
        assert_eq!(lines(&[b"\n\n"]), ["", ""]);
        let exact = "x".repeat(LONGEST);
        assert_eq!(lines(&[exact.as_bytes(), b"\n"]), [exact.as_str()]);
        let long = "x".repeat(LONGEST + 1);
        assert_eq!(lines(&[long.as_bytes(), b"1111\n1000\n"]), ["1000"]);
        assert_eq!(lines(&[b"\xff\xfe\n1000\n"]), ["1000"]);
    }
}
