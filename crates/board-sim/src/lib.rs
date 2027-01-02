//! A simulated board: a drawn screen that shows the keys and the mouse it receives. It runs on any Linux PC.

mod display;
mod drive;
#[allow(dead_code)]
mod exact;
mod input;
mod network;
mod screen;
pub mod systems;
mod video;

use std::io;
use std::path::{Path, PathBuf};

use gluur_core::sizes::Next;
use gluur_core::video::Rate;

use tiny_screen::{Colors, Mono};

pub use display::{SimDisplay, SimKey, SimTouch};
pub use drive::SimDrive;
pub use input::{SimInput, SimPower, SimSupply};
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

/// Where the input role records for how long the computer saw each key down, in milliseconds, when it goes up. A real computer repeats a key after
/// some time.
pub fn held_file(state: &Path) -> PathBuf {
    state.join("sim-held.log")
}

/// Where the input role records the power buttons, over all its restarts.
pub fn power_file(state: &Path) -> PathBuf {
    state.join("sim-power.log")
}

/// Without this file the simulated computer says what is on. `no `: it never says it; `bad`: it says it and does not listen to these keys.
pub fn lights_file(state: &Path) -> PathBuf {
    state.join("sim-lights")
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

/// A test can write the size that the simulated computer uses, like `1024x768`. Then the simulated board works like one that must set up
/// its capture for a size and does not see which one it is. With a second size, the board has a receiver that says that one. A
/// third word is the number of pictures per second; more than 60 are too many.
pub fn size_file(state: &Path) -> PathBuf {
    state.join("sim-size")
}

/// Opens the simulated video input.
pub fn video(state: &Path, rate: Rate, size: Option<Next>) -> io::Result<SimVideo> {
    SimVideo::new(
        &screen_socket(state),
        &screen_file(state),
        &computer_file(state),
        &size_file(state),
        rate,
        size,
    )
}

/// Opens the simulated keyboard and mouse.
pub fn input(state: &Path) -> io::Result<SimInput> {
    SimInput::new(
        &record_file(state),
        &held_file(state),
        screen_socket(state),
        &computer_file(state),
    )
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

/// Whether a board is in the supply, see [`SimSupply`].
pub fn supply_file(state: &Path) -> PathBuf {
    state.join("sim-supply")
}

pub fn supply(state: &Path) -> io::Result<SimSupply> {
    SimSupply::new(&supply_file(state))
}

/// Where the net role records which settings were used, without passwords.
pub fn network_file(state: &Path) -> PathBuf {
    state.join("sim-network.log")
}

/// Opens the simulated network.
pub fn network(state: &Path) -> io::Result<SimNetwork> {
    SimNetwork::new(&network_file(state))
}

/// What the tiny screen of the device shows: a picture, which is black while the screen is off.
pub fn display_file(state: &Path) -> PathBuf {
    state.join("sim-display.png")
}

/// A line for each time that the tiny screen was turned `on` or `off`.
pub fn display_log(state: &Path) -> PathBuf {
    state.join("sim-display.log")
}

/// Each line that somebody writes there is a press of the button on the device.
pub fn key_file(state: &Path) -> PathBuf {
    state.join("sim-key")
}

/// Each line that somebody writes there is a finger on the screen: `120 200` for a place, `up`, or `lost`.
pub fn touch_file(state: &Path) -> PathBuf {
    state.join("sim-touch")
}

/// Opens the simulated screen with colours, with this size.
pub fn color_display(state: &Path, width: u16, height: u16) -> io::Result<SimDisplay<Colors>> {
    let dark = Colors::new(width, height);
    SimDisplay::new(&display_file(state), &display_log(state), dark)
}

/// Opens the simulated touch screen.
pub fn touch(state: &Path) -> io::Result<SimTouch> {
    SimTouch::new(&touch_file(state))
}

/// Opens the simulated tiny screen, with this size.
pub fn display(state: &Path, width: u16, height: u16) -> io::Result<SimDisplay<Mono>> {
    let dark = Mono::new(width, height);
    SimDisplay::new(&display_file(state), &display_log(state), dark)
}

/// Opens the simulated button on the device.
pub fn key(state: &Path) -> io::Result<SimKey> {
    SimKey::new(&key_file(state))
}
