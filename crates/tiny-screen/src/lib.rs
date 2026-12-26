#![doc = include_str!("../README.md")]

mod canvas;
mod display;
pub mod draw;
mod font;
#[cfg(target_os = "linux")]
mod i2c;
mod memory;
mod mono;
mod paged;

pub use canvas::{Canvas, Rect};
pub use display::{Connection, Display};
pub use font::{Font, MEDIUM, SMALL, Style};
#[cfg(target_os = "linux")]
pub use i2c::I2c;
pub use memory::{Memory, Wire};
pub use mono::Mono;
pub use paged::{Controller, Paged, Panel};
