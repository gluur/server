//! The network settings of the device: new ones are on trial until somebody reached the device with them, and then they are stored.

mod dhcp;
mod keeper;
mod linux;
mod radio;

pub use dhcp::event as dhcp_event;
pub use keeper::{Keeper, SETTINGS, decode, encode};
pub use linux::{EVENT, Linux};

/// The file with the country, next to the settings. It is apart from them, so that a version from before it still reads the settings.
pub const COUNTRY: &str = "country";

/// The country for the radio, if somebody gave one.
pub fn country(folder: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(folder.join(COUNTRY)).ok()?;
    gluur_core::net::is_country(&text).then_some(text)
}

/// How long new settings wait for somebody. Long enough to find the new address and to log in there.
pub const TRIAL: std::time::Duration = std::time::Duration::from_secs(300);
