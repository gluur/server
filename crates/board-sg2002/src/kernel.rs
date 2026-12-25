//! Access to the kernel: the video device nodes, and the memory that they name. The only part of this crate with `unsafe` code.
//!
//! From nanokvm-go (MIT, see LICENSE-MIT), rewritten in Rust for Gluur.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

use gluur_core::{busy, steps};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};

use crate::layout::{ENC_COMPLETE, ENC_GET_PICTURE, ENC_RELEASE_PICTURE};

/// A video device node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Node {
    /// Memory pools.
    Base,
    /// Settings and connections between the stages.
    Sys,
    /// Video input.
    Vi,
    /// Scaling and colour format.
    Vpss,
    /// The receiver for the HDMI bridge.
    Mipi,
    /// The first encoder channel.
    Encoder,
}

impl Node {
    pub const CAPTURE: [Node; 5] = [Node::Base, Node::Sys, Node::Vi, Node::Vpss, Node::Mipi];
    const COUNT: usize = 6;

    pub fn path(self) -> &'static str {
        match self {
            Node::Base => "/dev/cvi-base",
            Node::Sys => "/dev/cvi-sys",
            Node::Vi => "/dev/cvi-vi",
            Node::Vpss => "/dev/cvi-vpss",
            Node::Mipi => "/dev/cvi-mipi-rx",
            Node::Encoder => "/dev/cvi_vc_enc0",
        }
    }
}

/// A request to a driver. The sizes are those that the driver reads or writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    pub node: Node,
    pub number: u32,
    pub size: usize,
    /// For errors.
    pub name: &'static str,
}

/// A part of an argument. The address of every part but the first is written into the part before it, at `at`.
pub struct Part<'a> {
    pub at: usize,
    pub bytes: &'a mut [u8],
}

#[derive(Debug)]
pub enum Fail {
    /// The driver refused with its own code.
    Status(&'static str, u32),
    Io(&'static str, io::Error),
}

impl Fail {
    /// The part of the code that means the same for all drivers.
    pub fn number(&self) -> Option<u32> {
        match self {
            Fail::Status(_, code) => Some(code & 0xff),
            Fail::Io(..) => None,
        }
    }
}

pub const NO_OBJECT: u32 = 0x05;
pub const EXISTS: u32 = 0x04;
pub const EMPTY_SLOT: u32 = 0x02;
pub const NO_MEMORY: u32 = 0x0c;
pub const NOTHING_YET: u32 = 0x12;
pub const WAIT_ENDED: u32 = 0x4b;

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fail::Io(what, e) => write!(f, "{what}: {e}"),
            Fail::Status(what, code) => {
                let text = match code & 0xff {
                    EMPTY_SLOT => "nothing in this slot",
                    0x03 => "bad value",
                    EXISTS => "exists already",
                    NO_OBJECT => "does not exist",
                    0x06 => "null pointer, or the encoder firmware is missing",
                    0x07 => "not set up",
                    0x08 => "not supported",
                    0x09 => "not allowed now",
                    NO_MEMORY => "out of memory",
                    0x10 => "not ready",
                    NOTHING_YET => "busy",
                    _ => "failed",
                };
                write!(f, "{what}: driver code {code:#010x} ({text})")
            }
        }
    }
}

impl From<Fail> for io::Error {
    fn from(f: Fail) -> Self {
        io::Error::other(f.to_string())
    }
}

/// What the video pipeline needs from the kernel. Tests have their own.
pub trait Kernel {
    /// Opens a node, or opens it again. Only before the role gives up its rights, so the encoder stays open between two uses.
    fn open(&mut self, node: Node) -> Result<(), Fail>;
    fn close(&mut self, node: Node);
    /// Sends a request. `parts` is empty for a request without an argument.
    fn call(&mut self, r: Request, parts: &mut [Part<'_>]) -> Result<(), Fail>;
    /// Appends bytes of an encoded picture. The range must come from the driver.
    fn copy(&mut self, address: u64, length: usize, to: &mut Vec<u8>) -> Result<(), Fail>;
    /// Fills a part of a memory pool. The range must come from the driver.
    fn fill(&mut self, address: u64, length: usize, byte: u8) -> Result<(), Fail>;
    /// Connects the pins of the chip to the video receiver.
    fn set_pins(&mut self) -> Result<(), Fail>;
    /// Whether memory pools exist, from this process or an earlier one.
    fn has_pools(&self) -> Option<bool>;
}

const PAGE: usize = 4096;
const MEMORY: &str = "/dev/mem";

/// The pins of the receiver: ten registers of the pin multiplexer. Nothing else in that block may be touched.
const PINS_FIRST: u64 = 0x0300_116c;
const PINS: usize = 10;
const PIN_VALUE: u32 = 3;

pub struct Hardware {
    nodes: [Option<File>; Node::COUNT],
    /// For reading encoded pictures. Uncached, so that a read always sees the current picture.
    memory: File,
}

fn open_memory(write: bool) -> Result<File, Fail> {
    OpenOptions::new()
        .read(true)
        .write(write)
        .custom_flags(libc::O_SYNC)
        .open(MEMORY)
        .map_err(|e| Fail::Io(MEMORY, e))
}

impl Hardware {
    pub fn new() -> Result<Self, Fail> {
        Ok(Hardware {
            nodes: Default::default(),
            memory: open_memory(false)?,
        })
    }
}

impl Kernel for Hardware {
    fn open(&mut self, node: Node) -> Result<(), Fail> {
        let slot = &mut self.nodes[node as usize];
        *slot = None;
        let file = OpenOptions::new().read(true).write(true).open(node.path());
        *slot = Some(file.map_err(|e| Fail::Io(node.path(), e))?);
        Ok(())
    }

    fn close(&mut self, node: Node) {
        self.nodes[node as usize] = None;
    }

    fn call(&mut self, r: Request, parts: &mut [Part<'_>]) -> Result<(), Fail> {
        let Some(file) = &self.nodes[r.node as usize] else {
            return Err(Fail::Io(r.name, io::ErrorKind::NotConnected.into()));
        };
        // The driver does not know how much room there is, so a wrong size must never get there.
        let size = parts.first().map_or(0, |p| p.bytes.len());
        assert_eq!(size, r.size, "{}", r.name);
        // Every part must be there for as long as the call runs, which the borrow of `parts` ensures.
        for i in (1..parts.len()).rev() {
            let address = (parts[i].bytes.as_mut_ptr() as u64).to_le_bytes();
            let at = parts[i].at;
            parts[i - 1].bytes[at..at + 8].copy_from_slice(&address);
        }
        let argument = parts
            .first_mut()
            .map_or(std::ptr::null_mut(), |p| p.bytes.as_mut_ptr());
        loop {
            // SAFETY: the argument has the size that the driver expects for this request (checked above), and the addresses inside it
            // point to the following parts, whose sizes are checked by the caller's constants. All are exclusively borrowed.
            let status = unsafe { libc::ioctl(file.as_raw_fd(), r.number as _, argument) };
            // The drivers return their own codes as the result. They are no error numbers, so `errno` is not set for them.
            match status {
                0 => return Ok(()),
                -1 => {
                    let e = io::Error::last_os_error();
                    if e.kind() != io::ErrorKind::Interrupted {
                        return Err(Fail::Io(r.name, e));
                    }
                }
                code => return Err(Fail::Status(r.name, code as u32)),
            }
        }
    }

    fn copy(&mut self, address: u64, length: usize, to: &mut Vec<u8>) -> Result<(), Fail> {
        let map = Map::new(&self.memory, address, length, false)?;
        to.reserve(length);
        // Uncached memory is slow for every access, so take as much as possible at once: whole aligned words in the middle.
        let start = map.start;
        let head = start.align_offset(8).min(length);
        let words = (length - head) / 8;
        // SAFETY: all reads are inside the mapping, which covers `length` bytes from `start`; the words are aligned.
        unsafe {
            for i in 0..head {
                to.push(start.add(i).read_volatile());
            }
            let middle = start.add(head).cast::<u64>();
            for i in 0..words {
                to.extend_from_slice(&middle.add(i).read_volatile().to_ne_bytes());
            }
            for i in head + words * 8..length {
                to.push(start.add(i).read_volatile());
            }
        }
        Ok(())
    }

    fn fill(&mut self, address: u64, length: usize, byte: u8) -> Result<(), Fail> {
        // Opened only for this moment: nothing else needs to write.
        let map = Map::new(&open_memory(true)?, address, length, true)?;
        for i in 0..length {
            // SAFETY: inside the mapping, which is writable and covers `length` bytes from `start`.
            unsafe { map.start.add(i).write_volatile(byte) };
        }
        Ok(())
    }

    fn set_pins(&mut self) -> Result<(), Fail> {
        let map = Map::new(&open_memory(true)?, PINS_FIRST, PINS * 4, true)?;
        let first = map.start.cast::<u32>();
        for i in 0..PINS {
            // SAFETY: inside the mapping of these ten registers, and aligned, because the first address is.
            let now = unsafe {
                let register = first.add(i);
                if register.read_volatile() != PIN_VALUE {
                    register.write_volatile(PIN_VALUE);
                }
                register.read_volatile()
            };
            if now != PIN_VALUE {
                return Err(Fail::Io(
                    "video pins",
                    io::Error::other(format!("pin {i} stays at {now}")),
                ));
            }
        }
        Ok(())
    }

    fn has_pools(&self) -> Option<bool> {
        let text = std::fs::read_to_string("/proc/cvitek/vb").ok()?;
        Some(!text.contains("not inited"))
    }
}

/// Writes each step down before it is done, and when it is done, if a test asked for that.
pub struct Logged<K> {
    kernel: K,
    /// Pictures since the encoder started.
    pictures: u32,
}

impl<K> Drop for Logged<K> {
    fn drop(&mut self) {
        steps::note("close what is still open");
    }
}

impl<K: Kernel> Logged<K> {
    pub fn new(kernel: K) -> Self {
        Logged {
            kernel,
            pictures: 0,
        }
    }

    fn log<T>(&mut self, what: impl FnOnce() -> String, work: impl FnOnce(&mut K) -> T) -> T {
        // Of the many pictures only some, or the disk would slow down the test.
        if !steps::is_open() || (self.pictures > 3 && !self.pictures.is_multiple_of(100)) {
            return work(&mut self.kernel);
        }
        let what = what();
        steps::note(&what);
        let result = work(&mut self.kernel);
        steps::note(format!("done: {what}"));
        result
    }
}

impl<K: Kernel> Kernel for Logged<K> {
    fn open(&mut self, node: Node) -> Result<(), Fail> {
        self.pictures = 0;
        self.log(|| format!("open {}", node.path()), |k| k.open(node))
    }

    fn close(&mut self, node: Node) {
        self.pictures = 0;
        self.log(|| format!("close {}", node.path()), |k| k.close(node));
    }

    fn call(&mut self, r: Request, parts: &mut [Part<'_>]) -> Result<(), Fail> {
        match r {
            ENC_GET_PICTURE => self.pictures += 1,
            ENC_RELEASE_PICTURE | ENC_COMPLETE => {}
            _ => self.pictures = 0,
        }
        let start: Vec<u8> = parts
            .first()
            .map_or(Vec::new(), |p| p.bytes.iter().copied().take(8).collect());
        let picture = self.pictures;
        let what = || {
            format!(
                "{} {:#010x} {} {start:02x?}, picture {picture}",
                r.node.path(),
                r.number,
                r.name
            )
        };
        let result = busy::during(|| self.log(what, |k| k.call(r, parts)));
        // Refused requests are often normal, for example when there is nothing to remove.
        if let Err(f) = &result
            && r != ENC_GET_PICTURE
        {
            steps::note(format!("answer: {f}"));
        }
        result
    }

    fn copy(&mut self, address: u64, length: usize, to: &mut Vec<u8>) -> Result<(), Fail> {
        self.log(
            || format!("read {length} bytes of a picture at {address:#x}"),
            |k| k.copy(address, length, to),
        )
    }

    fn fill(&mut self, address: u64, length: usize, byte: u8) -> Result<(), Fail> {
        self.log(
            || format!("fill {length} bytes at {address:#x}"),
            |k| k.fill(address, length, byte),
        )
    }

    fn set_pins(&mut self) -> Result<(), Fail> {
        self.log(|| "set the pins".into(), K::set_pins)
    }

    fn has_pools(&self) -> Option<bool> {
        steps::note("read /proc/cvitek/vb");
        self.kernel.has_pools()
    }
}

/// A range of physical memory, mapped while this exists.
struct Map {
    whole: *mut std::ffi::c_void,
    size: usize,
    /// The first byte that was asked for.
    start: *mut u8,
}

impl Map {
    fn new(memory: &File, address: u64, length: usize, write: bool) -> Result<Map, Fail> {
        let bad = || Fail::Io(MEMORY, io::ErrorKind::InvalidInput.into());
        let before = (address % PAGE as u64) as usize;
        let size = before
            .checked_add(length)
            .and_then(|n| n.checked_next_multiple_of(PAGE))
            .ok_or_else(bad)?;
        if address == 0 || length == 0 || address.checked_add(size as u64).is_none() {
            return Err(bad());
        }
        let protection = if write {
            ProtFlags::READ | ProtFlags::WRITE
        } else {
            ProtFlags::READ
        };
        // SAFETY: a new mapping at a place that the kernel chooses; it does not replace anything.
        let whole = unsafe {
            mmap(
                std::ptr::null_mut(),
                size,
                protection,
                MapFlags::SHARED,
                memory,
                address - before as u64,
            )
        };
        let whole = whole.map_err(|e| Fail::Io(MEMORY, e.into()))?;
        // SAFETY: `before` is less than the size of the mapping.
        let start = unsafe { whole.cast::<u8>().add(before) };
        Ok(Map { whole, size, start })
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: this mapping was made in `new`, and nothing keeps a pointer into it.
        let _ = unsafe { munmap(self.whole, self.size) };
    }
}

/// The I2C bus of the HDMI bridge.
pub struct BridgeBus(File);

impl BridgeBus {
    pub fn open() -> io::Result<Self> {
        const BUS: &str = "/dev/i2c-4";
        const ADDRESS: libc::c_ulong = 0x2b;
        /// `I2C_SLAVE` of Linux. It fails if a driver uses this address; we never force it.
        const SET_ADDRESS: u32 = 0x0703;
        let file = OpenOptions::new().read(true).write(true).open(BUS)?;
        // SAFETY: the argument of this request is a number.
        if unsafe { libc::ioctl(file.as_raw_fd(), SET_ADDRESS as _, ADDRESS) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(BridgeBus(file))
    }
}

impl crate::bridge::Bus for BridgeBus {
    // Each call is one transfer, so a short one must not be continued.
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        match io::Write::write(&mut self.0, bytes)? {
            n if n == bytes.len() => Ok(()),
            _ => Err(io::ErrorKind::WriteZero.into()),
        }
    }

    fn read(&mut self, bytes: &mut [u8]) -> io::Result<()> {
        match io::Read::read(&mut self.0, bytes)? {
            n if n == bytes.len() => Ok(()),
            _ => Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_every_alignment_exactly() {
        let path = std::env::temp_dir().join(format!("gluur-map-{}", std::process::id()));
        let content: Vec<u8> = (0..3 * PAGE).map(|i| (i * 7 % 251) as u8).collect();
        std::fs::write(&path, &content).unwrap();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        let mut k = Hardware {
            nodes: Default::default(),
            memory: file,
        };
        for start in (1..20).chain(PAGE - 9..PAGE + 9) {
            for length in (1..20).chain([PAGE - 1, PAGE, PAGE + 13]) {
                let mut to = vec![1, 2];
                k.copy(start as u64, length, &mut to).unwrap();
                assert_eq!(to[..2], [1, 2]);
                assert_eq!(to[2..], content[start..start + length], "{start} {length}");
            }
        }
        for (address, length) in [(0, 1), (5, 0), (u64::MAX - 5, 10), (5, usize::MAX)] {
            assert!(k.copy(address, length, &mut Vec::new()).is_err());
        }
    }
}
