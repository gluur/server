//! The real library of Rockchip with a driver that does not exist. One test, because the library has its state once in each program.
#![cfg(feature = "simulated")]
#![allow(unsafe_code)]

use board_v4l2::{Code, Encoder, Format, Raw, Yuv};
use gluur_core::video::{Picture, Rate};

/// The same as in `simulated.c`.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct Seen {
    opened_late: i32,
    unknown_requests: i32,
    pictures: i32,
    errors: i32,
    nal: i32,
    width: i32,
    height: i32,
    first_byte: i32,
    broken: i32,
    bad_file: i32,
}

unsafe extern "C" {
    fn simulated_look(out: *mut Seen);
    fn simulated_lock();
    fn simulated_break(on: i32);
}

fn look() -> Seen {
    let mut seen = Seen::default();
    // SAFETY: it fills this structure.
    unsafe { simulated_look(&mut seen) };
    seen
}

/// The kinds of the units in a stream.
fn units(p: &Picture) -> Vec<u8> {
    let starts = p.data.windows(4).filter(|w| w[..3] == [0, 0, 1]);
    starts.map(|w| w[3] & 31).collect()
}

/// The profile and the level in the first unit.
fn profile(p: &Picture) -> [u8; 2] {
    let at = p
        .data
        .windows(4)
        .position(|w| w[..3] == [0, 0, 1] && w[3] & 31 == 7);
    let at = at.expect("no parameters") + 4;
    [p.data[at], p.data[at + 2]]
}

fn packed(width: u32, height: u32) -> (Format, Vec<u8>) {
    let f = Format {
        code: Code::UYVY,
        width,
        height,
        stride: 2 * width,
        colours: [3, 2, 2, 1],
        ..Format::default()
    };
    (f, vec![0x80; (2 * width * height) as usize])
}

fn one(e: &mut Box<dyn Encoder>, f: &Format, data: &[u8], time: u64) -> Picture {
    assert!(e.encode(Raw::Device(data, f), time).unwrap());
    let p = e.take().unwrap().expect("no picture");
    assert_eq!(p.time, time);
    p
}

#[test]
fn it_encodes_through_the_library() {
    let threads = || std::fs::read_dir("/proc/self/task").unwrap().count();
    let before = threads();
    let mut e = board_rockchip::open().unwrap();
    assert_eq!(threads(), before, "a thread that keeps the rights of root");
    // SAFETY: only sets a number.
    unsafe { simulated_lock() };

    // The first one is complete, the others are not, until somebody asks.
    let (f, data) = packed(1920, 1080);
    e.start(&f, Rate::new(60, 6000)).unwrap();
    let first = one(&mut e, &f, &data, 1);
    assert!(first.complete);
    assert_eq!(units(&first), [7, 8, 5]);
    assert_eq!(profile(&first), [77, 42]);
    assert_eq!(look().first_byte, 0x80, "the chip got another picture");
    for time in 2..20 {
        let p = one(&mut e, &f, &data, time);
        assert!(!p.complete);
        assert_eq!(units(&p), [1]);
    }
    e.complete().unwrap();
    let again = one(&mut e, &f, &data, 20);
    assert!(again.complete);
    assert_eq!(units(&again), [7, 8, 5]);

    // The input writes into the memory of the encoder.
    let shared = e.shared().expect("no memory to share");
    assert_eq!(shared.memory.len(), 4);
    assert_eq!(shared.format.stride, 3840);
    assert!(shared.length >= 3840 * 1080);
    let file = std::fs::File::from(shared.memory[2].try_clone().unwrap());
    std::os::unix::fs::FileExt::write_all_at(&file, &[0x33; 64], 0).unwrap();
    e.encode_shared(2, 3840 * 1080, 21).unwrap();
    assert_eq!(e.returned(), Some(2));
    assert_eq!(e.returned(), None);
    assert_eq!(units(&e.take().unwrap().unwrap()), [1]);
    assert_eq!(look().first_byte, 0x33);

    // Other sizes and another rate, and pictures of our own.
    for (width, height) in [(1280, 720), (1366, 768), (1920, 1200), (640, 480)] {
        let (f, data) = packed(width, height);
        e.start(&f, Rate::new(30, 3000)).unwrap();
        let p = one(&mut e, &f, &data, 30);
        assert_eq!(units(&p), [7, 8, 5], "{width}x{height}");
        assert!(!one(&mut e, &f, &data, 31).complete);
    }
    let ours = Yuv::new(1920, 1080);
    let f = Format {
        code: Code::YU12,
        width: 1920,
        height: 1080,
        ..Format::default()
    };
    e.start(&f, Rate::new(60, 6000)).unwrap();
    assert!(e.encode(Raw::Ours(&ours), 40).unwrap());
    assert!(e.take().unwrap().unwrap().complete);

    // After an error of the chip it starts again.
    // SAFETY: only sets a number.
    unsafe { simulated_break(1) };
    let broken = e.encode(Raw::Ours(&ours), 41);
    eprintln!("the chip failed: {broken:?}");
    // SAFETY: the same.
    unsafe { simulated_break(0) };
    e.start(&f, Rate::new(60, 6000)).unwrap();
    assert!(e.encode(Raw::Ours(&ours), 42).unwrap());
    assert!(e.take().unwrap().unwrap().complete);
    e.stop();
    drop(e);

    let seen = look();
    eprintln!("{seen:?}");
    assert_eq!(seen.opened_late, 0, "it opened files after the start");
    assert_eq!(
        seen.unknown_requests, 0,
        "a request that is not in REQUESTS"
    );
    assert_eq!((seen.errors, seen.bad_file), (0, 0));
}
