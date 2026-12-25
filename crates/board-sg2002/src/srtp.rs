//! The crypto engine of the chip, for video packets, through our driver `nk_srtp`.
//!
//! From nanokvm-go (MIT, see LICENSE-MIT), rewritten in Rust for Gluur.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};

use gluur_core::board::{PACKETS, PacketCrypto, PacketKeys, PlainPacket};

const DEVICE: &str = "/dev/nk-srtp";
const SET_KEYS: u32 = 0x4028_4ec0;
const PROTECT: u32 = 0x4010_4ec1;
/// The driver ends with "interrupted" and leaves the packets alone when a signal comes while it waits for the engine.
const TRIES: usize = 4;

/// The engine failed. It works again only after a restart of the device.
static LOST: AtomicBool = AtomicBool::new(false);

/// One file for each viewer: the driver keeps the keys with it.
struct Engine(File);

fn call(file: &File, number: u32, argument: &mut [u8]) -> io::Result<usize> {
    // The second and third byte from the top are the size that the driver reads.
    assert_eq!(argument.len(), (number >> 16 & 0x3fff) as usize);
    for _ in 0..TRIES {
        // SAFETY: the argument has the size that is part of the number. For `PROTECT`, the addresses in it are of the array and of the
        // packets that `protect` borrows for the whole call.
        let r = unsafe { libc::ioctl(file.as_raw_fd(), number as _, argument.as_mut_ptr()) };
        if let Ok(n) = usize::try_from(r) {
            return Ok(n);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
    Err(io::ErrorKind::Interrupted.into())
}

/// Opens the engine for one viewer. `None` if there is none.
pub fn open(keys: &PacketKeys) -> Option<Box<dyn PacketCrypto>> {
    if LOST.load(Ordering::Relaxed) {
        return None;
    }
    let file = OpenOptions::new().read(true).write(true).open(DEVICE);
    let opened = file.and_then(|file| {
        let mut argument = [0; 40];
        argument[..16].copy_from_slice(&keys.cipher);
        argument[16..36].copy_from_slice(&keys.auth);
        call(&file, SET_KEYS, &mut argument).map(|_| Engine(file))
    });
    match opened {
        Ok(e) => Some(Box::new(e)),
        Err(e) => {
            eprintln!("web: no crypto engine, so in software: {DEVICE}: {e}");
            None
        }
    }
}

/// How the driver wants to hear about a packet.
fn describe(p: &mut PlainPacket<'_>) -> [u8; 32] {
    let mut b = [0; 32];
    let length = p.data.len() - PlainPacket::TAG;
    b[..8].copy_from_slice(&(p.data.as_mut_ptr() as u64).to_le_bytes());
    b[8..12].copy_from_slice(&p.rollover.to_le_bytes());
    b[12..14].copy_from_slice(&(p.header as u16).to_le_bytes());
    b[14..16].copy_from_slice(&(length as u16).to_le_bytes());
    b[16..30].copy_from_slice(&p.counter[..14]);
    b
}

impl PacketCrypto for Engine {
    fn takes(&self, header: usize, length: usize) -> bool {
        header >= 12 && header.is_multiple_of(4) && (header..=1500).contains(&length)
    }

    fn protect(&mut self, packets: &mut [PlainPacket<'_>]) -> usize {
        let count = packets.len().min(PACKETS);
        let packets = &mut packets[..count];
        for p in packets.iter() {
            let length = p.data.len().saturating_sub(PlainPacket::TAG);
            // The driver writes the tag behind the length that it is told.
            assert!(self.takes(p.header, length) && p.counter[14..] == [0, 0]);
        }
        let mut list = [[0; 32]; PACKETS];
        for (b, p) in list.iter_mut().zip(packets.iter_mut()) {
            *b = describe(p);
        }
        let mut argument = [0; 16];
        argument[..8].copy_from_slice(&(list.as_mut_ptr() as u64).to_le_bytes());
        argument[8..12].copy_from_slice(&(count as u32).to_le_bytes());
        match call(&self.0, PROTECT, &mut argument) {
            Ok(n) => n.min(count),
            Err(e) => {
                eprintln!("web: the crypto engine failed: {e}");
                if e.raw_os_error() == Some(libc::EIO) {
                    LOST.store(true, Ordering::Relaxed);
                }
                0
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_is_described_as_the_driver_wants() {
        let mut data = [0; 110];
        let address = data.as_ptr() as u64;
        let mut counter = [7; 16];
        counter[14..].fill(0);
        let b = describe(&mut PlainPacket {
            data: &mut data,
            header: 24,
            rollover: 0x0102_0304,
            counter,
        });
        assert_eq!(b[..8], address.to_le_bytes());
        assert_eq!(b[8..16], [4, 3, 2, 1, 24, 0, 100, 0]);
        assert_eq!((&b[16..30], &b[30..]), (&[7; 14][..], &[0, 0][..]));
    }

    #[test]
    fn without_the_device_there_is_no_engine() {
        let keys = PacketKeys {
            cipher: [0; 16],
            auth: [0; 20],
        };
        assert!(open(&keys).is_none());
    }
}
