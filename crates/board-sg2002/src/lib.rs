//! Boards with the SG2002 chip: capture from the HDMI bridge and H.264, with the video drivers of the kernel.
//!
//! The path of a picture: receiver (MIPI) - video input (VI) - scaler (VPSS) - encoder - memory that we read.

mod counters;
#[allow(unsafe_code)]
mod kernel;
mod layout;
#[allow(unsafe_code)]
mod srtp;
mod video;

use std::io;

pub use layout::REQUESTS as VIDEO_REQUESTS;
pub use layout::Receiver;
pub use srtp::{
    REQUESTS as PACKET_REQUESTS, open as packet_crypto, prepare as prepare_packet_crypto,
};
pub use video::Video;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct Settings {
    pub receiver: Receiver,
    /// Pictures per second to encode, if the computer sends that many.
    pub fps: u32,
    pub kbps: u32,
    /// A complete picture comes at least this often, in pictures.
    pub group: u32,
}

const LANES: [i16; 5] = [2, 4, 3, 1, 0];

/// The wiring of a known board.
pub fn board(name: &str) -> Option<Receiver> {
    let settle = match name {
        "nanokvm-cube" => 20,
        "nanokvm-pcie" => 8,
        _ => return None,
    };
    Some(Receiver {
        lanes: LANES,
        swapped: [false; 5],
        settle,
    })
}

/// Brings up the video input. This needs root. Nobody else may use the video hardware.
pub fn video(settings: Settings) -> io::Result<Video> {
    if let Some(user) = counters::other_user() {
        return Err(io::Error::other(format!(
            "the video hardware is in use by {user}"
        )));
    }
    let kernel = kernel::Hardware::new().map_err(io::Error::from)?;
    Ok(Video::new(
        Box::new(kernel),
        settings,
        counters::Counters::open()?,
    )?)
}
