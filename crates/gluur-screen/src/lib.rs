//! The pages of the small screen on the device, and when it is dark. No hardware and no clock in here: the caller says what time it is.
//!
//! A monochrome screen with a button has [`Keeper`] and [`draw`], and one with colours and touch has [`Touched`] and [`paint`].

mod eyes;
mod keeper;
mod pages;
mod paint;
mod scene;
mod touched;

pub use keeper::{Keeper, MINUTE, Page};
pub use pages::{check, draw};
pub use paint::{paint, sample};
pub use scene::{Face, Mood, Scene};
pub use touched::{Light, Touched};
