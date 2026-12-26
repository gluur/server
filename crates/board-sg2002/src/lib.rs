//! Boards with the SG2002 chip: capture from the HDMI bridge and H.264, with the video drivers of the kernel.
//!
//! The path of a picture: receiver (MIPI) - video input (VI) - scaler (VPSS) - encoder - memory that we read.

mod bridge;
mod buttons;
mod counters;
#[allow(unsafe_code)]
mod kernel;
mod layout;
#[allow(unsafe_code)]
mod srtp;
mod video;

use std::io;

pub use buttons::{Buttons, Places};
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
    /// Another process of the same test may have a video device open.
    pub shared: bool,
    /// End as commit 5e71264 did, which may have stopped a board: at once, with the capture device not last, and while the counters may
    /// still be read.
    pub hasty: bool,
    /// Stop capture without waiting for the first complete picture, but otherwise in order.
    pub early: bool,
}

impl Trial {
    /// What the server does.
    pub const NONE: Trial = Trial {
        node: EncoderNode::Keep,
        hold_counters: true,
        shared: false,
        hasty: false,
        early: false,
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

/// Another process that uses the video hardware. This needs root to see all of them.
pub fn video_user() -> Option<String> {
    counters::other_user()
}

/// Brings up the video input. This needs root. Nobody else may use the video hardware.
pub fn video(settings: Settings) -> io::Result<Video> {
    if !settings.trial.shared
        && let Some(user) = counters::other_user()
    {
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

/// Only for tests: an encoder for a capture that another process holds, with that one's memory pool.
pub fn encoder(settings: Settings, pool: u32) -> io::Result<Video> {
    let kernel = kernel::Hardware::new().map_err(io::Error::from)?;
    let kernel = Box::new(kernel::Logged::new(kernel));
    Ok(Video::only_encoder(kernel, settings, pool)?)
}

/// Only for tests: keeps the capture device open and does nothing with it.
pub fn hold_capture_node() -> io::Result<impl Drop> {
    let mut kernel = kernel::Logged::new(kernel::Hardware::new().map_err(io::Error::from)?);
    kernel::Kernel::open(&mut kernel, kernel::Node::Vi).map_err(io::Error::from)?;
    Ok(kernel)
}

/// The driver of the encoder reads this itself for each new encoder, as if the process had opened it that has the encoder open.
pub const FIRMWARE: &str = "/usr/share/fw_vcodec/coda980.bin";

const BRIDGE_VARIANT: &str = "/etc/kvm/hdmi_version";

/// What the HDMI bridge says about the signal: its size, or `None` without a signal. An error if we may not ask this bridge; then
/// nothing was sent to it.
pub fn bridge_signal() -> io::Result<Option<Size>> {
    let text = std::fs::read_to_string(BRIDGE_VARIANT)
        .map_err(|e| io::Error::new(e.kind(), format!("{BRIDGE_VARIANT}: {e}")))?;
    if bridge::Variant::parse(&text) != bridge::Variant::Ux {
        return Err(io::Error::other(format!(
            "the spec allows no access to a bridge of variant {:?}, only to ux",
            text.trim()
        )));
    }
    bridge::signal(&mut kernel::BridgeBus::open()?)
}
