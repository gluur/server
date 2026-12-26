//! All boards that this program knows. What a board can do comes from its own crate; here it is told to the rest of the program, and
//! nothing else in it names a board, except the tests of one piece of hardware. How to add one: `notes/boards.md`.

use std::io;
use std::os::fd::OwnedFd;
use std::path::PathBuf;

use gluur_core::board::{
    InputSink, Network, OpenPacketCrypto, PowerButtons, VideoSource, VirtualDrive,
};

use crate::Options;

/// A chip that protects video packets.
pub struct Crypto {
    /// Called once, with rights that go away later, for so many viewers.
    pub prepare: fn(usize) -> io::Result<()>,
    pub open: OpenPacketCrypto,
    /// The requests to its driver, for the filter of the web role.
    pub requests: &'static [u32],
}

/// The parts that a simulated board has instead of the ones of Linux.
pub struct Simulated {
    pub input: Box<dyn InputSink>,
    pub buttons: Box<dyn PowerButtons>,
}

/// What the starting process and the roles need to know about a board.
pub trait Board: Sync {
    /// Brings up the video input and the encoder. This has all rights, and what is opened here stays open.
    fn video(&self, options: &Options) -> io::Result<Box<dyn VideoSource>>;

    /// The requests to drivers that [`Self::video`] makes later, for the filter of the video role.
    fn video_requests(&self) -> &'static [u32] {
        &[]
    }

    /// Another process that uses the video hardware, if two at once are a danger.
    fn video_user(&self) -> Option<String> {
        None
    }

    /// A file that a driver reads in the name of the video role after that one gave up its rights.
    fn firmware(&self) -> Option<&'static str> {
        None
    }

    fn crypto(&self) -> Option<Crypto> {
        None
    }

    /// The requests that [`PowerButtons`] makes after they were opened, for the filter of the input role.
    fn button_requests(&self) -> &'static [u32] {
        &[]
    }

    /// The owner says where the buttons are connected. Then only one process can open them: the starting process does, and gives a copy
    /// to the input role, for [`Self::shared_buttons`].
    fn has_free_pins(&self) -> bool {
        false
    }

    fn shared_buttons(&self, _lines: OwnedFd, _options: &Options) -> Option<Box<dyn PowerButtons>> {
        None
    }

    /// Opens the lines to the power and reset buttons, and lets go of both.
    fn buttons(&self, _options: &Options) -> io::Result<Box<dyn PowerButtons>> {
        Err(io::Error::other("this board has no known buttons"))
    }

    /// Whether everything is simulated: no USB port, no network and no hardware is touched.
    fn is_simulated(&self) -> bool {
        false
    }
}

/// `None`: there is no such board.
pub fn find(name: &str) -> Option<&'static dyn Board> {
    match name {
        "sim" => Some(&Sim),
        "nanokvm-cube" | "nanokvm-pcie" => Some(&Sg2002),
        "raspberry-pi" => Some(&RaspberryPi),
        _ => None,
    }
}

// ---- The simulated computer ----

struct Sim;

fn sim_folder(options: &Options) -> PathBuf {
    options.state.join("sim")
}

impl Board for Sim {
    fn video(&self, options: &Options) -> io::Result<Box<dyn VideoSource>> {
        Ok(Box::new(board_sim::video(
            &sim_folder(options),
            options.rate,
        )?))
    }

    fn is_simulated(&self) -> bool {
        true
    }
}

pub fn simulated_input(options: &Options) -> io::Result<Simulated> {
    let sim = sim_folder(options);
    let mut buttons = board_sim::power(&sim)?;
    let pins = &options.pins;
    if !pins.is_empty() {
        buttons = buttons.only(
            pins.power.is_some(),
            pins.reset.is_some(),
            pins.light.is_some(),
        );
    }
    Ok(Simulated {
        input: Box::new(board_sim::input(&sim)?),
        buttons: Box::new(buttons),
    })
}

pub fn simulated_drive(options: &Options) -> io::Result<Box<dyn VirtualDrive>> {
    Ok(Box::new(board_sim::drive(&sim_folder(options))?))
}

pub fn simulated_network(options: &Options) -> io::Result<Box<dyn Network>> {
    Ok(Box::new(board_sim::network(&sim_folder(options))?))
}

// ---- Boards with the SG2002 ----

struct Sg2002;

impl Board for Sg2002 {
    fn video(&self, options: &Options) -> io::Result<Box<dyn VideoSource>> {
        let receiver = board_sg2002::board(&options.board)
            .ok_or_else(|| io::Error::other("its wiring is not known"))?;
        Ok(Box::new(board_sg2002::video(board_sg2002::Settings {
            trial: options.trial.map_or(board_sg2002::Trial::NONE, |t| t.board),
            receiver,
            fps: options.rate.fps,
            kbps: options.rate.kbps,
            group: options.rate.group,
        })?))
    }

    fn video_requests(&self) -> &'static [u32] {
        &board_sg2002::VIDEO_REQUESTS
    }

    fn video_user(&self) -> Option<String> {
        board_sg2002::video_user()
    }

    fn firmware(&self) -> Option<&'static str> {
        Some(board_sg2002::FIRMWARE)
    }

    fn crypto(&self) -> Option<Crypto> {
        Some(Crypto {
            prepare: board_sg2002::prepare_packet_crypto,
            open: board_sg2002::packet_crypto,
            requests: &board_sg2002::PACKET_REQUESTS,
        })
    }

    fn buttons(&self, options: &Options) -> io::Result<Box<dyn PowerButtons>> {
        let places = match &options.buttons_at {
            Some(f) => board_sg2002::Places {
                lines: f.clone(),
                kind: f.join("hw"),
            },
            None => board_sg2002::Places::default(),
        };
        Ok(Box::new(board_sg2002::Buttons::open(
            &places,
            &options.board,
        )?))
    }
}

// ---- The Raspberry Pi, with a HAT for HDMI or a capture stick ----

struct RaspberryPi;

/// The labels are of the models up to 3, 4 and 5. GPIO 0 and 1 are for the memory of a HAT. The levels are those of the data
/// sheet of the BCM2711, "GPIO Pins", column "Pull".
const HEADER: board_gpio::Header = board_gpio::Header {
    chips: &["pinctrl-bcm2835", "pinctrl-bcm2711", "pinctrl-rp1"],
    pins: 2..=27,
    high_at_rest: 0..=8,
};

impl Board for RaspberryPi {
    fn video(&self, options: &Options) -> io::Result<Box<dyn VideoSource>> {
        board_v4l2::open(board_v4l2::Settings {
            device: options.video_input.clone(),
            software: options.software_encoder,
            rate: options.rate,
        })
    }

    fn video_requests(&self) -> &'static [u32] {
        &board_v4l2::REQUESTS
    }

    fn button_requests(&self) -> &'static [u32] {
        &board_gpio::REQUESTS
    }

    fn has_free_pins(&self) -> bool {
        true
    }

    fn shared_buttons(&self, lines: OwnedFd, options: &Options) -> Option<Box<dyn PowerButtons>> {
        Some(Box::new(board_gpio::Buttons::from_fd(lines, &options.pins)))
    }

    fn buttons(&self, options: &Options) -> io::Result<Box<dyn PowerButtons>> {
        if options.pins.is_empty() {
            return Err(io::Error::other(
                "nobody said where they are connected, see --power-button",
            ));
        }
        let chip = options.gpio_chip.as_deref();
        let buttons = board_gpio::Buttons::open(&options.pins, &HEADER, chip)?;
        Ok(Box::new(buttons))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_board_is_complete() {
        for name in ["nanokvm-cube", "nanokvm-pcie"] {
            let b = find(name).unwrap();
            assert!(
                !b.is_simulated() && !b.video_requests().is_empty(),
                "{name}"
            );
            assert!(b.crypto().is_some_and(|c| !c.requests.is_empty()), "{name}");
        }
        let pi = find("raspberry-pi").unwrap();
        assert!(!pi.is_simulated() && !pi.video_requests().is_empty());
        assert!(pi.firmware().is_none() && pi.crypto().is_none());
        assert!(find("sim").unwrap().is_simulated());
        assert!(find("nanokvm").is_none() && find("").is_none());
    }
}
