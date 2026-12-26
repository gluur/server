//! All boards that this program knows. What a board can do comes from its own crate; here it is told to the rest of the program, and
//! nothing else in it names a board, except the tests of one piece of hardware. How to add one: `notes/boards.md`.

use std::io;
use std::os::fd::OwnedFd;
use std::path::PathBuf;

use gluur_core::board::{
    DeviceButton, InputSink, Network, OpenPacketCrypto, PowerButtons, VideoSource, VirtualDrive,
};

use tiny_screen::{Controller, I2c, Paged, Panel};

use crate::Options;
use crate::screen::{AnyDisplay, Wanted, Wiring};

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

    /// The tiny screen on the device, with what the owner says about it. `Ok(None)`: there is none. An error is for the owner.
    fn screen(&self, _name: &str, wanted: &Wanted) -> Result<Option<Wiring>, String> {
        let nothing = Wanted {
            on: None,
            ..wanted.clone()
        };
        if wanted.on == Some(true) || nothing != Wanted::default() {
            return Err("this board has no display".into());
        }
        Ok(None)
    }

    /// Opens it, and sends nothing yet.
    fn display(&self, wiring: &Wiring, _options: &Options) -> io::Result<AnyDisplay> {
        let to = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", wiring.bus.display()));
        let i2c = I2c::open(&wiring.bus, wiring.address).map_err(to)?;
        Ok(Box::new(Paged::new(i2c, wiring.panel)?))
    }

    /// The button that wakes the tiny screen. It never does anything with the attached computer.
    fn device_button(
        &self,
        at: &board_gpio::ButtonAt,
        options: &Options,
    ) -> io::Result<Box<dyn DeviceButton>> {
        at.open(&HEADER, options.gpio_chip.as_deref())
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

    fn screen(&self, _name: &str, wanted: &Wanted) -> Result<Option<Wiring>, String> {
        if wanted.on == Some(false) {
            return Ok(None);
        }
        let (width, height) = wanted.size.unwrap_or((128, 64));
        Ok(Some(Wiring {
            panel: panel(Controller::Ssd1306, width, height)?,
            bus: "the simulator".into(),
            address: 0,
            button: Some(board_gpio::ButtonAt::Key {
                device: "sim".into(),
                code: 0,
            }),
        }))
    }

    fn display(&self, wiring: &Wiring, options: &Options) -> io::Result<AnyDisplay> {
        let p = &wiring.panel;
        let sim = sim_folder(options);
        Ok(Box::new(board_sim::display(&sim, p.width, p.height)?))
    }

    fn device_button(
        &self,
        _at: &board_gpio::ButtonAt,
        options: &Options,
    ) -> io::Result<Box<dyn DeviceButton>> {
        Ok(Box::new(board_sim::key(&sim_folder(options))?))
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

fn panel(controller: Controller, width: u16, height: u16) -> Result<Panel, String> {
    let panel = Panel::new(controller, width, height);
    panel.ok_or_else(|| format!("no {controller:?} display with {width}x{height} pixels is known"))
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

    /// s10-display-and-key.md, 2 to 4. The bus and the address are never options here: the HDMI receiver and other parts of the board are
    /// on such buses too.
    fn screen(&self, name: &str, wanted: &Wanted) -> Result<Option<Wiring>, String> {
        let fixed = wanted.controller.is_some() || wanted.size.is_some();
        if fixed || wanted.bus.is_some() || wanted.address.is_some() || wanted.button.is_some() {
            let text = "the display of this board is known, so it needs only --screen on or off, --screen-first-page and --screen-upside-down";
            return Err(text.into());
        }
        if wanted.on == Some(false) {
            return Ok(None);
        }
        let ((width, height), address) = match name {
            "nanokvm-pcie" => ((64, 32), 0x3c),
            _ => ((128, 64), 0x3d),
        };
        Ok(Some(Wiring {
            panel: Panel {
                // On the PCIe card nobody has seen yet whether 0 or 8 is right.
                first_page: wanted.first_page.unwrap_or(0),
                upside_down: wanted.upside_down.unwrap_or(false),
                ..panel(Controller::Ssd1306, width, height)?
            },
            bus: "/dev/i2c-5".into(),
            address,
            button: Some(board_gpio::ButtonAt::Key {
                device: "gpio-keys".into(),
                code: 431,
            }),
        }))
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

    /// Off, unless the owner says which display is connected.
    fn screen(&self, _name: &str, wanted: &Wanted) -> Result<Option<Wiring>, String> {
        let Some(controller) = wanted.controller else {
            let rest = Wanted {
                on: None,
                ..wanted.clone()
            };
            if wanted.on == Some(true) || rest != Wanted::default() {
                return Err("--screen must say which display it is: ssd1306 or sh1106".into());
            }
            return Ok(None);
        };
        let (width, height) = wanted.size.unwrap_or((128, 64));
        Ok(Some(Wiring {
            panel: Panel {
                first_page: wanted.first_page.unwrap_or(0),
                upside_down: wanted.upside_down.unwrap_or(false),
                ..panel(controller, width, height)?
            },
            // Pins 3 and 5 of the header.
            bus: wanted.bus.clone().unwrap_or_else(|| "/dev/i2c-1".into()),
            address: wanted.address.unwrap_or(0x3c),
            button: wanted.button.clone(),
        }))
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
        let none = Wanted::default();
        let at = |name: &str, w: &Wanted| find(name).unwrap().screen(name, w);
        for (name, address, size) in [
            ("nanokvm-cube", 0x3d, (128, 64)),
            ("nanokvm-pcie", 0x3c, (64, 32)),
        ] {
            let w = at(name, &none).unwrap().unwrap();
            assert_eq!(
                (w.address, (w.panel.width, w.panel.height)),
                (address, size)
            );
            assert_eq!(w.bus, PathBuf::from("/dev/i2c-5"));
            assert_eq!((w.panel.lines, w.panel.alternative), (64, true));
            let bus = Wanted {
                bus: Some("/dev/i2c-4".into()),
                ..none.clone()
            };
            assert!(at(name, &bus).is_err());
            let off = Wanted {
                on: Some(false),
                ..none.clone()
            };
            assert_eq!(at(name, &off), Ok(None));
        }
        assert_eq!(at("raspberry-pi", &none), Ok(None));
        let on = Wanted {
            on: Some(true),
            ..none.clone()
        };
        assert!(at("raspberry-pi", &on).is_err());
        let sh = Wanted {
            controller: Some(Controller::Sh1106),
            ..on
        };
        let w = at("raspberry-pi", &sh).unwrap().unwrap();
        assert_eq!((w.address, w.panel.first_column, w.button), (0x3c, 2, None));
        let pi = find("raspberry-pi").unwrap();
        assert!(!pi.is_simulated() && !pi.video_requests().is_empty());
        assert!(pi.firmware().is_none() && pi.crypto().is_none());
        assert!(find("sim").unwrap().is_simulated());
        assert!(find("nanokvm").is_none() && find("").is_none());
    }
}
