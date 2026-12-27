//! The pages of the tiny screen on the device, and when it is dark. No hardware and no clock in here: the caller says what time it is.

mod eyes;
mod keeper;
mod pages;

pub use keeper::{Keeper, MINUTE, Page};
pub use pages::{check, draw};
