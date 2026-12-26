//! The requests of the video drivers and the layout of their arguments, all little-endian.
//!
//! From nanokvm-go (MIT, see LICENSE-MIT), rewritten in Rust for Gluur.

use crate::Size;
use crate::kernel::{Node, Request};

const fn request(node: Node, number: u32, size: usize, name: &'static str) -> Request {
    Request {
        node,
        number,
        size,
        name,
    }
}

pub const POOLS: Request = request(Node::Base, 0xc010_7308, 16, "memory pools");
pub const POOL_CONFIG: u32 = 0;
pub const POOL_READ_CONFIG: u32 = 1;
pub const POOL_INIT: u32 = 2;
pub const POOL_RELEASE_ALL: u32 = 3;
pub const POOL_CREATE: u32 = 4;
pub const POOL_DESTROY: u32 = 6;

pub const SYS_GET: Request = request(Node::Sys, 0xc008_5310, 16, "read system setting");
pub const SYS_SET: Request = request(Node::Sys, 0xc008_5311, 16, "system setting");
pub const SYS_BIND: Request = request(Node::Sys, 0x4008_5309, 420, "connect stages");
pub const SYS_INPUT_MODE: u32 = 0;
pub const SYS_SCALER_MODE: u32 = 4;
pub const SYS_SET_READY: u32 = 6;
pub const SYS_IS_READY: u32 = 7;

pub const VI_SET: Request = request(Node::Vi, 0xc030_5621, 48, "video input");
pub const VI_GET: Request = request(Node::Vi, 0xc030_5620, 48, "read video input");

pub const GROUP_CREATE: Request = request(Node::Vpss, 0x401c_5300, 28, "create scaler");
pub const GROUP_DESTROY: Request = request(Node::Vpss, 0x4004_5301, 4, "destroy scaler");
pub const GROUP_START: Request = request(Node::Vpss, 0x4004_5303, 4, "start scaler");
pub const GROUP_STOP: Request = request(Node::Vpss, 0x4004_5304, 4, "stop scaler");
pub const GROUP_RESET: Request = request(Node::Vpss, 0x4004_5305, 4, "reset scaler");
pub const OUT_SET: Request = request(Node::Vpss, 0x4064_5321, 100, "scaler output");
pub const OUT_ENABLE: Request = request(Node::Vpss, 0x4008_5323, 8, "enable scaler output");
pub const OUT_DISABLE: Request = request(Node::Vpss, 0x4008_5324, 8, "disable scaler output");
pub const OUT_ATTACH: Request = request(Node::Vpss, 0x400c_5337, 12, "attach pool");
pub const OUT_DETACH: Request = request(Node::Vpss, 0x400c_5338, 12, "detach pool");

/// Bringing up the receiver, in this order.
pub const MIPI: [Request; 5] = [
    request(Node::Mipi, 0x4004_6d05, 4, "hold source reset"),
    request(Node::Mipi, 0x4004_6d07, 4, "hold receiver reset"),
    request(Node::Mipi, 0x40c0_6d01, 192, "receiver settings"),
    request(Node::Mipi, 0x4004_6d10, 4, "enable source clock"),
    request(Node::Mipi, 0x4004_6d06, 4, "release source reset"),
];

const fn encoder(number: u32, size: usize, name: &'static str) -> Request {
    request(Node::Encoder, number, size, name)
}
pub const ENC_CREATE: Request = encoder(0x5600, 112, "create encoder");
pub const ENC_DESTROY: Request = encoder(0x5601, 0, "destroy encoder");
pub const ENC_RESET: Request = encoder(0x5602, 0, "reset encoder");
pub const ENC_START: Request = encoder(0x5603, 4, "start encoder");
pub const ENC_STOP: Request = encoder(0x5604, 0, "stop encoder");
pub const ENC_GET_SETTINGS: Request = encoder(0x5607, 112, "read encoder settings");
pub const ENC_GET_PICTURE: Request = encoder(0x5608, 16, "get picture");
pub const ENC_RELEASE_PICTURE: Request = encoder(0x5609, 384, "release picture");
pub const ENC_COMPLETE: Request = encoder(0x560d, 1, "ask for a complete picture");
pub const ENC_SET_VUI: Request = encoder(0x5614, 28, "encoder timing");
pub const ENC_GET_VUI: Request = encoder(0x5615, 28, "read encoder timing");
pub const ENC_GET_RATE: Request = encoder(0x561a, 292, "read rate control");
pub const ENC_SET_RATE: Request = encoder(0x561b, 292, "rate control");

/// Every request that is used. The filter for system calls lets no other pass.
pub const REQUESTS: [u32; 34] = [
    POOLS.number,
    SYS_GET.number,
    SYS_SET.number,
    SYS_BIND.number,
    VI_SET.number,
    VI_GET.number,
    GROUP_CREATE.number,
    GROUP_DESTROY.number,
    GROUP_START.number,
    GROUP_STOP.number,
    GROUP_RESET.number,
    OUT_SET.number,
    OUT_ENABLE.number,
    OUT_DISABLE.number,
    OUT_ATTACH.number,
    OUT_DETACH.number,
    ENC_CREATE.number,
    ENC_DESTROY.number,
    ENC_RESET.number,
    ENC_START.number,
    ENC_STOP.number,
    ENC_GET_SETTINGS.number,
    ENC_GET_PICTURE.number,
    ENC_RELEASE_PICTURE.number,
    ENC_COMPLETE.number,
    ENC_SET_VUI.number,
    ENC_GET_VUI.number,
    ENC_GET_RATE.number,
    ENC_SET_RATE.number,
    MIPI[0].number,
    MIPI[1].number,
    MIPI[2].number,
    MIPI[3].number,
    MIPI[4].number,
];

pub const PICTURE: usize = 384;
pub const PACK: usize = 144;
/// The driver never returns more parts for one H.264 picture, and it does not check how much room there is.
pub const PACKS: usize = 12;

pub fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
pub fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}
pub fn get32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(std::array::from_fn(|i| b[at + i]))
}
pub fn get64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(std::array::from_fn(|i| b[at + i]))
}

/// The common form of pool and system commands: a number, and a value or an address.
pub fn command(number: u32, value: u64) -> [u8; 16] {
    let mut b = [0; 16];
    put32(&mut b, 0, number);
    put64(&mut b, 8, value);
    b
}

pub const POOL: usize = 56;
pub const POOL_CONFIGS: usize = 904;

pub fn pool(block: u32, blocks: u32, name: &str) -> [u8; POOL] {
    let mut b = [0; POOL];
    put32(&mut b, 0, block);
    put32(&mut b, 4, blocks);
    b[8] = 2;
    b[9..9 + name.len()].copy_from_slice(name.as_bytes());
    b
}
/// The number and the address that the driver gave to a new pool.
pub fn pool_result(b: &[u8; POOL]) -> (u32, u64) {
    (get32(b, 44), get64(b, 48))
}
pub fn common_pools(one: &[u8; POOL]) -> [u8; POOL_CONFIGS] {
    let mut b = [0; POOL_CONFIGS];
    put32(&mut b, 0, 1);
    b[8..8 + POOL].copy_from_slice(one);
    b
}

/// A place where a connection between stages begins or ends: module and channel.
#[derive(Debug, Clone, Copy)]
pub struct End(pub u32, pub u32);
pub const INPUT: u32 = 14;
pub const SCALER: u32 = 6;
pub const ENCODER: u32 = 7;

pub fn bind(connect: bool, from: End, to: End) -> [u8; 420] {
    let mut b = [0; 420];
    b[0] = connect.into();
    put32(&mut b, 8, from.0);
    put32(&mut b, 16, from.1);
    put32(&mut b, 20, to.0);
    put32(&mut b, 28, to.1);
    b
}

/// The steps for the video input: number and the device, pipe and channel they are for (-1 for none).
#[derive(Debug, Clone, Copy)]
pub struct InputStep(pub u32, pub [i32; 3]);
pub const VI_DEVICE: InputStep = InputStep(0, [0, -1, -1]);
pub const VI_ENABLE_DEVICE: InputStep = InputStep(2, [0, -1, -1]);
pub const VI_CREATE_PIPE: InputStep = InputStep(4, [-1, 0, -1]);
pub const VI_START_PIPE: InputStep = InputStep(8, [-1, 0, -1]);
pub const VI_CHANNEL: InputStep = InputStep(10, [-1, 0, 0]);
pub const VI_ENABLE_CHANNEL: InputStep = InputStep(12, [-1, 0, 0]);
pub const VI_DISABLE_CHANNEL: InputStep = InputStep(13, [-1, 0, 0]);
/// Where the address of the data goes for these steps.
pub const VI_STEP_DATA: usize = 24;
/// Where it goes for the two controls below.
pub const VI_CONTROL_DATA: usize = 40;

pub fn input_step(s: InputStep) -> [u8; 48] {
    let mut b = [0; 48];
    put32(&mut b, 0, 48);
    put32(&mut b, 4, s.0);
    for (i, v) in s.1.into_iter().enumerate() {
        put32(&mut b, 8 + 4 * i, v as u32);
    }
    b
}
pub const VI_SOURCE: u32 = 20;
pub const VI_BUFFER_SIZE: u32 = 40;
pub fn input_control(number: u32) -> [u8; 48] {
    let mut b = [0; 48];
    put32(&mut b, 0, number);
    b
}

const NONE: u32 = u32::MAX;
const NV21: u32 = 19;
const UYVY: u32 = 23;

fn table<const N: usize>(values: &[(usize, u32)]) -> [u8; N] {
    let mut b = [0; N];
    for (at, v) in values {
        put32(&mut b, *at, *v);
    }
    b
}

pub fn input_device(s: Size) -> [u8; 140] {
    table(&[
        (0, 8),
        (8, 1),
        (12, NONE),
        (16, NONE),
        (20, NONE),
        (24, NONE),
        (28, 2),
        (32, 1),
        (36, 1),
        (48, 1),
        (60, s.width),
        (72, s.height),
        (96, s.width),
        (100, s.height),
        (108, s.height),
        (124, 60),
    ])
}
pub fn input_pipe(s: Size) -> [u8; 44] {
    table(&[
        (8, s.width),
        (12, s.height),
        (16, 9),
        (20, 1),
        (24, 2),
        (28, 1),
        (32, NONE),
        (36, NONE),
        (40, 1),
    ])
}
pub fn input_channel(s: Size) -> [u8; 44] {
    table(&[
        (0, s.width),
        (4, s.height),
        (8, NV21),
        (20, 1),
        (32, NONE),
        (36, NONE),
        (40, NONE),
    ])
}
/// Without this, or with another size than that of the computer, the input delivers no pictures. video-interface.md, 5.5.
pub fn input_source(s: Size) -> [u8; 44] {
    let mut b = [0; 44];
    put32(&mut b, 8, 1);
    let (w, h) = (s.width, s.height);
    for (i, v) in [w, h, 0, 0, w, h, w, h].into_iter().enumerate() {
        b[12 + 2 * i..14 + 2 * i].copy_from_slice(&(v as u16).to_le_bytes());
    }
    b
}

/// How the bridge is wired to the chip on a board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Receiver {
    /// The clock lane first, then the data lanes.
    pub lanes: [i16; 5],
    pub swapped: [bool; 5],
    pub settle: u8,
}

pub fn receiver(r: &Receiver) -> [u8; 192] {
    let mut b = [0; 192];
    put32(&mut b, 4, 4);
    put32(&mut b, 16, 3);
    for (i, lane) in r.lanes.into_iter().enumerate() {
        b[20 + 2 * i..22 + 2 * i].copy_from_slice(&lane.to_le_bytes());
        b[40 + i] = r.swapped[i].into();
    }
    b[45] = 1;
    b[46] = r.settle;
    b
}

pub fn scaler(s: Size) -> [u8; 28] {
    table(&[
        (4, s.width),
        (8, s.height),
        (12, UYVY),
        (16, NONE),
        (20, NONE),
    ])
}
/// The scaler passes on `to` of every `from` pictures.
pub fn scaler_output(s: Size, from: u32, to: u32) -> [u8; 100] {
    table(&[
        (8, s.width),
        (12, s.height),
        (20, NV21),
        (24, from),
        (28, to),
    ])
}

/// H.264 with a constant bit rate.
pub fn encoder_settings(s: Size, buffer: u32, group: u32, fps: u32, kbps: u32) -> [u8; 112] {
    table(&[
        (0, 96),
        (4, s.width),
        (8, s.height),
        (12, buffer),
        (20, 1), // one whole picture at a time
        (24, s.width),
        (28, s.height),
        (64, 1), // constant bit rate
        (68, group),
        (72, 2), // seconds over which the rate is held
        (76, fps),
        (80, fps),
        (84, kbps),
        (100, 2), // complete pictures are this much finer
    ])
}

/// Changes the timing in the stream to `fps`.
pub fn set_timing(vui: &mut [u8; 28], fps: u32) {
    vui[8] = 1;
    vui[9] = 1;
    put32(vui, 12, 1000);
    put32(vui, 16, 2000 * fps);
}

/// Raises the lowest quantiser, for pictures that depend on others and for complete ones. The driver does not check that they stay
/// below the highest ones.
pub fn set_lowest_quantiser(rate: &mut [u8; 292], dependent: u32, complete: u32) {
    let highest = (get32(rate, 228), get32(rate, 236));
    put32(rate, 232, dependent.min(highest.0));
    put32(rate, 240, complete.min(highest.1));
}

/// A part of an encoded picture in the memory of the encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pack {
    pub address: u64,
    pub length: usize,
    /// The kind of H.264 unit.
    pub kind: u32,
}

/// `None` if the driver returned nonsense.
pub fn pack(b: &[u8]) -> Option<Pack> {
    let (length, skip) = (get32(b, 16), get32(b, 40));
    Some(Pack {
        address: get64(b, 0).checked_add(skip.into())?,
        length: length.checked_sub(skip)? as usize,
        kind: get32(b, 36),
    })
}
pub const COMPLETE: u32 = 5;

#[cfg(test)]
mod tests {
    use super::*;

    /// The same arguments made by nanokvm-go, which works on both boards.
    #[test]
    fn layouts_are_those_of_nanokvm_go() {
        let hd = Size {
            width: 1920,
            height: 1080,
        };
        let input = pool(4_177_920, 2, "gluur_input");
        let settings = |settle| Receiver {
            lanes: [2, 4, 3, 1, 0],
            swapped: [false; 5],
            settle,
        };
        let mut vui = [0; 28];
        set_timing(&mut vui, 30);
        let mut rate = [0; 292];
        put32(&mut rate, 228, 51);
        put32(&mut rate, 236, 51);
        set_lowest_quantiser(&mut rate, 20, 16);
        let ours: Vec<(&str, Vec<u8>)> = vec![
            ("pool", input.into()),
            ("pools", common_pools(&input).into()),
            (
                "bind_input",
                bind(true, End(INPUT, 0), End(SCALER, 0)).into(),
            ),
            (
                "unbind_encoder",
                bind(false, End(SCALER, 1), End(ENCODER, 1)).into(),
            ),
            ("device", input_device(hd).into()),
            ("pipe", input_pipe(hd).into()),
            ("channel", input_channel(hd).into()),
            ("source", input_source(hd).into()),
            ("receiver8", receiver(&settings(8)).into()),
            ("receiver20", receiver(&settings(20)).into()),
            ("scaler", scaler(hd).into()),
            ("output", scaler_output(hd, 60, 30).into()),
            ("step_channel", input_step(VI_CHANNEL).into()),
            ("step_device", input_step(VI_DEVICE).into()),
            ("control_source", input_control(VI_SOURCE).into()),
            (
                "encoder",
                encoder_settings(hd, 1_037_312, 60, 30, 3000).into(),
            ),
            ("vui", vui.into()),
            ("rate", rate.into()),
        ];
        let golden: Vec<&str> = include_str!("golden.txt").lines().collect();
        assert_eq!(ours.len(), golden.len());
        for ((name, bytes), line) in ours.iter().zip(golden) {
            let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(format!("{name} {hex}"), line);
        }
    }

    #[test]
    fn nonsense_from_the_driver_is_refused() {
        let mut b = [0; PACK];
        put64(&mut b, 0, 0x1000);
        put32(&mut b, 16, 100);
        put32(&mut b, 40, 4);
        put32(&mut b, 36, COMPLETE);
        assert_eq!(
            pack(&b),
            Some(Pack {
                address: 0x1004,
                length: 96,
                kind: 5
            })
        );
        put32(&mut b, 40, 101);
        assert_eq!(pack(&b), None);
        put32(&mut b, 40, 4);
        put64(&mut b, 0, u64::MAX);
        assert_eq!(pack(&b), None);
    }
}
