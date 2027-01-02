//! What a board provides. A new board implements these traits in its own crate.

use std::fs::File;
use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::time::{Duration, Instant};

use crate::input::ToInput;
use crate::media::Image;
use crate::net::{Link, Settings, Station};
use crate::power::{Button, Computer, Locks, Press, SupplyAsk, SupplyState, Usb};
use crate::sizes::Next;
use crate::video::{Picture, Rate, Signal, Small};

/// Captures and encodes the screen of the attached computer.
pub trait VideoSource {
    /// The role has given up its rights. Everything was opened before; from now on nothing can be opened, but threads can start.
    fn confined(&mut self) {}

    fn signal(&mut self) -> Signal;

    /// How many pictures per second the computer sends, also if we make fewer of them. 0: nobody knows.
    fn sent(&self) -> u16 {
        0
    }

    /// The computer seems to use another screen size, and this board has to start again for that. The role then ends in order, and a new one
    /// starts. Asked only while somebody watches, because each start uses the hardware.
    fn start_again(&mut self) -> Option<Next> {
        None
    }

    /// The next picture. Waits at most about `timeout` and returns `None` if there was no new one.
    /// With `complete` the picture must not depend on earlier ones.
    fn next_picture(&mut self, complete: bool, timeout: Duration) -> io::Result<Option<Picture>>;

    /// Pictures from now on are made like this. The next one is complete.
    fn set_rate(&mut self, rate: Rate);

    /// From now on also make small pictures that fit into this, a few in each second. `None`: no more.
    fn want_small(&mut self, _room: Option<(u16, u16)>) {}

    /// The newest small one, if it was not taken yet. They come from the same pictures as `next_picture`.
    fn small(&mut self) -> Option<Small> {
        None
    }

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
///
/// Nothing here may wait for the computer, which may be off: the same role times the power buttons. What cannot be sent at once is sent
/// by [`InputSink::work`].
pub trait InputSink {
    /// The values were checked already. Presses of the power buttons do not come here.
    fn send(&mut self, event: &ToInput, now: Instant) -> io::Result<()>;

    /// Goes on with what still has to be sent. Called often, and at the time that [`InputSink::next`] says.
    fn work(&mut self, _now: Instant) -> io::Result<()> {
        Ok(())
    }

    /// When there is something to do again.
    fn next(&self) -> Option<Instant> {
        None
    }

    /// `None`: the computer sees no keyboard and mouse.
    fn usb(&self) -> Option<Usb>;

    /// What the lights of the keyboard show. `None`: nobody knows.
    fn locks(&self) -> Option<Locks> {
        None
    }
}

/// A drive that the attached computer sees, with a CD or USB disk that it can only read. It has a process of its own, so it may wait.
pub trait VirtualDrive {
    /// Images that are not smaller cannot be a CD.
    fn cd_limit(&self) -> u64;

    /// What is in the drive now, and whether it is a CD. The computer can eject it too.
    fn inserted(&mut self) -> io::Result<Option<(Image, bool)>>;

    /// The file was checked already, and the drive is empty.
    fn insert(&mut self, image: &Image, cd: bool, file: File, size: u64) -> io::Result<()>;

    /// To eject from an empty drive is fine. `ResourceBusy`: the computer has locked the drive. Linux does that with each CD.
    fn eject(&mut self) -> io::Result<()>;

    /// Whether [`force`](Self::force) works here.
    fn can_force(&self) -> bool;

    /// Takes the image out although the computer has locked the drive.
    fn force(&mut self) -> io::Result<()>;
}

/// The button on the device itself, for its tiny screen. It never does anything with the attached computer.
pub trait DeviceButton {
    /// It can be read when [`Self::next`] has something.
    fn fd(&self) -> BorrowedFd<'_>;

    /// Whether the button went down or up, one change at a time and without waiting. `None`: nothing more happened.
    fn next(&mut self) -> io::Result<Option<bool>>;
}

/// One finger on a touch screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Touch {
    /// It is there, on this place of the glass, whichever way the picture is turned.
    At(i32, i32),
    Up,
    /// The kernel had more to say than we read, so nobody knows what happened.
    Lost,
}

/// The touch screen on the device itself.
pub trait TouchPanel {
    /// It can be read when [`Self::next`] has something.
    fn fd(&self) -> BorrowedFd<'_>;

    /// What happened, one thing at a time and without waiting. `None`: nothing more.
    fn next(&mut self) -> io::Result<Option<Touch>>;
}

/// The power and reset buttons of the attached computer.
pub trait PowerButtons {
    /// Begins this press. The caller lets go of the button with [`Self::set`] when [`Press::time`] is over. A board that times a press
    /// itself needs to know from the start which one it is.
    fn press(&mut self, press: Press) -> io::Result<()> {
        self.set(press.button(), true)
    }

    /// Presses a button or lets go of it. To let go of a button that is not down is fine.
    fn set(&mut self, button: Button, down: bool) -> io::Result<()>;

    /// Lets go of both. One that fails does not keep the other one down.
    fn release(&mut self) -> io::Result<()> {
        let results = Button::ALL.map(|b| self.set(b, false));
        results.into_iter().collect()
    }

    /// Whether this one is connected.
    fn has(&self, _button: Button) -> bool {
        true
    }

    /// A copy for another process, if only one at a time can open them.
    fn share(&self) -> io::Result<Option<OwnedFd>> {
        Ok(None)
    }

    /// Whether one of them is down, whoever pressed it.
    fn is_down(&self) -> io::Result<bool> {
        Ok(false)
    }

    fn computer(&mut self, now: Instant) -> Computer;
}

/// A board in the supply of the attached computer, which switches and measures it.
pub trait PowerSupply {
    /// What it said last. `None`: there is none, or it has been silent for too long. It can come and go at any time.
    fn state(&mut self) -> io::Result<Option<SupplyState>>;

    /// The next state says whether it happened.
    fn ask(&mut self, what: SupplyAsk) -> io::Result<()>;
}

/// The network connections of the device itself.
pub trait Network {
    fn links(&mut self) -> Vec<Link>;

    /// Looks for wireless networks. This may take some seconds.
    fn scan(&mut self) -> io::Result<Vec<Station>>;

    /// Uses these settings, and leaves alone what is the same as in `before`. They were checked, and no password in them is `Same`.
    /// An error means that something could not even be tried. A router that does not answer is no error.
    fn apply(&mut self, before: Option<&Settings>, now: &Settings) -> io::Result<()>;

    /// Called at least every few seconds.
    fn work(&mut self, _now: Instant) {}
}

/// One of the two complete systems that some devices have. Each has a kernel and everything else that the device needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    A,
    B,
}

impl Slot {
    pub fn other(self) -> Self {
        match self {
            Slot::A => Slot::B,
            Slot::B => Slot::A,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Slot::A => "a",
            Slot::B => "b",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Slot::A, Slot::B].into_iter().find(|s| s.name() == name)
    }
}

/// How the device started. This comes from the boot loader and does not change before the next start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Start {
    pub running: Slot,
    pub how: How,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// This one is kept.
    Kept,
    /// It started this one because of [`Mark::once`].
    Trial,
    /// The kernel of the kept one could not be loaded, so this one runs. Nobody chose it, and the mark still says the other one.
    Other,
}

impl How {
    pub const ALL: [How; 3] = [How::Kept, How::Trial, How::Other];

    pub fn name(self) -> &'static str {
        match self {
            How::Kept => "kept",
            How::Trial => "trial",
            How::Other => "other",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        How::ALL.into_iter().find(|h| h.name() == name)
    }
}

/// What the boot loader reads to choose a system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    /// Starts normally. If its kernel cannot be loaded, the other one starts.
    pub kept: Slot,
    /// The next start uses the other one. The boot loader clears this **before** it starts it. If it cannot do that, it starts the kept one,
    /// and tries again at the next start.
    pub once: bool,
}

/// A device with two systems, of which one runs. This is only the access to the hardware: what to do when is in `gluur_update::systems`.
pub trait TwoSystems {
    fn start(&self) -> Start;

    /// The version of the system that runs, from a file in it.
    fn version(&self) -> io::Result<String>;

    /// `InvalidData`: all copies of it are damaged. Then the boot loader starts A, and B only if that kernel cannot be loaded.
    fn mark(&self) -> io::Result<Mark>;

    /// Replaces the mark in one step: after a power cut it is the old one or the new one. So the card needs two copies with a number and a
    /// checksum, and the boot loader must write in the same way. It is on the card when this returns.
    fn set_mark(&mut self, mark: Mark) -> io::Result<()>;

    /// The places for the kernel and for the rest of the system that does **not** run, to write and to read back. The size of a place is
    /// the size of the open file. This must be an error when anything uses that system.
    fn open_other(&self) -> io::Result<[File; 2]>;

    /// Tells the guard outside of the server that the system on trial stays. Otherwise that restarts the device after a while.
    fn stays(&mut self) -> io::Result<()>;

    /// Restarts the device in order. Our own processes have ended before. An error: it still runs.
    fn restart(&mut self) -> io::Result<()>;
}
