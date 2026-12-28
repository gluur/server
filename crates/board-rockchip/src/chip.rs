//! The only part of this crate with `unsafe` code: the calls of `glue.c`.
#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::ffi::c_void;
use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};

use board_v4l2::{Code, Encoder, Format, Raw, Shared, copy_packed};
use gluur_core::video::{Picture, Rate};

/// In `glue.c` too.
const BUFFERS: i32 = 4;

/// The same as in `glue.c`.
#[repr(C)]
#[derive(Debug, Default, PartialEq)]
struct Setup {
    width: i32,
    height: i32,
    stride: i32,
    format: i32,
    size: i32,
    fps: i32,
    bits_per_second: i32,
    group: i32,
    level: i32,
    range: i32,
    primaries: i32,
    curve: i32,
    matrix: i32,
}

#[repr(C)]
struct Library {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn gluur_mpp_open(out: *mut *mut Library) -> i32;
    fn gluur_mpp_close(m: *mut Library);
    fn gluur_mpp_start(m: *mut Library, setup: *const Setup) -> i32;
    fn gluur_mpp_stop(m: *mut Library);
    fn gluur_mpp_buffer(
        m: *mut Library,
        i: i32,
        memory: *mut *mut c_void,
        size: *mut usize,
        fd: *mut i32,
    ) -> i32;
    fn gluur_mpp_complete(m: *mut Library) -> i32;
    fn gluur_mpp_encode(m: *mut Library, i: i32, data: *mut *const u8, length: *mut usize) -> i32;
}

fn checked(what: &str, result: i32) -> io::Result<()> {
    match result {
        0 => Ok(()),
        n => Err(io::Error::other(format!(
            "encoder: {what}: error {n} of mpp"
        ))),
    }
}

struct Run {
    format: Format,
    memory: Vec<OwnedFd>,
    length: usize,
    back: VecDeque<u32>,
    /// The next buffer for pictures that we copy.
    next: i32,
}

pub struct Chip {
    library: *mut Library,
    run: Option<Run>,
    ready: Option<Picture>,
}

// SAFETY: the library belongs to this value alone, and has no state for one thread. All calls need `&mut self`.
unsafe impl Send for Chip {}

/// The layout of the pictures for the encoder. The chip wants a multiple of 8 pixels in memory.
fn layout(from: &Format) -> Option<(Format, i32)> {
    let wide = from.width.next_multiple_of(8);
    let (code, number, least) = match from.code {
        Code::UYVY => (Code::UYVY, 1, 2 * wide),
        Code::YUYV => (Code::YUYV, 2, 2 * wide),
        // `Yuv` can write both.
        Code::NV12 | Code::YU12 => (Code::NV12, 0, wide),
        _ => return None,
    };
    // The stride of an input that is a little wider can stay.
    let stride = if from.stride >= least && from.stride.is_multiple_of(least / wide * 8) {
        from.stride
    } else {
        least
    };
    let stride = stride.next_multiple_of(16);
    let size = match code {
        Code::NV12 => stride * from.height * 3 / 2,
        _ => stride * from.height,
    };
    let format = Format {
        code,
        stride,
        size: from.size.max(size),
        ..*from
    };
    Some((format, number))
}

fn setup(f: &Format, number: i32, rate: Rate) -> Setup {
    let int = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
    let blocks = f.width.div_ceil(16) * f.height.div_ceil(16) * rate.fps;
    let [space, matrix, range, _] = f.colours;
    // From the numbers of Linux to those of H.264: 1 is BT.709, 5 and 6 are BT.601, and 2 says nothing.
    let primaries = match space {
        3 => 1,
        1 => 6,
        _ => 2,
    };
    Setup {
        width: int(f.width),
        height: int(f.height),
        stride: int(f.stride),
        format: number,
        size: int(f.size),
        fps: int(rate.fps.max(1)),
        bits_per_second: int(rate.kbps.saturating_mul(1000)),
        group: int(rate.group),
        level: if blocks > 245_760 { 42 } else { 40 },
        // All values from 0 to 255, or those of a video.
        range: if range == 1 { 2 } else { 1 },
        primaries,
        curve: primaries,
        matrix: match matrix {
            1 => 6,
            2 => 1,
            _ => primaries,
        },
    }
}

impl Chip {
    pub fn open() -> io::Result<Self> {
        let mut library = std::ptr::null_mut();
        // SAFETY: it writes one address there, if the result is 0.
        checked("open", unsafe { gluur_mpp_open(&mut library) })?;
        Ok(Chip {
            library,
            run: None,
            ready: None,
        })
    }

    fn buffer(&self, i: i32) -> io::Result<(usize, OwnedFd)> {
        let (mut size, mut fd) = (0, -1);
        // SAFETY: the library is open, and all places exist. It gives no address of the memory.
        let result =
            unsafe { gluur_mpp_buffer(self.library, i, std::ptr::null_mut(), &mut size, &mut fd) };
        checked("memory", result)?;
        if fd < 0 {
            return Err(io::Error::other("encoder: memory without a file"));
        }
        // SAFETY: the library keeps this file open until the next `gluur_mpp_start` or `gluur_mpp_stop`, so during this call.
        let fd = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?;
        Ok((size, fd))
    }

    fn encode_buffer(&mut self, i: i32, time: u64) -> io::Result<()> {
        let (mut data, mut length) = (std::ptr::null(), 0);
        // SAFETY: the library is open, and both places exist.
        let result = unsafe { gluur_mpp_encode(self.library, i, &mut data, &mut length) };
        checked("picture", result)?;
        if data.is_null() || length == 0 {
            return Err(io::Error::other("encoder: an empty picture"));
        }
        // SAFETY: the library keeps these bytes until the next call, and we copy them before.
        let data = unsafe { std::slice::from_raw_parts(data, length) }.to_vec();
        let complete = data
            .windows(4)
            .any(|w| w[..3] == [0, 0, 1] && w[3] & 31 == 5);
        self.ready = Some(Picture {
            complete,
            time,
            data,
        });
        Ok(())
    }
}

impl Drop for Chip {
    fn drop(&mut self) {
        // SAFETY: it is open, and nobody can use it after this.
        unsafe { gluur_mpp_close(self.library) }
    }
}

fn not_running() -> io::Error {
    io::Error::other("the encoder does not run")
}

impl Encoder for Chip {
    fn takes(&self) -> Vec<Code> {
        vec![Code::UYVY, Code::YUYV, Code::NV12]
    }

    fn start(&mut self, from: &Format, rate: Rate) -> io::Result<()> {
        self.stop();
        let (format, number) =
            layout(from).ok_or_else(|| io::Error::other("encoder: unknown format"))?;
        // SAFETY: the library is open, and the structure is the one of `glue.c`.
        let result = unsafe { gluur_mpp_start(self.library, &setup(&format, number, rate)) };
        let run = checked("start", result).and_then(|()| {
            let all = (0..BUFFERS).map(|i| self.buffer(i));
            let all: Vec<(usize, OwnedFd)> = all.collect::<io::Result<_>>()?;
            Ok(Run {
                format,
                length: all.iter().map(|b| b.0).min().unwrap_or(0),
                memory: all.into_iter().map(|b| b.1).collect(),
                back: VecDeque::new(),
                next: 0,
            })
        });
        match run {
            Ok(run) => {
                self.run = Some(run);
                Ok(())
            }
            Err(e) => {
                self.stop();
                Err(e)
            }
        }
    }

    fn shared(&self) -> Option<Shared<'_>> {
        let run = self.run.as_ref()?;
        Some(Shared {
            memory: &run.memory,
            length: run.length,
            format: run.format,
        })
    }

    /// Waits until it is encoded, so the input can have the buffer again at once.
    fn encode_shared(&mut self, index: u32, _used: usize, time: u64) -> io::Result<()> {
        let i = i32::try_from(index).map_err(io::Error::other)?;
        self.run.as_ref().ok_or_else(not_running)?;
        self.encode_buffer(i, time)?;
        self.run
            .as_mut()
            .ok_or_else(not_running)?
            .back
            .push_back(index);
        Ok(())
    }

    fn returned(&mut self) -> Option<u32> {
        self.run.as_mut()?.back.pop_front()
    }

    fn encode(&mut self, from: Raw<'_>, time: u64) -> io::Result<bool> {
        if self.ready.is_some() {
            return Ok(false);
        }
        let run = self.run.as_mut().ok_or_else(not_running)?;
        let i = run.next;
        run.next = (i + 1) % BUFFERS;
        let (mut memory, mut size, mut fd) = (std::ptr::null_mut(), 0, -1);
        // SAFETY: the library is open, and all places exist.
        let result = unsafe { gluur_mpp_buffer(self.library, i, &mut memory, &mut size, &mut fd) };
        checked("memory", result)?;
        // SAFETY: the library mapped so many bytes there. The chip reads them only during `encode_buffer`, and nobody else has them.
        let to = unsafe { std::slice::from_raw_parts_mut(memory.cast::<u8>(), size) };
        let fits = match from {
            Raw::Device(b, from) => copy_packed(b, from, to, &run.format),
            Raw::Ours(yuv) => yuv.write(to, &run.format),
        };
        if !fits {
            return Err(io::Error::other(
                "the picture does not fit into the encoder",
            ));
        }
        self.encode_buffer(i, time)?;
        Ok(true)
    }

    fn take(&mut self) -> io::Result<Option<Picture>> {
        Ok(self.ready.take())
    }

    fn complete(&mut self) -> io::Result<()> {
        // SAFETY: the library is open.
        checked("complete picture", unsafe {
            gluur_mpp_complete(self.library)
        })
    }

    fn stop(&mut self) {
        self.ready = None;
        self.run = None;
        // SAFETY: the library is open. Our copies of the files keep their memory alive for an input that still has them.
        unsafe { gluur_mpp_stop(self.library) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(code: Code, width: u32, height: u32, stride: u32) -> Format {
        Format {
            code,
            width,
            height,
            stride,
            ..Format::default()
        }
    }

    #[test]
    fn the_layout_has_room_for_whole_blocks() {
        for (from, stride, size) in [
            (format(Code::UYVY, 1920, 1080, 0), 3840, 3840 * 1080),
            (format(Code::UYVY, 1366, 768, 2732), 2736, 2736 * 768),
            (format(Code::UYVY, 1360, 768, 2816), 2816, 2816 * 768),
            (format(Code::YU12, 1920, 1080, 0), 1920, 1920 * 1080 * 3 / 2),
            (format(Code::NV12, 1366, 768, 0), 1376, 1376 * 768 * 3 / 2),
        ] {
            let (f, _) = layout(&from).unwrap();
            assert_eq!((f.stride, f.size), (stride, size), "{from:?}");
        }
        assert!(layout(&format(Code::MJPG, 64, 64, 0)).is_none());
    }

    #[test]
    fn the_colours_get_the_numbers_of_h264() {
        let rate = Rate::new(60, 6000);
        let with = |colours| {
            let f = Format {
                colours,
                ..format(Code::UYVY, 1920, 1080, 3840)
            };
            let s = setup(&f, 1, rate);
            (s.range, s.primaries, s.curve, s.matrix)
        };
        assert_eq!(with([3, 2, 2, 1]), (1, 1, 1, 1));
        assert_eq!(with([1, 1, 1, 1]), (2, 6, 6, 6));
        assert_eq!(with([0; 4]), (1, 2, 2, 2));
        assert_eq!(
            setup(&format(Code::UYVY, 1920, 1080, 3840), 1, rate).level,
            42
        );
    }
}
