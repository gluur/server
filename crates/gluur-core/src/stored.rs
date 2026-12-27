//! Reads what a card really has, and not what the memory still has of it.
//!
//! There is no other way that works everywhere: `fadvise` does not exist in each kernel (that of the NanoKVM has it switched off), and the
//! call that empties the memory of a whole device needs rights that the role for updates gave up.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::FileTypeExt;

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

/// The kernel copies straight from the device to a place in the memory that begins at such a number.
const ALIGNED: usize = 4096;

/// While this exists, all reading and writing with this file goes past the memory of the kernel.
pub struct Stored<'a> {
    file: &'a File,
    before: Option<OFlags>,
    room: Vec<u8>,
    start: usize,
    size: usize,
}

impl<'a> Stored<'a> {
    /// `size` is for one read, and a multiple of 512. It fails if a device cannot be read this way, so nobody takes the memory for the card.
    /// Only the simulation and tests have a normal file here, and that is read as always.
    pub fn new(file: &'a File, size: usize) -> io::Result<Self> {
        let device = file.metadata()?.file_type().is_block_device();
        let before = if device {
            let flags = fcntl_getfl(file)?;
            fcntl_setfl(file, flags | OFlags::DIRECT)?;
            Some(flags)
        } else {
            None
        };
        let room = vec![0; size + ALIGNED];
        let start = room.as_ptr().align_offset(ALIGNED);
        Ok(Stored {
            file,
            before,
            room,
            start,
            size,
        })
    }

    /// The first read begins there, a multiple of 512. The others follow it.
    pub fn go_to(&mut self, place: u64) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(place)).map(drop)
    }

    /// The next part. It is shorter only at the end.
    pub fn read(&mut self) -> io::Result<&[u8]> {
        let room = self.room.get_mut(self.start..self.start + self.size);
        let room = room.ok_or(io::ErrorKind::InvalidInput)?;
        let n = self.file.read(room)?;
        Ok(&room[..n])
    }
}

impl Drop for Stored<'_> {
    fn drop(&mut self) {
        if let Some(flags) = self.before {
            // If this fails, the next write of a part that is no whole block fails too, and somebody hears of it.
            let _ = fcntl_setfl(self.file, flags);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_read_in_parts_from_a_place() {
        let path = std::env::temp_dir().join(format!("gluur-stored-{}", std::process::id()));
        let data: Vec<u8> = (0..3000_u32).map(|n| (n % 251) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        let file = File::open(&path).unwrap();
        let mut s = Stored::new(&file, 1024).unwrap();
        s.go_to(512).unwrap();
        let mut all = Vec::new();
        loop {
            let part = s.read().unwrap();
            if part.is_empty() {
                break;
            }
            assert_eq!(part.as_ptr() as usize % ALIGNED, 0);
            all.extend_from_slice(part);
        }
        assert_eq!(all, data[512..]);
        std::fs::remove_file(path).unwrap();
    }
}
