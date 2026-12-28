//! H.264 from the encoder of the RV1126B, through Rockchip's library `mpp` and its driver `/dev/mpp_service`. Linux has no driver of the
//! usual kind for this chip.
//!
//! The library is only in a build with the feature `mpp`. Everything is opened by [`open`], and nothing later. Its threads come later, at the first
//! picture, when the role has given up its rights.

#[cfg(feature = "mpp")]
mod chip;

use std::io;

use board_v4l2::Encoder;

/// The requests that are used after the role gave up its rights: the one of `mpp_service`, a new piece of memory from a heap, and the
/// two that tell a piece of memory that the processor uses it.
pub const REQUESTS: [u32; 4] = [0x4004_7601, 0xc018_4800, 0x4008_6200, 0x4010_6202];

/// Opens the encoder.
pub fn open() -> io::Result<Box<dyn Encoder>> {
    #[cfg(feature = "mpp")]
    return Ok(Box::new(chip::Chip::open()?));
    #[cfg(not(feature = "mpp"))]
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "this build has no library for the encoder of this board",
    ))
}
