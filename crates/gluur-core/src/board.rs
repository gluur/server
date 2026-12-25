//! What a board provides. A new board implements these traits in its own crate.

use std::fs::File;
use std::io;
use std::time::Duration;

use crate::input::ToInput;
use crate::media::Image;
use crate::power::Button;
use crate::video::{Picture, Signal};

/// Captures and encodes the screen of the attached computer.
pub trait VideoSource {
    /// The role has given up its rights. Everything was opened before; from now on nothing can be opened, but threads can start.
    fn confined(&mut self) {}

    fn signal(&mut self) -> Signal;

    /// The only screen size, width and height, that this board can capture, if there is only one.
    fn only_size(&self) -> Option<(u16, u16)> {
        None
    }

    /// The next picture. Waits at most about `timeout` and returns `None` if there was no new one.
    /// With `complete` the picture must not depend on earlier ones.
    fn next_picture(&mut self, complete: bool, timeout: Duration) -> io::Result<Option<Picture>>;

    /// Nobody watches: stop the hardware until the next call of `next_picture`.
    fn pause(&mut self) {}
}

/// The keys of one viewer for SRTP with AES-128 in counter mode and HMAC-SHA1-80.
#[derive(Clone, PartialEq, Eq)]
pub struct PacketKeys {
    pub cipher: [u8; 16],
    pub auth: [u8; 20],
}

/// A video packet that is not protected yet.
pub struct PlainPacket<'a> {
    /// The header, the content, and room for the tag.
    pub data: &'a mut [u8],
    pub header: usize,
    /// How often the sequence number started again.
    pub rollover: u32,
    /// The first counter block.
    pub counter: [u8; 16],
}

impl PlainPacket<'_> {
    pub const TAG: usize = 10;
}

/// A chip that protects video packets faster than the processor.
pub trait PacketCrypto: Send {
    /// Whether it can do a packet with this header and this length, without the tag.
    fn takes(&self, header: usize, length: usize) -> bool;

    /// Protects packets in place, in order, and returns how many are done. If that is not all of them, the content of the others is
    /// unknown, and they must not be sent.
    fn protect(&mut self, packets: &mut [PlainPacket<'_>]) -> usize;
}

/// The most packets for one call of [`PacketCrypto::protect`].
pub const PACKETS: usize = 16;

/// `None` if the chip cannot be used.
pub type OpenPacketCrypto = fn(&PacketKeys) -> Option<Box<dyn PacketCrypto>>;

/// The keyboard and mouse that the attached computer sees.
pub trait InputSink {
    /// The values were checked already. This must not wait for the computer, which may be off: the same role times the power buttons.
    /// Presses of the power buttons do not come here.
    fn send(&mut self, event: &ToInput) -> io::Result<()>;
}

/// A drive that the attached computer sees, with a CD or USB disk that it can only read.
pub trait VirtualDrive {
    /// The file was checked already, and the drive is empty. Like [`InputSink::send`], this must not wait for the computer.
    fn insert(&mut self, image: &Image, file: File, size: u64) -> io::Result<()>;

    /// To eject from an empty drive is fine.
    fn eject(&mut self) -> io::Result<()>;
}

/// The power and reset buttons of the attached computer.
pub trait PowerButtons {
    /// Presses a button or lets go of it. To let go of a button that is not down is fine.
    fn set(&mut self, button: Button, down: bool) -> io::Result<()>;

    /// Whether the computer is on, if the board can tell.
    fn is_on(&mut self) -> Option<bool>;
}
