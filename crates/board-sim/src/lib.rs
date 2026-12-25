//! A simulated board: a drawn screen that shows the keys and the mouse it receives. It runs on any Linux PC.

mod drive;
mod input;
#[allow(dead_code)]
mod mit;
mod network;
mod screen;
mod video;

use std::io;
use std::path::{Path, PathBuf};

pub use drive::SimDrive;
pub use input::{SimInput, SimPower};
pub use network::SimNetwork;
pub use video::SimVideo;

/// The simulated computer: what the input role received is sent to the video role through this socket, so that the screen can
/// show it. This link exists only in the simulator.
fn screen_socket(state: &Path) -> PathBuf {
    state.join("sim-screen.sock")
}

/// Where the input role records what it receives, one line per message.
pub fn record_file(state: &Path) -> PathBuf {
    state.join("sim-input.log")
}

/// Where the input role records the power buttons, over all its restarts.
pub fn power_file(state: &Path) -> PathBuf {
    state.join("sim-power.log")
}

/// Whether the simulated computer is on: `on ` or `off`.
fn computer_file(state: &Path) -> PathBuf {
    state.join("sim-computer")
}

/// A test can write what the screen does: `busy`, much changes, `stuck`, no pictures come although there is a signal, or `hangs`, like a
/// driver that does not answer until something else is written.
pub fn screen_file(state: &Path) -> PathBuf {
    state.join("sim-screen")
}

/// Opens the simulated video input. A complete picture comes at least every `every` pictures.
pub fn video(state: &Path, every: u32) -> io::Result<SimVideo> {
    SimVideo::new(
        &screen_socket(state),
        &screen_file(state),
        &computer_file(state),
        every,
    )
}

/// Opens the simulated keyboard and mouse.
pub fn input(state: &Path) -> io::Result<SimInput> {
    SimInput::new(&record_file(state), screen_socket(state))
}

/// Where the drive role records what was in the drive, over all its restarts.
pub fn drive_file(state: &Path) -> PathBuf {
    state.join("sim-drive.log")
}

/// Opens the simulated drive.
pub fn drive(state: &Path) -> io::Result<SimDrive> {
    SimDrive::new(&drive_file(state), screen_socket(state))
}

/// Opens the simulated power and reset buttons.
pub fn power(state: &Path) -> io::Result<SimPower> {
    SimPower::new(&power_file(state), &computer_file(state))
}

/// Where the net role records which settings were used, without passwords.
pub fn network_file(state: &Path) -> PathBuf {
    state.join("sim-network.log")
}

/// Opens the simulated network.
pub fn network(state: &Path) -> io::Result<SimNetwork> {
    SimNetwork::new(&network_file(state))
}
