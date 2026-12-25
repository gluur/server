//! The network settings of the device: new ones are on trial until somebody reached the device with them, and then they are stored.

mod dhcp;
mod keeper;
mod linux;
mod radio;

pub use dhcp::event as dhcp_event;
pub use keeper::Keeper;
pub use linux::{EVENT, Linux};

/// How long new settings wait for somebody. Long enough to find the new address and to log in there.
pub const TRIAL: std::time::Duration = std::time::Duration::from_secs(300);
