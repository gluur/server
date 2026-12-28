//! The two extension boards of the JetKVM for power, on the serial line of its extension port:
//!
//! - ATX: presses the power and reset buttons of a computer and sees its lights, see [`atx`].
//! - DC: switches the supply of a small computer and measures it, see [`dc`].
//!
//! Both have a microcontroller that speaks lines of text. `notes/extension-boards.md` says where each fact about them comes from.

pub mod atx;
pub mod dc;
pub mod port;
#[cfg(test)]
mod simulated;

/// The serial line of the extension port.
pub const LINE: &str = "/dev/ttyS3";
