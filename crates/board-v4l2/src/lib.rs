//! Boards whose video comes in and goes through devices of Video for Linux: a HAT for HDMI or a capture stick, and the encoder of the
//! chip or our own. Everything here is from the public documentation of the kernel, and nothing is special to one board.

mod edid;
mod encoder;
#[cfg(test)]
mod layout_tests;
mod media;
mod node;
mod pattern;
mod picture;
mod scaler;
mod software;
#[cfg(test)]
mod tests;
mod video;

pub use encoder::{Encoder, Raw, Shared};
pub use node::{Code, Format, REQUESTS};
pub use picture::{Yuv, copy_packed};
pub use video::{Settings, open};
