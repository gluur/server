//! The places in `node.rs`, against structures that the compiler lays out for the system that the test runs on. The fields are those that
//! the documentation of the kernel describes, "Video for Linux API", in their order; what we do not use is only as long as there.

use std::ffi::c_ulong;
use std::mem::{offset_of, size_of};

use crate::node::layout::*;

type Address = *mut u8;

/// `v4l2_format`. One of the kinds that it can hold has addresses, so the content starts where an address could.
#[repr(C)]
struct AFormat {
    kind: u32,
    content: Content,
}

#[repr(C)]
union Content {
    window: (u32, Address),
    raw: [u8; 200],
}

/// `v4l2_buffer`, with the times of 64 bits.
#[repr(C)]
struct ABuffer {
    index: u32,
    kind: u32,
    used: u32,
    flags: u32,
    field: u32,
    seconds: i64,
    microseconds: i64,
    timecode: [u32; 4],
    sequence: u32,
    memory: u32,
    /// An offset, an address, or a descriptor.
    place: c_ulong,
    length: u32,
    reserved: u32,
    request: u32,
}

/// `v4l2_plane`
#[repr(C)]
struct APlane {
    used: u32,
    length: u32,
    place: c_ulong,
    offset: u32,
    reserved: [u32; 11],
}

/// `v4l2_edid`
#[repr(C)]
struct AnEdid {
    pad: u32,
    start: u32,
    blocks: u32,
    reserved: [u32; 5],
    data: Address,
}

/// `v4l2_ext_controls`
#[repr(C)]
struct Controls {
    which: u32,
    count: u32,
    wrong: u32,
    request: u32,
    reserved: u32,
    list: Address,
}

/// `v4l2_event`
#[repr(C)]
struct Event {
    kind: u32,
    content: [u64; 8],
    pending: u32,
    sequence: u32,
    time: [i64; 2],
    id: u32,
    reserved: [u32; 8],
}

/// `v4l2_input`
#[repr(C)]
struct AnInput {
    index: u32,
    name: [u8; 32],
    kind: u32,
    audio: u32,
    tuner: u32,
    standards: u64,
    status: u32,
    capabilities: u32,
    reserved: [u32; 3],
}

#[test]
fn structures_have_their_places() {
    assert_eq!(size_of::<AFormat>(), FORMAT);
    assert_eq!(offset_of!(AFormat, content), PICTURE);

    assert_eq!(size_of::<ABuffer>(), BUFFER);
    assert_eq!(offset_of!(ABuffer, length), BUFFER_LENGTH);
    // The others are written as numbers, because they are the same everywhere.
    assert_eq!(offset_of!(ABuffer, seconds), 24);
    assert_eq!(offset_of!(ABuffer, microseconds), 32);
    assert_eq!(offset_of!(ABuffer, memory), 60);
    assert_eq!(offset_of!(ABuffer, place), 64);

    assert_eq!(size_of::<APlane>(), PLANE);
    assert_eq!(offset_of!(APlane, length), 4);
    assert_eq!(offset_of!(APlane, place), 8);

    assert_eq!(size_of::<AnEdid>(), EDID);
    assert_eq!(offset_of!(AnEdid, data), 32);

    assert_eq!(size_of::<Controls>(), CONTROLS);
    assert_eq!(offset_of!(Controls, list), CONTROLS_LIST);

    assert_eq!(size_of::<Event>(), 136);
    assert_eq!(size_of::<AnInput>(), 80);
    assert_eq!(offset_of!(AnInput, capabilities), 60);
}
