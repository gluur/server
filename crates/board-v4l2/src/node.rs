//! A video device node of Linux. The only part of this crate with `unsafe` code.
//!
//! The numbers and the places of the fields are those of `linux/videodev2.h`, `linux/v4l2-controls.h`, `linux/v4l2-subdev.h` and
//! `linux/media.h`. They are the same on all systems
//! with 64 bits. With 32 bits, addresses are shorter, so some structures are too: see [`layout`]. The tests compare them with structures
//! that the compiler lays out.
#![allow(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io;
use std::ops::{Deref, DerefMut};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};

use crate::media::Pad;

#[cfg(not(any(target_pointer_width = "64", target_arch = "arm")))]
compile_error!(
    "the arguments of the requests are only known for 64 bits, and for ARM with 32 bits"
);

/// What depends on the length of an address. The size of a structure is also in the number of its request.
#[cfg(target_pointer_width = "64")]
pub(crate) mod layout {
    pub const FORMAT: usize = 208;
    /// Where the picture starts in it.
    pub const PICTURE: usize = 8;
    pub const BUFFER: usize = 88;
    pub const BUFFER_LENGTH: usize = 72;
    pub const PLANE: usize = 64;
    pub const EDID: usize = 40;
    pub const CONTROLS: usize = 32;
    /// Where the address of the list is in it.
    pub const CONTROLS_LIST: usize = 24;
}

/// ARM with 32 bits, with times of 64 bits. Linux knows these since 5.6.
#[cfg(target_arch = "arm")]
pub(crate) mod layout {
    pub const FORMAT: usize = 204;
    pub const PICTURE: usize = 4;
    pub const BUFFER: usize = 80;
    pub const BUFFER_LENGTH: usize = 68;
    pub const PLANE: usize = 60;
    pub const EDID: usize = 36;
    pub const CONTROLS: usize = 24;
    pub const CONTROLS_LIST: usize = 20;
}

use layout::*;

/// The number of a request that the driver reads and answers, with the size of its structure.
const fn both_ways(size: usize, number: u32) -> u32 {
    0xc000_5600 | (size as u32) << 16 | number
}

const QUERY_CAPABILITY: u32 = 0x8068_5600;
const LIST_FORMATS: u32 = 0xc040_5602;
const SET_FORMAT: u32 = both_ways(FORMAT, 0x05);
const REQUEST_BUFFERS: u32 = 0xc014_5608;
const QUERY_BUFFER: u32 = both_ways(BUFFER, 0x09);
const QUEUE: u32 = both_ways(BUFFER, 0x0f);
const EXPORT: u32 = 0xc040_5610;
const DEQUEUE: u32 = both_ways(BUFFER, 0x11);
const START: u32 = 0x4004_5612;
const STOP: u32 = 0x4004_5613;
const SET_INTERVAL: u32 = 0xc0cc_5616;
const LIST_INPUTS: u32 = 0xc050_561a;
const SET_CONTROL: u32 = both_ways(CONTROLS, 0x48);
const SET_INPUT: u32 = 0xc004_5627;
const GET_EDID: u32 = both_ways(EDID, 0x28);
const SET_EDID: u32 = both_ways(EDID, 0x29);
const LIST_SIZES: u32 = 0xc02c_564a;
const LIST_INTERVALS: u32 = 0xc034_564b;
const SET_TIMINGS: u32 = 0xc084_5657;
const NEXT_EVENT: u32 = 0x8088_5659;
const SUBSCRIBE: u32 = 0x4020_565a;
const SET_SELECTION: u32 = 0xc040_565f;
const QUERY_TIMINGS: u32 = 0x8084_5663;
const TIMINGS_LIMITS: u32 = 0xc090_5664;
const GET_BUS_FORMAT: u32 = 0xc058_5604;
const SET_BUS_FORMAT: u32 = 0xc058_5605;
const GET_GRAPH: u32 = 0xc048_7c04;
const SET_LINK: u32 = 0xc034_7c03;

/// Everything that is used after the role gave up its rights.
pub const REQUESTS: [u32; 17] = [
    LIST_FORMATS,
    SET_FORMAT,
    REQUEST_BUFFERS,
    QUERY_BUFFER,
    QUEUE,
    EXPORT,
    DEQUEUE,
    START,
    STOP,
    SET_INTERVAL,
    SET_CONTROL,
    SET_TIMINGS,
    NEXT_EVENT,
    SET_SELECTION,
    QUERY_TIMINGS,
    GET_BUS_FORMAT,
    SET_BUS_FORMAT,
];

const MMAP: u32 = 1;
const DMABUF: u32 = 4;
const PROGRESSIVE: u32 = 1;
const SOURCE_CHANGE: u32 = 5;
/// The structure has the newer fields behind this one.
const MAGIC: u32 = 0xfeed_cafe;

/// Four letters that name a format of pictures.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Code(pub [u8; 4]);

impl std::fmt::Debug for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0.escape_ascii())
    }
}

impl Code {
    pub const UYVY: Code = Code(*b"UYVY");
    pub const YUYV: Code = Code(*b"YUYV");
    pub const NV12: Code = Code(*b"NV12");
    pub const YU12: Code = Code(*b"YU12");
    pub const MJPG: Code = Code(*b"MJPG");
    /// 16 bits for each dot, red in the highest ones.
    pub const RGBP: Code = Code(*b"RGBP");
    pub const H264: Code = Code(*b"H264");
}

/// `v4l2_mbus_framefmt`: how pictures go from one part of an input to the next.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct BusFormat([u8; 48]);

impl BusFormat {
    pub fn new(code: u32, size: (u32, u32)) -> Self {
        let mut b = [0; 48];
        put(&mut b, 0, size.0);
        put(&mut b, 4, size.1);
        put(&mut b, 8, code);
        put(&mut b, 12, PROGRESSIVE);
        BusFormat(b)
    }

    pub fn code(&self) -> u32 {
        get(&self.0, 8)
    }

    pub fn size(&self) -> (u32, u32) {
        (get(&self.0, 0), get(&self.0, 4))
    }

    /// As in [`Format`].
    pub fn colours(&self) -> [u32; 4] {
        let short = |at: usize| u16::from_le_bytes([self.0[at], self.0[at + 1]]).into();
        [get(&self.0, 16), short(20), short(22), short(24)]
    }
}

impl std::fmt::Debug for BusFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (width, height) = self.size();
        write!(f, "{width}x{height} {:#x}", self.code())
    }
}

/// The two directions of a device. An encoder takes pictures in at `Out` and gives the stream at `In`; a camera has only `In`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    In,
    Out,
}

/// How the bytes of a picture are laid out. All colours are in one piece of memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Format {
    pub code: Code,
    pub width: u32,
    pub height: u32,
    /// Bytes from one line to the next, of the brightness if the colours are apart. 0: the driver decides.
    pub stride: u32,
    /// Bytes of the whole picture. 0: the driver decides.
    pub size: u32,
    /// What the colours mean: `colorspace`, `ycbcr_enc`, `quantization` and `xfer_func`. They only go from the input to the encoder.
    pub colours: [u32; 4],
}

/// `v4l2_dv_timings` of a digital signal.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Timings(pub [u8; 132]);

impl Timings {
    fn u32(&self, at: usize) -> u32 {
        get(&self.0, at)
    }

    pub fn size(&self) -> (u32, u32) {
        (self.u32(4), self.u32(8))
    }

    pub fn is_interlaced(&self) -> bool {
        self.u32(12) != 0
    }

    /// Pictures per second, or 0 if the driver does not know.
    pub fn fps(&self) -> u32 {
        let clock = u64::from(self.u32(20)) | u64::from(self.u32(24)) << 32;
        let sum =
            |first: usize| -> u64 { (0..3).map(|i| u64::from(self.u32(first + 4 * i))).sum() };
        let (width, height) = self.size();
        let all = (u64::from(width) + sum(28)) * (u64::from(height) + sum(40));
        ((clock + all / 2).checked_div(all).unwrap_or(0)) as u32
    }
}

/// A buffer that the driver has given back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Done {
    pub index: u32,
    pub used: usize,
    pub complete: bool,
    pub broken: bool,
    /// Microseconds.
    pub time: u64,
}

/// What goes into the queue.
#[derive(Debug, Clone, Copy)]
pub enum Fill<'a> {
    /// The driver writes into its own buffer.
    Empty,
    /// The driver writes into the memory of another device, or reads all of it.
    Into(BorrowedFd<'a>, usize),
    /// So many bytes for the driver, and their time in microseconds.
    Full(usize, u64),
}

pub struct Input {
    /// It gets a digital signal with timings, such as HDMI.
    pub digital: bool,
}

pub struct Named {
    pub driver: String,
    pub name: String,
    pub captures: bool,
    pub encodes: bool,
    /// Other devices bring the pictures here, and somebody has to set them up.
    pub in_parts: bool,
}

pub(crate) fn get(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn put(b: &mut [u8], at: usize, value: u32) {
    b[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn text(b: &[u8]) -> String {
    let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    b[..end].escape_ascii().to_string()
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// What the rest of this crate needs from a device. Tests have an encoder that is not there.
pub trait Node {
    fn fd(&self) -> BorrowedFd<'_>;
    fn formats(&self, way: Way) -> Vec<Code>;
    /// Returns what the driver made of it.
    fn set_format(&self, way: Way, format: &Format) -> io::Result<Format>;
    /// Only this part of the pictures that go in counts, from the corner at the top left.
    fn crop(&self, width: u32, height: u32) -> io::Result<()>;
    fn set_interval(&self, way: Way, fps: u32) -> io::Result<()>;
    fn set_control(&self, id: u32, value: i32) -> io::Result<()>;
    /// Makes buffers, in memory of this device or for that of another one, and returns how many. 0 frees them.
    fn request(&self, way: Way, count: u32, foreign: bool) -> io::Result<u32>;
    fn map(&self, way: Way, index: u32) -> io::Result<Map>;
    fn export(&self, way: Way, index: u32) -> io::Result<OwnedFd>;
    fn queue(&self, way: Way, index: u32, fill: Fill<'_>, foreign: bool) -> io::Result<()>;
    /// `None` if there is nothing yet.
    fn dequeue(&self, way: Way, foreign: bool) -> io::Result<Option<Done>>;
    fn start(&self, way: Way) -> io::Result<()>;
    /// All buffers come back.
    fn stop(&self, way: Way) -> io::Result<()>;
}

/// The memory of a buffer, visible to us.
pub struct Map {
    start: *mut u8,
    length: usize,
}

impl Map {
    /// The memory of a buffer that another device owns.
    pub fn of(memory: BorrowedFd<'_>, length: usize) -> io::Result<Self> {
        Map::new(&File::from(memory.try_clone_to_owned()?), 0, length)
    }

    pub(crate) fn new(file: &File, offset: u64, length: usize) -> io::Result<Self> {
        let how = ProtFlags::READ | ProtFlags::WRITE;
        // SAFETY: a new mapping at a place that the kernel chooses.
        let start = unsafe {
            mmap(
                std::ptr::null_mut(),
                length,
                how,
                MapFlags::SHARED,
                file,
                offset,
            )?
        };
        Ok(Map {
            start: start.cast(),
            length,
        })
    }
}

impl Deref for Map {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        // SAFETY: the mapping has this length and lives as long as we. The driver may change the content only between `queue` and
        // `dequeue`, and then nobody here looks at it; every content is valid.
        unsafe { std::slice::from_raw_parts(self.start, self.length) }
    }
}

impl DerefMut for Map {
    fn deref_mut(&mut self) -> &mut [u8] {
        // SAFETY: as above, and we are borrowed exclusively. Each buffer is mapped once, with the right to write.
        unsafe { std::slice::from_raw_parts_mut(self.start, self.length) }
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: this mapping is ours, and nothing borrows from it any more.
        let _ = unsafe { munmap(self.start.cast(), self.length) };
    }
}

pub struct Device {
    file: File,
    /// Its requests have a list with the parts of a picture. We only use formats with one part.
    planes: bool,
}

/// Puts an address into a structure.
fn put_address(b: &mut [u8], at: usize, address: *mut u8) {
    let a = (address as usize).to_ne_bytes();
    b[at..at + a.len()].copy_from_slice(&a);
}

impl Device {
    /// `None`: this is a device of another kind.
    pub fn open(path: &Path) -> io::Result<Option<(Self, Named)>> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)?;
        let mut d = Device {
            file,
            planes: false,
        };
        let mut b = [0; 104];
        if d.ask(QUERY_CAPABILITY, &mut b).is_err() {
            return Ok(None);
        }
        // What this node can do, if the driver tells it apart from what the whole device can do.
        let all = get(&b, 84);
        let can = if all & 0x8000_0000 != 0 {
            get(&b, 88)
        } else {
            all
        };
        let has = |bit: u32| can & bit != 0;
        d.planes = has(0x1000) || has(0x4000);
        let streams = has(0x0400_0000);
        let named = Named {
            driver: text(&b[..16]),
            name: text(&b[16..48]),
            captures: streams && (has(1) || has(0x1000)),
            encodes: streams && (has(0x8000) || has(0x4000)),
            in_parts: has(0x2000_0000),
        };
        Ok(Some((d, named)))
    }

    /// A part of an input, or the media device that knows how the parts are connected. These have requests of their own.
    pub fn open_part(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)?;
        Ok(Device {
            file,
            planes: false,
        })
    }

    /// Whether this part of an input gets a digital signal with timings.
    pub fn has_timings(&self) -> bool {
        self.ask(TIMINGS_LIMITS, &mut [0; 144]).is_ok()
    }

    /// The fastest clock of a signal that this part of an input can pass on, in Hz.
    pub fn fastest_clock(&self) -> u64 {
        let mut b = [0; 144];
        match self.ask(TIMINGS_LIMITS, &mut b) {
            Ok(()) => u64::from(get(&b, 40)) | u64::from(get(&b, 44)) << 32,
            Err(_) => 0,
        }
    }

    /// The format that is in use at a pad.
    pub fn bus_format(&self, pad: u32) -> io::Result<BusFormat> {
        self.ask_bus_format(GET_BUS_FORMAT, pad, &BusFormat([0; 48]))
    }

    /// Returns what the driver made of it.
    pub fn set_bus_format(&self, pad: u32, format: &BusFormat) -> io::Result<BusFormat> {
        self.ask_bus_format(SET_BUS_FORMAT, pad, format)
    }

    fn ask_bus_format(&self, request: u32, pad: u32, f: &BusFormat) -> io::Result<BusFormat> {
        let mut b = [0; 88];
        // Not only as a trial.
        put(&mut b, 0, 1);
        put(&mut b, 4, pad);
        b[8..56].copy_from_slice(&f.0);
        self.ask(request, &mut b)?;
        let mut is = BusFormat([0; 48]);
        is.0.copy_from_slice(&b[8..56]);
        Ok(is)
    }

    /// The interfaces, pads and links of a media device, as lists of `media_v2_interface`, `media_v2_pad` and `media_v2_link`.
    pub fn graph(&self) -> io::Result<[Vec<u8>; 3]> {
        // Where the count and the address of each list are, and the length of an entry.
        const LISTS: [(usize, usize); 3] = [(24, 112), (40, 32), (56, 40)];
        // It can grow between the two requests.
        for _ in 0..5 {
            let mut b = [0; 72];
            self.ask(GET_GRAPH, &mut b)?;
            let version = b[..8].to_vec();
            // No real device has nearly as many, and with 32 bits the length must not run over.
            if LISTS.iter().any(|(at, _)| get(&b, *at) > 1 << 16) {
                return Err(bad("the input has too many parts"));
            }
            let mut lists = LISTS.map(|(at, length)| vec![0; get(&b, at) as usize * length]);
            // No list of the entities.
            put(&mut b, 8, 0);
            for ((at, _), list) in LISTS.iter().zip(&mut lists) {
                // The address has 64 bits here on all systems.
                let address = list.as_mut_ptr() as usize as u64;
                b[at + 8..at + 16].copy_from_slice(&address.to_le_bytes());
            }
            // SAFETY: each address is that of a list, exclusively borrowed until the call returns, with room for as many entries as the
            // count says. The driver writes no more than that.
            match unsafe { self.call(GET_GRAPH, &mut b) } {
                Err(e) if e.raw_os_error() == Some(libc::ENOSPC) => continue,
                r => r?,
            }
            if b[..8] == version {
                return Ok(lists);
            }
        }
        Err(bad("the parts of the input do not stay the same"))
    }

    /// Switches a link of a media device on.
    pub fn enable(&self, from: Pad, to: Pad) -> io::Result<()> {
        let mut b = [0; 52];
        for (at, pad, flags) in [(0, from, 2), (20, to, 1)] {
            put(&mut b, at, pad.part);
            put(&mut b, at + 4, pad.index);
            put(&mut b, at + 8, flags);
        }
        put(&mut b, 40, 1);
        self.ask(SET_LINK, &mut b)
    }

    /// The argument is a structure without addresses.
    fn ask<const N: usize>(&self, request: u32, argument: &mut [u8; N]) -> io::Result<()> {
        // SAFETY: the argument has no addresses in it, and `call` checks its size.
        unsafe { self.call(request, argument) }
    }

    /// # Safety
    /// Every address in the argument must be valid for what the driver does with it.
    unsafe fn call<const N: usize>(&self, request: u32, argument: &mut [u8; N]) -> io::Result<()> {
        // The size is a part of the number, and the driver reads and writes no more than that.
        const { assert!(N < 1 << 14) };
        assert_eq!((request >> 16) as usize & 0x3fff, N, "{request:#x}");
        #[repr(align(8))]
        struct Aligned<const N: usize>([u8; N]);
        let mut aligned = Aligned(*argument);
        loop {
            // SAFETY: the driver gets as many bytes as the number of the request says, exclusively borrowed and aligned. The caller
            // answers for the addresses in them.
            let r =
                unsafe { libc::ioctl(self.file.as_raw_fd(), request as _, aligned.0.as_mut_ptr()) };
            if r >= 0 {
                *argument = aligned.0;
                return Ok(());
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                *argument = aligned.0;
                return Err(e);
            }
        }
    }

    fn kind(&self, way: Way) -> u32 {
        match (way, self.planes) {
            (Way::In, false) => 1,
            (Way::Out, false) => 2,
            (Way::In, true) => 9,
            (Way::Out, true) => 10,
        }
    }

    pub fn inputs(&self) -> Vec<Input> {
        let one = |i| {
            let mut b = [0; 80];
            put(&mut b, 0, i);
            self.ask(LIST_INPUTS, &mut b).ok()?;
            Some(Input {
                digital: get(&b, 60) & 2 != 0,
            })
        };
        (0..32).map_while(one).collect()
    }

    pub fn set_input(&self, index: u32) -> io::Result<()> {
        self.ask(SET_INPUT, &mut index.to_le_bytes())
    }

    /// The largest size of a format that is not larger than this, for each size that the driver knows.
    pub fn sizes(&self, code: Code, most: (u32, u32)) -> Vec<(u32, u32)> {
        let mut all = Vec::new();
        for i in 0..256 {
            let mut b = [0; 44];
            put(&mut b, 0, i);
            b[4..8].copy_from_slice(&code.0);
            if self.ask(LIST_SIZES, &mut b).is_err() {
                break;
            }
            if get(&b, 8) == 1 {
                all.push((get(&b, 12), get(&b, 16)));
                continue;
            }
            // Any size up to a largest one, in steps.
            let side = |at: usize, most: u32| {
                let (least, largest, step) = (get(&b, at), get(&b, at + 4), get(&b, at + 8).max(1));
                let largest = largest.min(most);
                (largest >= least).then(|| least + (largest - least) / step * step)
            };
            all.extend(side(12, most.0).zip(side(24, most.1)));
            break;
        }
        all.retain(|s| s.0 <= most.0 && s.1 <= most.1);
        all
    }

    /// The most pictures per second at a size, or 0 if the driver does not say.
    pub fn fastest(&self, code: Code, size: (u32, u32)) -> u32 {
        let one = |i| {
            let mut b = [0; 52];
            put(&mut b, 0, i);
            b[4..8].copy_from_slice(&code.0);
            put(&mut b, 8, size.0);
            put(&mut b, 12, size.1);
            self.ask(LIST_INTERVALS, &mut b).ok()?;
            // The first or the shortest time from one picture to the next, as a fraction.
            let (above, below) = (get(&b, 20), get(&b, 24));
            Some((below + above / 2).checked_div(above).unwrap_or(0))
        };
        (0..64).map_while(one).max().unwrap_or(0)
    }

    pub fn timings(&self) -> io::Result<Timings> {
        let mut b = [0; 132];
        self.ask(QUERY_TIMINGS, &mut b)?;
        if get(&b, 0) != 0 {
            return Err(bad("timings of an unknown kind"));
        }
        Ok(Timings(b))
    }

    pub fn set_timings(&self, timings: &Timings) -> io::Result<()> {
        self.ask(SET_TIMINGS, &mut { timings.0 })
    }

    pub fn subscribe(&self, input: u32) -> io::Result<()> {
        let mut b = [0; 32];
        put(&mut b, 0, SOURCE_CHANGE);
        put(&mut b, 4, input);
        self.ask(SUBSCRIBE, &mut b)
    }

    /// Whether the signal changed since the last call.
    pub fn changed(&self) -> bool {
        let mut any = false;
        // The driver keeps only a few of them.
        for _ in 0..16 {
            let mut b = [0; 136];
            if self.ask(NEXT_EVENT, &mut b).is_err() {
                break;
            }
            any |= get(&b, 0) == SOURCE_CHANGE;
        }
        any
    }

    fn edid_request(&self, request: u32, input: u32, data: &mut [u8]) -> io::Result<usize> {
        let mut b = [0; EDID];
        put(&mut b, 0, input);
        put(&mut b, 8, (data.len() / 128) as u32);
        put_address(&mut b, 32, data.as_mut_ptr());
        // SAFETY: the driver reads or writes at most as many blocks of 128 bytes as we say, and that many are there, exclusively
        // borrowed until the call returns.
        unsafe { self.call(request, &mut b)? };
        Ok(get(&b, 8) as usize * 128)
    }

    /// What the computer reads to learn which screen this is.
    pub fn edid(&self, input: u32) -> io::Result<Vec<u8>> {
        let mut data = vec![0; 4 * 128];
        let n = self.edid_request(GET_EDID, input, &mut data)?;
        data.truncate(n);
        Ok(data)
    }

    pub fn set_edid(&self, input: u32, data: &[u8]) -> io::Result<()> {
        self.edid_request(SET_EDID, input, &mut data.to_vec())
            .map(|_| ())
    }

    fn write_format(&self, way: Way, f: &Format) -> [u8; FORMAT] {
        let mut b = [0; FORMAT];
        put(&mut b, 0, self.kind(way));
        let p = &mut b[PICTURE..];
        put(p, 0, f.width);
        put(p, 4, f.height);
        p[8..12].copy_from_slice(&f.code.0);
        put(p, 12, PROGRESSIVE);
        let [space, matrix, range, curve] = f.colours;
        if self.planes {
            put(p, 16, space);
            put(p, 20, f.size);
            put(p, 24, f.stride);
            p[180] = 1;
            (p[182], p[183], p[184]) = (matrix as u8, range as u8, curve as u8);
        } else {
            put(p, 16, f.stride);
            put(p, 20, f.size);
            put(p, 24, space);
            put(p, 28, MAGIC);
            put(p, 36, matrix);
            put(p, 40, range);
            put(p, 44, curve);
        }
        b
    }

    fn read_format(&self, b: &[u8; FORMAT]) -> io::Result<Format> {
        let p = &b[PICTURE..];
        let start = Format {
            code: Code([p[8], p[9], p[10], p[11]]),
            width: get(p, 0),
            height: get(p, 4),
            ..Format::default()
        };
        if !self.planes {
            return Ok(Format {
                stride: get(p, 16),
                size: get(p, 20),
                colours: [get(p, 24), get(p, 36), get(p, 40), get(p, 44)],
                ..start
            });
        }
        if p[180] != 1 {
            return Err(bad("a picture in several parts"));
        }
        Ok(Format {
            size: get(p, 20),
            stride: get(p, 24),
            colours: [get(p, 16), p[182].into(), p[183].into(), p[184].into()],
            ..start
        })
    }

    /// Makes a call about one buffer.
    fn buffer(
        &self,
        request: u32,
        b: &mut [u8; BUFFER],
        plane: &mut [u8; PLANE],
    ) -> io::Result<()> {
        #[repr(align(8))]
        struct Aligned([u8; PLANE]);
        if !self.planes {
            return self.ask(request, b);
        }
        let mut aligned = Aligned(*plane);
        put_address(b, 64, aligned.0.as_mut_ptr());
        put(b, BUFFER_LENGTH, 1);
        // SAFETY: the address is that of a list with one entry, as the length says, exclusively borrowed until the call returns. The
        // entry itself has no address in it.
        let r = unsafe { self.call(request, b) };
        *plane = aligned.0;
        r
    }

    fn new_buffer(&self, way: Way, index: u32, foreign: bool) -> [u8; BUFFER] {
        let mut b = [0; BUFFER];
        put(&mut b, 0, index);
        put(&mut b, 4, self.kind(way));
        put(&mut b, 60, if foreign { DMABUF } else { MMAP });
        b
    }

    fn stream(&self, request: u32, way: Way) -> io::Result<()> {
        self.ask(request, &mut self.kind(way).to_le_bytes())
    }
}

impl Node for Device {
    fn fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }

    fn formats(&self, way: Way) -> Vec<Code> {
        let one = |i| {
            let mut b = [0; 64];
            put(&mut b, 0, i);
            put(&mut b, 4, self.kind(way));
            self.ask(LIST_FORMATS, &mut b).ok()?;
            Some(Code([b[44], b[45], b[46], b[47]]))
        };
        (0..256).map_while(one).collect()
    }

    fn set_format(&self, way: Way, format: &Format) -> io::Result<Format> {
        let mut b = self.write_format(way, format);
        self.ask(SET_FORMAT, &mut b)?;
        let is = self.read_format(&b)?;
        if is.code != format.code {
            return Err(bad("the driver chose another format"));
        }
        Ok(is)
    }

    fn crop(&self, width: u32, height: u32) -> io::Result<()> {
        let mut b = [0; 64];
        // Here the kind is always the one without parts.
        put(&mut b, 0, 2);
        put(&mut b, 20, width);
        put(&mut b, 24, height);
        self.ask(SET_SELECTION, &mut b)?;
        if (get(&b, 12), get(&b, 16), get(&b, 20), get(&b, 24)) != (0, 0, width, height) {
            return Err(bad("the driver chose another part of the picture"));
        }
        Ok(())
    }

    fn set_interval(&self, way: Way, fps: u32) -> io::Result<()> {
        let mut b = [0; 204];
        put(&mut b, 0, self.kind(way));
        put(&mut b, 12, 1);
        put(&mut b, 16, fps);
        self.ask(SET_INTERVAL, &mut b)
    }

    fn set_control(&self, id: u32, value: i32) -> io::Result<()> {
        // A number, its size, a reserved field, and the value in a field of 8 bytes; without gaps.
        let mut control = [0; 20];
        put(&mut control, 0, id);
        put(&mut control, 12, value as u32);
        let mut b = [0; CONTROLS];
        put(&mut b, 4, 1);
        put_address(&mut b, CONTROLS_LIST, control.as_mut_ptr());
        // SAFETY: the address is that of a list with one entry, as the count says, exclusively borrowed until the call returns. Its size
        // is 0, so the value is no address.
        unsafe { self.call(SET_CONTROL, &mut b) }
    }

    fn request(&self, way: Way, count: u32, foreign: bool) -> io::Result<u32> {
        let mut b = [0; 20];
        put(&mut b, 0, count);
        put(&mut b, 4, self.kind(way));
        put(&mut b, 8, if foreign { DMABUF } else { MMAP });
        self.ask(REQUEST_BUFFERS, &mut b)?;
        Ok(get(&b, 0))
    }

    fn map(&self, way: Way, index: u32) -> io::Result<Map> {
        let mut b = self.new_buffer(way, index, false);
        let mut plane = [0; PLANE];
        self.buffer(QUERY_BUFFER, &mut b, &mut plane)?;
        let (length, offset) = if self.planes {
            (get(&plane, 4), get(&plane, 8))
        } else {
            (get(&b, BUFFER_LENGTH), get(&b, 64))
        };
        Map::new(&self.file, offset.into(), length as usize)
    }

    fn export(&self, way: Way, index: u32) -> io::Result<OwnedFd> {
        let mut b = [0; 64];
        put(&mut b, 0, self.kind(way));
        put(&mut b, 4, index);
        put(&mut b, 12, (libc::O_CLOEXEC | libc::O_RDWR) as u32);
        self.ask(EXPORT, &mut b)?;
        // SAFETY: the driver just made this descriptor for us, and nobody else knows it.
        Ok(unsafe { OwnedFd::from_raw_fd(get(&b, 16) as i32) })
    }

    fn queue(&self, way: Way, index: u32, fill: Fill<'_>, foreign: bool) -> io::Result<()> {
        let mut b = self.new_buffer(way, index, foreign);
        let mut plane = [0; PLANE];
        if way == Way::Out {
            put(&mut b, 16, PROGRESSIVE);
        }
        match fill {
            Fill::Empty => {}
            Fill::Into(fd, length) => {
                let fd = fd.as_raw_fd() as u32;
                if self.planes {
                    if way == Way::Out {
                        put(&mut plane, 0, length as u32);
                    }
                    put(&mut plane, 4, length as u32);
                    put(&mut plane, 8, fd);
                } else {
                    if way == Way::Out {
                        put(&mut b, 8, length as u32);
                    }
                    put(&mut b, 64, fd);
                    put(&mut b, BUFFER_LENGTH, length as u32);
                }
            }
            Fill::Full(used, time) => {
                b[24..32].copy_from_slice(&(time / 1_000_000).to_le_bytes());
                b[32..40].copy_from_slice(&(time % 1_000_000).to_le_bytes());
                put(&mut b, 8, used as u32);
                put(&mut plane, 0, used as u32);
            }
        }
        self.buffer(QUEUE, &mut b, &mut plane)
    }

    fn dequeue(&self, way: Way, foreign: bool) -> io::Result<Option<Done>> {
        let mut b = self.new_buffer(way, 0, foreign);
        let mut plane = [0; PLANE];
        match self.buffer(DEQUEUE, &mut b, &mut plane) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            r => r?,
        }
        let flags = get(&b, 12);
        let part = |at: usize| u64::from(get(&b, at)) | u64::from(get(&b, at + 4)) << 32;
        Ok(Some(Done {
            index: get(&b, 0),
            used: get(if self.planes { &plane } else { &b[8..] }, 0) as usize,
            complete: flags & 8 != 0,
            broken: flags & 0x40 != 0,
            time: part(24).saturating_mul(1_000_000).saturating_add(part(32)),
        }))
    }

    fn start(&self, way: Way) -> io::Result<()> {
        self.stream(START, way)
    }

    fn stop(&self, way: Way) -> io::Result<()> {
        self.stream(STOP, way)
    }
}
