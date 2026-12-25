//! The image in the virtual drive.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use gluur_core::board::VirtualDrive;
use gluur_core::media::{CD_LIMIT, Image};

/// Shown for an image whose name we cannot tell.
const UNKNOWN: &str = "unknown.img";

/// Two drives, of which at most one has an image: a computer asks only once, when it finds a drive, whether that is for CDs.
pub struct Disk {
    /// The settings of the drive for CDs, and of the other one.
    folders: [PathBuf; 2],
    cd_limit: u64,
}

impl Disk {
    /// `large_cd`: this kernel shows a large CD as a DVD instead of cutting it off.
    pub fn new(folders: [PathBuf; 2], large_cd: bool) -> Self {
        let cd_limit = if large_cd { u64::MAX } else { CD_LIMIT };
        Disk { folders, cd_limit }
    }
}

/// Newer kernels have this: any text takes the image out, whatever the computer says.
/// Documentation/ABI/testing/configfs-usb-gadget-mass-storage in Linux.
pub const FORCE: &str = "forced_eject";

fn write(folder: &Path, value: &str) -> io::Result<()> {
    write_to(&folder.join("file"), value)
}

fn write_to(path: &Path, value: &str) -> io::Result<()> {
    let mut f = OpenOptions::new().write(true).open(path)?;
    f.write_all(value.as_bytes())
}

impl VirtualDrive for Disk {
    fn cd_limit(&self) -> u64 {
        self.cd_limit
    }

    fn inserted(&mut self) -> io::Result<Option<(Image, bool)>> {
        for (folder, cd) in self.folders.iter().zip([true, false]) {
            // Opened again each time: the kernel gives the old answer to a file that stays open.
            let path = fs::read(folder.join("file"))?;
            let path = String::from_utf8_lossy(&path);
            let path = path.trim_end_matches('\n');
            if !path.is_empty() {
                let name = Path::new(path).file_name().and_then(|n| n.to_str());
                let image = name.and_then(Image::new).or_else(|| Image::new(UNKNOWN));
                return Ok(image.zip(Some(cd)));
            }
        }
        Ok(None)
    }

    fn insert(&mut self, _: &Image, cd: bool, file: File, _: u64) -> io::Result<()> {
        // The kernel opens the file again, with our rights, and keeps it open by itself.
        let path = format!("/proc/self/fd/{}\n", file.as_raw_fd());
        write(&self.folders[usize::from(!cd)], &path)
    }

    fn eject(&mut self) -> io::Result<()> {
        // Both, also when one fails.
        let results = self.folders.each_ref().map(|f| write(f, "\n"));
        results.into_iter().collect()
    }

    fn can_force(&self) -> bool {
        self.folders.iter().all(|f| f.join(FORCE).exists())
    }

    fn force(&mut self) -> io::Result<()> {
        let results = self
            .folders
            .each_ref()
            .map(|f| write_to(&f.join(FORCE), "1"));
        results.into_iter().collect()
    }
}
