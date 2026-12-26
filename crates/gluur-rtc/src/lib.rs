//! WebRTC for the Gluur server.
//!
//! No sockets, threads or clocks in here: the web role passes in packets and the time, and sends what comes out. That keeps it easy to
//! test, and leaves room to send packets in groups and to let a crypto engine protect them.

pub mod crypto;
mod flow;
#[cfg(test)]
mod poor;
mod viewer;

pub use viewer::{Error, Protected, Viewer};
