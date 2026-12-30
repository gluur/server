//! What the attached computer sees on its USB port: a keyboard, two mice and a drive. From `s8-host-control.md`.
//!
//! The starting process defines the device with [`define`]. The input role sends reports with [`Hid`], and the drive role changes the image
//! with [`Disk`].

mod device;
mod disk;
mod hid;
mod reports;
mod speed;

pub use device::{Device, Id, define, drive_folders, has_port, open_hid};
pub use disk::Disk;
pub use hid::{Bus, Hid, Node, Tuning};
pub use speed::SpeedFiles;
