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
    REQUESTS as PACKET_REQUESTS, forget as forget_packet_crypto, open as packet_crypto,
    prepare as prepare_packet_crypto,
};
pub use video::Video;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct Settings {
    pub trial: Trial,
    pub receiver: Receiver,
    /// Pictures per second to encode, if the computer sends that many.
    pub fps: u32,
    pub kbps: u32,
    /// A complete picture comes at least this often, in pictures.
    pub group: u32,
}

/// How long the device of the encoder stays open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderNode {
    /// Only while there is an encoder. That needs the right to open it at any time.
    Reopen,
    /// From the start until the last encoder is gone.
    Keep,
    /// Until the process ends. Only for a test: it stays open while the memory pools go away.
    KeepToExit,
}

/// What tests can change to find the cause of a problem.
#[derive(Debug, Clone, Copy)]
pub struct Trial {
    pub node: EncoderNode,
    /// Open the counters of the kernel once and read them only after the start. Otherwise open them each time, from the start.
    pub hold_counters: bool,
}

impl Trial {
    /// What the server does.
    pub const NONE: Trial = Trial {
        node: EncoderNode::Keep,
        hold_counters: true,
    };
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
        Box::new(kernel::Logged::new(kernel)),
        settings,
        counters::Counters::open(settings.trial.hold_counters)?,
    )?)
}
