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
mod systems;
mod video;

use std::io;

use gluur_core::sizes::{self, COMMON, Next};

pub use buttons::{Buttons, Places};
pub use layout::REQUESTS as VIDEO_REQUESTS;
pub use layout::Receiver;
pub use srtp::{
    REQUESTS as PACKET_REQUESTS, forget as forget_packet_crypto, open as packet_crypto,
    prepare as prepare_packet_crypto,
};
pub use systems::{Card, CardSystems, systems};
pub use video::Video;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl From<sizes::Size> for Size {
    fn from(s: sizes::Size) -> Self {
        Size {
            width: s.width.into(),
            height: s.height.into(),
        }
    }
}

/// The capture driver has this file only with our change for other widths. video-interface.md, 5.7.
const DRIVER: &str = "/sys/module/soph_vi/version";
const CHANGED: &str = "nanokvm-vi-yuv-stride-v2";

/// The sizes that this capture driver shows straight. With others the picture is slanted, and nothing tells us that.
#[derive(Debug, Clone)]
struct Usable {
    /// The usual ones, the most likely first.
    list: Vec<sizes::Size>,
    /// Every width is a multiple of this, also of a size that is not in the list.
    step: u16,
}

impl Usable {
    fn new(driver: Option<&str>) -> Self {
        let step = if driver.map(str::trim) == Some(CHANGED) {
            8
        } else {
            32
        };
        let list = COMMON.into_iter().filter(|s| s.width % step == 0).collect();
        Usable { list, step }
    }

    fn takes(&self, size: sizes::Size) -> bool {
        self.list.contains(&size) || sizes::fits(size, self.step)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Settings {
    /// The size to begin with. `None`: the most likely one.
    pub start: Option<Next>,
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
        // The Lite has the base hardware of the Cube.
        "nanokvm-cube" | "nanokvm-lite" => 20,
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
        Usable::new(std::fs::read_to_string(DRIVER).ok().as_deref()),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slanted_sizes_are_never_offered() {
        let text = |driver| {
            Usable::new(driver)
                .list
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" ")
        };
        let stock = "1920x1080 1280x720 1024x768 800x600 640x480 1280x1024 1600x900 1440x900 1280x800 1280x960 1152x864 1440x1080";
        for driver in [None, Some(""), Some("nanokvm-vi-yuv-stride-v1\n")] {
            assert_eq!(text(driver), stock);
        }
        let changed = text(Some("nanokvm-vi-yuv-stride-v2\n"));
        assert_eq!(Usable::new(Some(CHANGED)).list.len(), COMMON.len());
        for more in [
            "720x400",
            "720x480",
            "720x576",
            "1360x768",
            "1400x1050",
            "1680x1050",
        ] {
            assert!(changed.contains(more) && !stock.contains(more));
        }
        let takes = |driver, w, h| Usable::new(driver).takes(sizes::Size::new(w, h));
        assert!(takes(None, 1280, 768) && takes(Some(CHANGED), 1048, 768));
        assert!(!takes(None, 1048, 768) && !takes(None, 1360, 768));
        for driver in [None, Some(CHANGED)] {
            assert!(!takes(driver, 1366, 768) && !takes(driver, 1920, 1200));
        }
    }
}
