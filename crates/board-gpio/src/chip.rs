//! A GPIO chip of Linux and the lines that we have of it. The only part of this crate with `unsafe` code.
//!
//! The numbers and the places of the fields are those of `linux/gpio.h`, printed by a small program. They are the same on all systems.
#![allow(unsafe_code)]

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

const CHIP_INFO: u32 = 0x8044_b401;
const LINE_INFO: u32 = 0xc100_b405;
const GET_LINES: u32 = 0xc250_b407;
const GET_VALUES: u32 = 0xc010_b40e;
const SET_VALUES: u32 = 0xc010_b40f;

/// Everything that is used after a role gave up its rights.
pub const REQUESTS: [u32; 2] = [GET_VALUES, SET_VALUES];

const USED: u64 = 1;
const ACTIVE_LOW: u64 = 2;
const INPUT: u64 = 4;
const OUTPUT: u64 = 8;
const PULL_UP: u64 = 0x100;
const PULL_DOWN: u64 = 0x200;
/// Changes in both directions.
const EDGES: u64 = 0x10 | 0x20;
const FLAGS_ATTRIBUTE: u32 = 1;
const VALUES_ATTRIBUTE: u32 = 2;
const DEBOUNCE_ATTRIBUTE: u32 = 3;
/// A contact can close and open some times within this, in microseconds.
const BOUNCE: u64 = 10_000;

/// What the kernel shows as the user of our lines.
pub const US: &str = "gluur";

/// One line that we want, by its number on the chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub number: u32,
    /// A low level means "pressed" or "lit".
    pub low: bool,
    pub output: bool,
    /// Tell of each change, for [`Lines::into_events`].
    pub edges: bool,
}

/// The argument of a request, with the alignment that the fields need.
#[repr(C, align(8))]
struct Argument<const N: usize>([u8; N]);

impl<const N: usize> Argument<N> {
    fn new() -> Self {
        Argument([0; N])
    }

    fn u32(&self, at: usize) -> u32 {
        u32::from_ne_bytes(self.0[at..at + 4].try_into().expect("four bytes"))
    }

    fn u64(&self, at: usize) -> u64 {
        u64::from_ne_bytes(self.0[at..at + 8].try_into().expect("eight bytes"))
    }

    fn put(&mut self, at: usize, bytes: &[u8]) {
        self.0[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// The text of 32 bytes at this place.
    fn text(&self, at: usize) -> String {
        let bytes = self.0[at..at + 32].split(|b| *b == 0).next();
        String::from_utf8_lossy(bytes.unwrap_or_default()).into_owned()
    }

    fn call(&mut self, fd: &impl AsRawFd, request: u32) -> io::Result<()> {
        // The kernel's header puts the size of the argument into the number of each request.
        assert_eq!((request >> 16 & 0x3fff) as usize, N);
        // SAFETY: the argument has the size and the alignment that belong to this request, it is ours alone during the call, and none of
        // these requests has an address in it or keeps the one of the argument.
        let r = unsafe { libc::ioctl(fd.as_raw_fd(), request as _, self.0.as_mut_ptr()) };
        if r < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

/// The label of a chip and how many lines it has.
pub fn chip(chip: &File) -> io::Result<(String, u32)> {
    let mut a = Argument::<68>::new();
    a.call(chip, CHIP_INFO)?;
    Ok((a.text(32), a.u32(64)))
}

/// Who uses a line now; that can be a part of the kernel or another program.
pub fn user(chip: &File, number: u32) -> io::Result<Option<String>> {
    let mut a = Argument::<256>::new();
    a.put(64, &number.to_ne_bytes());
    a.call(chip, LINE_INFO)?;
    Ok((a.u64(72) & USED != 0).then(|| a.text(32)))
}

/// Whether something gives this line a level: somebody uses it, or it was made an output before, for example when the device started.
pub fn is_driven(chip: &File, number: u32) -> io::Result<bool> {
    let mut a = Argument::<256>::new();
    a.put(64, &number.to_ne_bytes());
    a.call(chip, LINE_INFO)?;
    Ok(a.u64(72) & (USED | OUTPUT) != 0)
}

fn request(lines: &[Line]) -> Argument<592> {
    let mut a = Argument::<592>::new();
    a.put(256, US.as_bytes());
    a.put(560, &(lines.len() as u32).to_ne_bytes());
    let (mut outputs, mut attributes) = (0u64, 0u32);
    // `config` is at 288: the flags of all lines, how many attributes there are, and at 32 the attributes with 24 bytes each: what it
    // is about, 4 unused bytes, the value, and the lines that it is for.
    let mut attribute = |a: &mut Argument<592>, kind: u32, value: u64, mask: u64| {
        let at = 288 + 32 + 24 * attributes as usize;
        a.put(at, &kind.to_ne_bytes());
        a.put(at + 8, &value.to_ne_bytes());
        a.put(at + 16, &mask.to_ne_bytes());
        attributes += 1;
        a.put(288 + 8, &attributes.to_ne_bytes());
    };
    for (i, line) in lines.iter().enumerate() {
        a.put(4 * i, &line.number.to_ne_bytes());
        let mut flags = if line.low { ACTIVE_LOW } else { 0 };
        flags |= match (line.output, line.low) {
            (true, _) => OUTPUT,
            // So that an open contact, or one without a cable, means "not lit".
            (false, true) => INPUT | PULL_UP,
            (false, false) => INPUT | PULL_DOWN,
        };
        if line.edges {
            flags |= EDGES;
        }
        outputs |= u64::from(line.output) << i;
        attribute(&mut a, FLAGS_ATTRIBUTE, flags, 1 << i);
    }
    let edges = (0..).zip(lines).filter(|(_, l)| l.edges);
    let edges = edges.fold(0, |all, (i, _)| all | 1u64 << i);
    if edges != 0 {
        // This value has 4 bytes, at the same place.
        let value = u64::from_ne_bytes({
            let mut b = [0; 8];
            b[..4].copy_from_slice(&(BOUNCE as u32).to_ne_bytes());
            b
        });
        attribute(&mut a, DEBOUNCE_ATTRIBUTE, value, edges);
    }
    // In the same step as they become outputs: not pressed. So there is no moment with another level.
    if outputs != 0 {
        attribute(&mut a, VALUES_ATTRIBUTE, 0, outputs);
    }
    a
}

/// Lines that belong to us as long as this, or a copy of it in another process, is open.
#[derive(Debug)]
pub struct Lines(OwnedFd);

impl Lines {
    /// Takes all of them or none. The outputs begin with "not pressed".
    pub fn take(chip: &File, lines: &[Line]) -> io::Result<Self> {
        // Each has an attribute, and there is room for ten.
        assert!((1..=8).contains(&lines.len()));
        let mut a = request(lines);
        a.call(chip, GET_LINES)?;
        // SAFETY: the kernel has just made this descriptor for us, and nobody else knows it.
        Ok(Lines(unsafe { OwnedFd::from_raw_fd(a.u32(588) as i32) }))
    }

    pub fn from_fd(fd: OwnedFd) -> Self {
        Lines(fd)
    }

    /// A file with an event for each change. Reading it does not wait.
    pub fn into_events(self) -> io::Result<File> {
        // SAFETY: this changes only a flag of our own open file.
        if unsafe { libc::fcntl(self.0.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(self.0.into())
    }

    pub fn copy(&self) -> io::Result<OwnedFd> {
        self.0.try_clone()
    }

    /// One bit for each line in `mask`: whether it is pressed or lit.
    pub fn get(&self, mask: u64) -> io::Result<u64> {
        let mut a = Argument::<16>::new();
        a.put(8, &mask.to_ne_bytes());
        a.call(&self.0, GET_VALUES)?;
        Ok(a.u64(0) & mask)
    }

    pub fn set(&self, values: u64, mask: u64) -> io::Result<()> {
        let mut a = Argument::<16>::new();
        a.put(0, &values.to_ne_bytes());
        a.put(8, &mask.to_ne_bytes());
        a.call(&self.0, SET_VALUES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_output_begins_as_not_pressed() {
        let line = |number, low, output| Line {
            number,
            low,
            output,
            edges: false,
        };
        let a = request(&[
            line(23, false, true),
            line(27, true, true),
            line(24, true, false),
        ]);
        assert_eq!([a.u32(0), a.u32(4), a.u32(8), a.u32(560)], [23, 27, 24, 3]);
        assert_eq!(a.text(256), "gluur");
        assert_eq!((a.u64(288), a.u32(296)), (0, 4));
        let attribute = |i: usize| {
            let at = 320 + 24 * i;
            (a.u32(at), a.u64(at + 8), a.u64(at + 16))
        };
        assert_eq!(attribute(0), (1, OUTPUT, 1));
        assert_eq!(attribute(1), (1, OUTPUT | ACTIVE_LOW, 2));
        assert_eq!(attribute(2), (1, INPUT | ACTIVE_LOW | PULL_UP, 4));
        // The values are not levels: 0 is "not pressed" for both.
        assert_eq!(attribute(3), (2, 0, 3));
        // Only a light: nothing is an output, and nothing has a value.
        let a = request(&[line(24, false, false)]);
        assert_eq!((a.u32(296), a.u64(328)), (1, INPUT | PULL_DOWN));
        let button = Line {
            edges: true,
            ..line(17, true, false)
        };
        let a = request(&[button]);
        assert_eq!(a.u64(328), INPUT | PULL_UP | ACTIVE_LOW | EDGES);
        assert_eq!([a.u32(344), a.u32(352)], [3, 10_000]);
        assert_eq!(a.u64(360), 1);
    }
}
