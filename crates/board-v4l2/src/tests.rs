//! An encoder that is not there, which behaves as the documentation of the kernel says, and pictures on their way.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};

use gluur_core::video::{Picture, Rate};
use rustix::fs::{MemfdFlags, memfd_create};
use rusty_h264_decoder::Decoder;

use crate::encoder::{Chip, Encoder, Raw};
use crate::node::{Code, Done, Fill, Format, Map, Node, Way};
use crate::pattern;
use crate::picture::{Jpeg, Yuv, copy_packed};
use crate::software::Software;

const PIECE: u64 = 1 << 20;

#[derive(Default)]
struct State {
    waits: VecDeque<Done>,
    room: VecDeque<u32>,
    read: VecDeque<u32>,
    ready: VecDeque<Done>,
    on: [bool; 2],
    begun: bool,
    force: bool,
    calls: Vec<String>,
}

/// Its stream has the brightness of the first pixel in each picture.
struct Fake {
    memory: File,
    /// It gives the parameter sets once, in a buffer of their own.
    once: bool,
    can_force: bool,
    /// What it takes from our own memory.
    ours: Code,
    state: RefCell<State>,
}

impl Fake {
    fn new(once: bool, can_force: bool) -> Self {
        let memory = File::from(memfd_create("encoder", MemfdFlags::CLOEXEC).unwrap());
        memory.set_len(16 * PIECE).unwrap();
        Fake {
            memory,
            once,
            can_force,
            ours: Code::YU12,
            state: RefCell::default(),
        }
    }

    fn place(way: Way, index: u32) -> u64 {
        PIECE * (u64::from(index) + if way == Way::In { 8 } else { 0 })
    }

    fn work(&self) {
        let s = &mut *self.state.borrow_mut();
        while s.on == [true; 2] && !s.waits.is_empty() && !s.room.is_empty() {
            let sets = [0, 0, 0, 1, 0x67, 77, 0, 40, 0, 0, 0, 1, 0x68, 1];
            let mut data = Vec::new();
            let first = !s.begun;
            let mut time = 0;
            if first && self.once {
                data.extend(sets);
            } else {
                let from = s.waits.pop_front().unwrap();
                time = from.time;
                let mut light = [0];
                self.memory
                    .read_exact_at(&mut light, Self::place(Way::Out, from.index))
                    .unwrap();
                let complete = first || s.force || s.calls.last().is_some_and(|c| c == "sets");
                s.force = false;
                if complete && !self.once {
                    data.extend(sets);
                }
                data.extend([0, 0, 0, 1, if complete { 0x65 } else { 0x41 }, light[0]]);
                s.read.push_back(from.index);
            }
            s.calls.push(
                if first && self.once {
                    "sets"
                } else {
                    "picture"
                }
                .into(),
            );
            s.begun = true;
            let index = s.room.pop_front().unwrap();
            self.memory
                .write_all_at(&data, Self::place(Way::In, index))
                .unwrap();
            s.ready.push_back(Done {
                index,
                used: data.len(),
                complete: false,
                broken: false,
                time,
            });
        }
    }
}

impl Node for Fake {
    fn fd(&self) -> BorrowedFd<'_> {
        self.memory.as_fd()
    }
    fn formats(&self, way: Way) -> Vec<Code> {
        match way {
            Way::In => vec![Code::H264],
            Way::Out => vec![self.ours, Code::UYVY],
        }
    }
    fn set_format(&self, way: Way, f: &Format) -> io::Result<Format> {
        self.state
            .borrow_mut()
            .calls
            .push(format!("format {way:?}"));
        // Like many chips, it works with whole blocks.
        let (width, height) = (f.width.next_multiple_of(32), f.height.next_multiple_of(16));
        let stride = if f.code == Code::UYVY {
            2 * width
        } else {
            width
        };
        Ok(Format {
            width,
            height,
            stride,
            size: stride * height * if f.code == Code::UYVY { 4 } else { 3 } / 2,
            ..*f
        })
    }
    fn crop(&self, width: u32, height: u32) -> io::Result<()> {
        self.state
            .borrow_mut()
            .calls
            .push(format!("crop {width}x{height}"));
        Ok(())
    }
    fn set_interval(&self, way: Way, fps: u32) -> io::Result<()> {
        self.state.borrow_mut().calls.push(format!("{way:?} {fps}"));
        Ok(())
    }
    fn set_control(&self, id: u32, value: i32) -> io::Result<()> {
        let mut s = self.state.borrow_mut();
        if id == 0x0099_09e5 {
            s.force = self.can_force;
        } else {
            s.calls.push(format!("{id:x}={value}"));
        }
        match self.can_force {
            true => Ok(()),
            false => Err(io::ErrorKind::InvalidInput.into()),
        }
    }
    fn request(&self, way: Way, count: u32, _: bool) -> io::Result<u32> {
        // A driver refuses this while a stream runs.
        assert!(!self.state.borrow().on[way as usize]);
        Ok(count.min(3))
    }
    fn map(&self, way: Way, index: u32) -> io::Result<Map> {
        Map::new(&self.memory, Self::place(way, index), PIECE as usize)
    }
    fn export(&self, _: Way, _: u32) -> io::Result<OwnedFd> {
        self.memory.as_fd().try_clone_to_owned()
    }
    fn queue(&self, way: Way, index: u32, fill: Fill<'_>, _: bool) -> io::Result<()> {
        let mut s = self.state.borrow_mut();
        match (way, fill) {
            (Way::In, Fill::Empty) => s.room.push_back(index),
            (Way::Out, Fill::Full(used, time)) => s.waits.push_back(Done {
                index,
                used,
                complete: false,
                broken: false,
                time,
            }),
            _ => panic!("the wrong content"),
        }
        drop(s);
        self.work();
        Ok(())
    }
    fn dequeue(&self, way: Way, _: bool) -> io::Result<Option<Done>> {
        let mut s = self.state.borrow_mut();
        Ok(match way {
            Way::In => s.ready.pop_front(),
            Way::Out => s.read.pop_front().map(|index| Done {
                index,
                used: 0,
                complete: false,
                broken: false,
                time: 0,
            }),
        })
    }
    fn start(&self, way: Way) -> io::Result<()> {
        self.state.borrow_mut().on[way as usize] = true;
        self.work();
        Ok(())
    }
    fn stop(&self, way: Way) -> io::Result<()> {
        let mut s = self.state.borrow_mut();
        s.on[way as usize] = false;
        s.begun = false;
        match way {
            Way::In => (s.room.clear(), s.ready.clear()),
            Way::Out => (s.waits.clear(), s.read.clear()),
        };
        Ok(())
    }
}

fn plain(width: usize, height: usize, light: u8) -> Yuv {
    let mut yuv = Yuv::new(width, height);
    yuv.data[..width * height].fill(light);
    yuv
}

const SMALL: Format = Format {
    code: Code::YU12,
    width: 64,
    height: 36,
    stride: 0,
    size: 0,
    colours: [0; 4],
};
const RATE: Rate = Rate {
    fps: 30,
    kbps: 3000,
    group: 60,
};

#[test]
fn a_chip_gives_the_parameter_sets_with_each_complete_picture() {
    for once in [false, true] {
        let mut e = Chip::new(Fake::new(once, true));
        e.start(&SMALL, RATE).unwrap();
        let one = |e: &mut Chip<Fake>, light: u8, time| -> Picture {
            assert!(e.encode(Raw::Ours(&plain(64, 36, light)), time).unwrap());
            e.take().unwrap().unwrap()
        };
        // Often enough that every buffer is used several times.
        for i in 0..20u8 {
            if i == 7 {
                e.complete().unwrap();
            }
            let p = one(&mut e, 100 + i, 40_000 * u64::from(i));
            let complete = i == 0 || i == 7;
            assert_eq!(
                (p.complete, p.time),
                (complete, 40_000 * u64::from(i)),
                "{once} {i}"
            );
            assert_eq!(p.data.last(), Some(&(100 + i)));
            assert_eq!(p.data[4] & 31, if complete { 7 } else { 1 }, "{once} {i}");
        }
    }
}

#[test]
fn a_chip_is_set_up_in_the_order_of_the_documentation() {
    let mut e = Chip::new(Fake::new(true, true));
    e.start(&SMALL, RATE).unwrap();
    let node = e.node();
    let calls = node.state.borrow().calls.clone();
    assert_eq!(calls[..3], ["format In", "format Out", "crop 64x36"]);
    for c in ["9909cf=3000000", "990a66=60", "Out 30"] {
        assert!(calls.iter().any(|x| x == c), "{c}: {calls:?}");
    }
}

#[test]
fn a_chip_with_colours_in_pairs_gets_them_like_that() {
    let mut node = Fake::new(false, true);
    node.ours = Code::NV12;
    assert!(Chip::is_one(&node));
    let mut e = Chip::new(node);
    e.start(&SMALL, RATE).unwrap();
    assert_eq!(e.shared().unwrap().format.code, Code::NV12);
    assert!(e.encode(Raw::Ours(&plain(64, 36, 99)), 0).unwrap());
    assert_eq!(e.take().unwrap().unwrap().data.last(), Some(&99));

    // What we write is what we would read.
    let mut from = plain(64, 36, 50);
    for (i, v) in from.data.iter_mut().enumerate() {
        *v = (i * 7 % 200 + 20) as u8;
    }
    let f = Format {
        code: Code::NV12,
        width: 64,
        height: 48,
        stride: 96,
        ..SMALL
    };
    let mut memory = vec![0; 96 * 48 * 3 / 2];
    assert!(from.write(&mut memory, &f));
    let mut back = Yuv::new(64, 36);
    assert!(back.fill(&memory, &f));
    assert!(back == from);
    memory.pop();
    assert!(!from.write(&mut memory, &f));
}

#[test]
fn a_chip_that_is_busy_leaves_pictures_out() {
    let mut e = Chip::new(Fake::new(false, true));
    e.start(&SMALL, RATE).unwrap();
    // It writes until its three buffers for the stream are full, and then three pictures wait.
    let taken = (0..10).filter(|i| e.encode(Raw::Ours(&plain(64, 36, 1)), *i).unwrap());
    assert_eq!(taken.count(), 6);
    let mut times = Vec::new();
    while let Some(p) = e.take().unwrap() {
        times.push(p.time);
    }
    assert_eq!(times, [0, 1, 2, 3, 4, 5]);
    assert!(e.encode(Raw::Ours(&plain(64, 36, 1)), 11).unwrap());
}

#[test]
fn a_chip_that_cannot_make_a_complete_picture_says_so() {
    let mut e = Chip::new(Fake::new(false, false));
    e.start(&SMALL, RATE).unwrap();
    assert!(e.complete().is_err());
}

#[test]
fn shared_buffers_come_back() {
    let mut e = Chip::new(Fake::new(false, true));
    e.start(&SMALL, RATE).unwrap();
    assert_eq!(e.shared().unwrap().memory.len(), 3);
    for i in 0..3 {
        e.encode_shared(i, 100, i.into()).unwrap();
        assert!(e.take().unwrap().is_some());
        assert_eq!((e.returned(), e.returned()), (Some(i), None));
    }
}

/// Each kind of picture that a device can give, all with the same content, and what comes out.
#[test]
fn all_formats_give_the_same_picture() {
    let (w, h) = (32usize, 20usize);
    let mut wanted = Yuv::new(w, h);
    for (i, v) in wanted.data.iter_mut().enumerate() {
        *v = (i * 7 % 200 + 20) as u8;
    }
    let (y, u, v) = wanted.parts();
    let colour = |p: &[u8], x: usize, line: usize| p[line / 2 * (w / 2) + x / 2];
    for code in [Code::UYVY, Code::YUYV, Code::NV12, Code::YU12] {
        let packed = matches!(code, Code::UYVY | Code::YUYV);
        let stride = if packed { 2 * w + 8 } else { w + 8 };
        let mut data = vec![0xee; stride * h * 2];
        for line in 0..h {
            for x in 0..w {
                let (l, c) = (y[line * w + x], if x % 2 == 0 { u } else { v });
                let c = colour(c, x, line);
                let at = line * stride;
                match code {
                    Code::UYVY => (data[at + 2 * x], data[at + 2 * x + 1]) = (c, l),
                    Code::YUYV => (data[at + 2 * x], data[at + 2 * x + 1]) = (l, c),
                    Code::NV12 => {
                        data[at + x] = l;
                        data[stride * (h + line / 2) + x] = c;
                    }
                    _ => {
                        data[at + x] = l;
                        let half = stride / 2;
                        let part = stride * h + if x % 2 == 0 { 0 } else { half * (h / 2) };
                        data[part + half * (line / 2) + x / 2] = c;
                    }
                }
            }
        }
        let f = Format {
            code,
            width: w as u32,
            height: h as u32,
            stride: stride as u32,
            ..Format::default()
        };
        let mut got = Yuv::new(w, h);
        assert!(got.fill(&data, &f), "{code:?}");
        assert!(got == wanted, "{code:?}");
        // With exactly as much as it needs, and with less.
        let least = (0..=data.len())
            .find(|n| got.fill(&data[..*n], &f))
            .unwrap();
        assert!(
            got == wanted && least <= stride * h * if packed { 2 } else { 3 } / 2,
            "{code:?}"
        );
        if packed {
            // Into a buffer with other lines, and from there to the same picture.
            let t = Format {
                stride: 2 * w as u32 + 64,
                height: 32,
                ..f
            };
            let mut other = vec![0; (t.stride * t.height) as usize];
            assert!(copy_packed(&data, &f, &mut other, &t));
            let mut again = Yuv::new(w, h);
            assert!(again.fill(&other, &t) && again == wanted);
            assert!(!copy_packed(&data[..100], &f, &mut other, &t));
            assert!(!copy_packed(&data, &f, &mut other[..100], &t));
        } else if code == Code::YU12 {
            let t = Format {
                stride: 64,
                height: 32,
                ..f
            };
            let mut other = vec![0; 64 * 32 * 3 / 2];
            assert!(wanted.write(&mut other, &t));
            let mut again = Yuv::new(w, h);
            assert!(again.fill(&other, &t) && again == wanted);
            assert!(!wanted.write(&mut other[..1000], &t));
        }
    }
    let f = Format {
        code: Code::MJPG,
        width: w as u32,
        height: h as u32,
        stride: 64,
        ..Format::default()
    };
    assert!(!Yuv::new(w, h).fill(&[0; 10_000], &f));
}

/// Made by ffmpeg: a picture of 64x48 with a red left and a blue right half, for each way to store the colours.
#[test]
fn decodes_the_pictures_of_a_stick() {
    for (name, data) in [
        ("4:2:0", &include_bytes!("test-420.jpg")[..]),
        ("4:2:2", &include_bytes!("test-422.jpg")[..]),
        ("4:4:4", &include_bytes!("test-444.jpg")[..]),
        (
            "4:2:2 without tables",
            &include_bytes!("test-422-bare.jpg")[..],
        ),
    ] {
        let mut to = Yuv::new(64, 48);
        Jpeg::default().decode(data, &mut to).unwrap();
        let (y, u, v) = to.parts();
        // Red and blue in BT.601 with the range of a video.
        for (x, wanted) in [(16, [81, 90, 240]), (48, [41, 240, 110])] {
            for line in [2, 24, 46] {
                let c = line / 2 * 32 + x / 2;
                let is = [y[line * 64 + x], u[c], v[c]];
                for (a, b) in is.iter().zip(wanted) {
                    assert!(a.abs_diff(b) <= 3, "{name}: {is:?}, {wanted:?} expected");
                }
            }
        }
        // Whatever a stick sends, it is an error and not the end of the program.
        for n in 0..data.len() {
            let _ = Jpeg::default().decode(&data[..n], &mut to);
        }
        for i in 0..data.len() {
            let mut broken = data.to_vec();
            broken[i] ^= 0xff;
            let _ = Jpeg::default().decode(&broken, &mut to);
        }
        assert!(
            Jpeg::default()
                .decode(data, &mut Yuv::new(320, 200))
                .is_err()
        );
        assert!(Jpeg::default().decode(data, &mut Yuv::new(16, 16)).is_err());
    }
}

#[test]
fn the_processor_makes_a_stream_that_can_be_decoded() {
    let f = Format {
        width: 320,
        height: 180,
        ..SMALL
    };
    let mut e = Software::new();
    e.start(&f, RATE).unwrap();
    let mut d = Decoder::new();
    for i in 0..12u8 {
        if i == 5 {
            e.complete().unwrap();
        }
        // A bright box that moves over a grey screen.
        let mut yuv = plain(320, 180, 60);
        for line in 40..80 {
            yuv.data[line * 320 + 10 * usize::from(i)..][..50].fill(200);
        }
        assert!(e.encode(Raw::Ours(&yuv), i.into()).unwrap());
        let p = e.take().unwrap().expect("each picture comes at once");
        assert_eq!((p.complete, p.time), (i == 0 || i == 5, i.into()));
        let frame = d.decode(&p.data).unwrap().expect("a picture");
        assert_eq!((frame.width, frame.height), (320, 180));
        for (x, line) in [(10 * usize::from(i) + 25, 60), (300, 60), (5, 170)] {
            let (is, wanted) = (frame.y[line * frame.width + x], yuv.data[line * 320 + x]);
            assert!(is.abs_diff(wanted) <= 6, "{i}: {is}, {wanted} expected");
        }
    }
}

/// Every thread makes a part of its own. All parts of one picture must stay together.
#[test]
fn a_still_screen_stays_sharp_and_has_no_complete_pictures_in_between() {
    let (w, h) = (640, 360);
    let f = Format {
        width: w,
        height: h,
        ..SMALL
    };
    let mut yuv = plain(w as usize, h as usize, 60);
    for (i, v) in yuv.data[..(w * h) as usize].iter_mut().enumerate() {
        *v = if i * 7919 % 13 < 5 { 220 } else { 40 };
    }
    let mut e = Software::new();
    e.start(&f, RATE).unwrap();
    let mut parts = 0;
    let mut last = usize::MAX;
    for i in 0..u64::from(4 * RATE.group).max(200) {
        assert!(e.encode(Raw::Ours(&yuv), i).unwrap());
        let p = e.take().unwrap().unwrap();
        let starts = p.data.windows(4).filter(|w| w[..3] == [0, 0, 1]);
        let kinds: Vec<u8> = starts.map(|w| w[3] & 31).collect();
        assert_eq!(p.complete, i == 0);
        if i == 0 {
            parts = kinds.len() - 2;
            assert!((1..=3).contains(&parts), "{kinds:?}");
            assert_eq!(kinds[..2], [7, 8]);
            assert!(kinds[2..].iter().all(|k| *k == 5), "{kinds:?}");
        } else {
            assert_eq!(kinds, vec![1; parts], "{i}");
        }
        last = p.data.len();
    }
    assert!(last < 100, "{last} bytes for a still screen");
}

#[test]
fn the_processor_shows_every_size_up_to_its_edges() {
    let odd = ["1366x768", "1440x1050", "720x482"].map(|s| s.parse().unwrap());
    for size in gluur_core::sizes::COMMON.into_iter().chain(odd) {
        let (width, height) = (u32::from(size.width), u32::from(size.height));
        let f = Format {
            code: Code::YU12,
            width,
            height,
            stride: width,
            ..Format::default()
        };
        // Each corner has another light, so that a slant or a lost edge shows.
        let (w, h) = (width as usize, height as usize);
        let mut yuv = plain(w, h, 0);
        let light = [40, 200, 160, 90];
        for (i, v) in yuv.data[..w * h].iter_mut().enumerate() {
            *v = light[2 * usize::from(i / w >= h / 2) + usize::from(i % w >= w / 2)];
        }
        let mut e = Software::new();
        e.start(&f, RATE).unwrap();
        assert!(e.encode(Raw::Ours(&yuv), 0).unwrap());
        let data = e.take().unwrap().unwrap().data;
        let p = Decoder::new().decode(&data).unwrap().expect("a picture");
        assert_eq!((p.width, p.height), (w, h));
        let corners = [0, w - 1, (h - 1) * w, h * w - 1].map(|at| p.y[at]);
        for (is, wanted) in corners.into_iter().zip(light) {
            assert!(is.abs_diff(wanted) <= 6, "{size}: {corners:?}");
        }
    }
}

#[test]
fn the_processor_refuses_what_it_cannot_do() {
    let mut e = Software::new();
    let f = Format {
        width: 8,
        height: 8,
        ..SMALL
    };
    assert!(e.start(&f, RATE).is_err());
    assert!(e.encode(Raw::Ours(&plain(8, 8, 60)), 0).is_err());
    e.start(&SMALL, RATE).unwrap();
    assert!(e.encode(Raw::Ours(&plain(8, 8, 60)), 0).is_err());
}

/// Encodes the test pictures as fast as it can, and says how long each one takes from start to end.
/// `groups`: a complete picture comes after each group, also when nobody asks.
fn measure(e: &mut dyn Encoder, count: u64, groups: bool) {
    let f = pattern::format();
    let mut screen = pattern::Screen::new();
    e.start(&f, RATE).unwrap();
    let zero = Instant::now();
    let now = || zero.elapsed().as_micros() as u64;
    let mut d = Decoder::new();
    let (mut sent, mut got) = (0, 0);
    // First one after the other, then as many as go in.
    for (name, waiting, count) in [("one by one", 1, count / 4), ("at full speed", 4, count)] {
        let (began, end) = (Instant::now(), got + count);
        let processor = rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime);
        let (mut bytes, mut longest, mut sum) = (0, 0, 0);
        while got < end {
            assert!(
                began.elapsed() < Duration::from_secs(120),
                "it hangs after {got}"
            );
            if sent < end && sent - got < waiting {
                screen.draw(sent.saturating_sub(1), sent);
                if e.encode(Raw::Ours(&screen.now), now()).unwrap() {
                    sent += 1;
                }
            }
            let Some(p) = e.take().unwrap() else {
                std::thread::sleep(Duration::from_micros(200));
                continue;
            };
            let took = now() - p.time;
            (longest, sum) = (longest.max(took), sum + took);
            bytes += p.data.len();
            assert_eq!(
                p.complete,
                got == 0 || groups && got % u64::from(RATE.group) == 0,
                "picture {got}"
            );
            // The first ones must show what went in.
            if got < 5 {
                let frame = d.decode(&p.data).unwrap().expect("a picture");
                assert_eq!(
                    (frame.width, frame.height),
                    (f.width as usize, f.height as usize)
                );
                let (x, y) = pattern::Screen::place(got);
                for (px, line, wanted) in [(x + 80, y + 80, 235), (1000, 300, 63), (1900, 600, 16)]
                {
                    let is = frame.y[line * frame.width + px];
                    assert!(is.abs_diff(wanted) < 10, "{got}: {is}, {wanted} expected");
                }
            }
            got += 1;
        }
        let after = rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime);
        let time = began.elapsed().as_secs_f64();
        let busy = (after.tv_sec - processor.tv_sec) as f64
            + (after.tv_nsec - processor.tv_nsec) as f64 / 1e9;
        println!(
            "{name}: {count} pictures, {:.1} per second, {:.1} ms on average and {:.1} ms at most from start to end, {} kB each, {:.0}% of a processor",
            count as f64 / time,
            sum as f64 / count as f64 / 1000.0,
            longest as f64 / 1000.0,
            bytes as u64 / count / 1000,
            100.0 * busy / time
        );
    }
    e.stop();
}

/// `cargo test --release -p board-v4l2 -- --ignored --nocapture software`.
#[test]
#[ignore = "only a measurement"]
fn software_speed() {
    measure(&mut Software::new(), 60, false);
}

/// Needs a board with an encoder. It must not be in use.
#[test]
#[ignore = "needs an encoder"]
fn chip_speed() {
    let mut e = crate::video::find_encoder().expect("an encoder");
    println!("it takes {:?}", e.takes());
    measure(e.as_mut(), 300, true);
    // Again and again, as when people come and go.
    for i in 0..20 {
        e.start(&pattern::format(), RATE).unwrap();
        assert!(e.encode(Raw::Ours(&pattern::Screen::new().now), i).unwrap());
        let began = Instant::now();
        while e.take().unwrap().is_none() {
            assert!(began.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(1));
        }
        e.stop();
    }
    println!("20 starts and stops");
    // A complete picture on demand.
    e.start(&pattern::format(), RATE).unwrap();
    let mut screen = pattern::Screen::new();
    for i in 0..10 {
        if i == 5 {
            e.complete().unwrap();
        }
        screen.draw(i, i + 1);
        assert!(e.encode(Raw::Ours(&screen.now), i).unwrap());
        let p = loop {
            if let Some(p) = e.take().unwrap() {
                break p;
            }
        };
        assert_eq!(p.complete, i == 0 || i == 5, "picture {i}");
    }
    println!("a complete picture when asked");
}

/// The format of an HDMI HAT, with other room behind each line than the encoder wants.
#[test]
#[ignore = "needs an encoder"]
fn chip_takes_the_format_of_a_hat() {
    let mut e = crate::video::find_encoder().expect("an encoder");
    for (width, height) in [
        (1920, 1080),
        (1280, 720),
        (1024, 768),
        (800, 600),
        (640, 480),
    ] {
        let f = Format {
            code: Code::UYVY,
            width,
            height,
            stride: 2 * width + 64,
            ..Format::default()
        };
        // Dark on the left, bright on the right.
        let mut data = vec![128; (f.stride * height) as usize];
        for (i, v) in data.iter_mut().enumerate().skip(1).step_by(2) {
            *v = if i as u32 % f.stride < width { 50 } else { 200 };
        }
        e.start(&f, RATE).unwrap();
        println!("{width}x{height}: {:?}", e.shared().map(|s| s.format));
        let mut d = Decoder::new();
        // The first picture is coarse, and the next ones make it better.
        for i in 0..30 {
            assert!(e.encode(Raw::Device(&data, &f), i).unwrap());
            let began = Instant::now();
            let p = loop {
                assert!(began.elapsed() < Duration::from_secs(2));
                if let Some(p) = e.take().unwrap() {
                    break p;
                }
            };
            let frame = d.decode(&p.data).unwrap().expect("a picture");
            let (w, h) = (frame.width, frame.height);
            assert_eq!((w, h), (width as usize, height as usize));
            let is = [8, w - 8, (h - 1) * w + 8, h * w - 8].map(|at| frame.y[at]);
            if i < 3 || i == 29 {
                println!("{i}: {is:?}, {} bytes", p.data.len());
            }
            let most = if i < 29 { 40 } else { 6 };
            for (is, wanted) in is.iter().zip([50, 200, 50, 200]) {
                assert!(is.abs_diff(wanted) <= most, "{i}: {is}, {wanted} expected");
            }
        }
    }
}

/// All formats of an input give the same small picture, also with room behind each line.
#[test]
fn small_pictures_are_the_same_from_each_format() {
    let mut picture = Yuv::new(320, 180);
    for (i, v) in picture.data.iter_mut().enumerate() {
        *v = (i / 7 * 31 % 200) as u8 + 20;
    }
    let (y, u, v) = picture.parts();
    let colour = |x: usize, line: usize| {
        let c = line / 2 * 160 + x / 2;
        [u[c], v[c]]
    };
    let pack = |code: Code, stride: usize| {
        let mut data = Vec::new();
        for line in 0..180 {
            for x in (0..320).step_by(2) {
                let [a, b] = [y[line * 320 + x], y[line * 320 + x + 1]];
                let [blue, red] = colour(x, line);
                match code {
                    Code::UYVY => data.extend([blue, a, red, b]),
                    Code::YUYV => data.extend([a, blue, b, red]),
                    _ => data.extend([a, b]),
                }
            }
            data.resize((line + 1) * stride, 0);
        }
        if code == Code::NV12 {
            for line in 0..90 {
                data.extend((0..320).step_by(2).flat_map(|x| colour(x, 2 * line)));
                data.resize((180 + line + 1) * stride, 0);
            }
        }
        data
    };
    let format = |code, stride: usize| Format {
        code,
        width: 320,
        height: 180,
        stride: stride as u32,
        ..Format::default()
    };
    let wanted = picture.small((64, 48), crate::picture::colours(&format(Code::YU12, 320)));
    assert_eq!(wanted.as_ref().map(|s| (s.width, s.height)), Some((64, 36)));
    for (code, stride) in [(Code::UYVY, 704), (Code::YUYV, 640), (Code::NV12, 384)] {
        let data = pack(code, stride);
        let f = format(code, stride);
        assert_eq!(
            crate::picture::small(&data, &f, (64, 48)),
            wanted,
            "{code:?}"
        );
        assert_eq!(crate::picture::small(&data[1..], &f, (64, 48)), None);
    }
}
