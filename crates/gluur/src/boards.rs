//! All boards that this program knows. What a board can do comes from its own crate; here it is told to the rest of the program, and
//! nothing else in it names a board, except the tests of one piece of hardware. How to add one: `notes/boards.md`.

use std::io;
use std::os::fd::OwnedFd;
use std::path::PathBuf;

use gluur_core::board::{
    DeviceButton, InputSink, Network, OpenPacketCrypto, PowerButtons, PowerSupply, TouchPanel,
    TwoSystems, VideoSource, VirtualDrive,
};

use gluur_update::systems::Systems;
use tiny_screen::{Controller, Framebuffer, I2c, Paged, Panel, Turn};

use crate::Options;
use crate::screen::{AnyDisplay, Glass, Tiny, Wanted, Wiring};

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
    /// `None`: the board has no power control.
    pub buttons: Option<Box<dyn PowerButtons>>,
    pub supply: Option<Box<dyn PowerSupply>>,
}

/// A screen with colours that is open.
pub struct OpenGlass {
    pub display: AnyDisplay,
    /// Of the glass itself, whichever way the picture is turned.
    pub glass: (u16, u16),
    pub turn: Turn,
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

    /// Whether this board can have power control. If not, nobody looks for buttons, and the page, the permissions and programs do not know it.
    /// A board on which the owner may still connect them has it.
    fn has_power(&self) -> bool {
        true
    }

    /// The requests that [`PowerButtons`] makes after they were opened, for the filter of the input role.
    fn button_requests(&self) -> &'static [u32] {
        &[]
    }

    /// The owner says to which pins the buttons are connected.
    fn has_free_pins(&self) -> bool {
        false
    }

    /// Only one process can open the buttons: the starting process does, and gives a copy to the input role, for
    /// [`Self::shared_buttons`].
    fn shares_buttons(&self) -> bool {
        self.has_free_pins() || self.pins().is_some()
    }

    /// The buttons and the light are always at these pins, so the owner does not say where.
    fn pins(&self) -> Option<board_gpio::Pins> {
        None
    }

    /// Called once by the starting process, before the roles run. What it returns is kept until the end.
    fn start(&self, _options: &Options) -> Option<board_gpio::Held> {
        None
    }

    /// What the owner must do so that the USB port can be a device, if that is not always so.
    fn usb_help(&self) -> &'static str {
        ""
    }

    fn shared_buttons(&self, _lines: OwnedFd, _options: &Options) -> Option<Box<dyn PowerButtons>> {
        None
    }

    /// Whether a board can be in the supply of the computer, and nothing else uses its line.
    fn has_supply(&self, _options: &Options) -> bool {
        false
    }

    /// The line to it. The starting process opens it and gives a copy to the input role instead of the lines of the buttons. Nothing is sent
    /// before the board was heard.
    fn supply_line(&self, _options: &Options) -> io::Result<OwnedFd> {
        Err(io::Error::other("nothing can be in the supply"))
    }

    /// Made from [`Self::supply_line`].
    fn supply(&self, _line: OwnedFd) -> Option<Box<dyn PowerSupply>> {
        None
    }

    /// Opens the lines to the power and reset buttons, and lets go of both.
    fn buttons(&self, _options: &Options) -> io::Result<Box<dyn PowerButtons>> {
        Err(io::Error::other("this board has no known buttons"))
    }

    /// The tiny screen on the device, with what the owner says about it. `Ok(None)`: there is none. An error is for the owner.
    fn screen(&self, _name: &str, wanted: &Wanted) -> Result<Option<Wiring>, String> {
        no_screen(wanted)
    }

    /// Opens it, and sends nothing yet.
    fn display(&self, wiring: &Tiny, _options: &Options) -> io::Result<AnyDisplay> {
        let to = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", wiring.bus.display()));
        let i2c = I2c::open(&wiring.bus, wiring.address).map_err(to)?;
        Ok(AnyDisplay::Tiny(Box::new(Paged::new(i2c, wiring.panel)?)))
    }

    /// Opens a screen with colours, and shows nothing yet.
    fn glass(&self, _glass: &Glass, _options: &Options) -> io::Result<OpenGlass> {
        Err(io::Error::other("this board has no screen with colours"))
    }

    /// The fingers on that screen. They reach the attached computer only if an administrator allows it.
    fn touch(&self, _options: &Options) -> io::Result<Box<dyn TouchPanel>> {
        board_gpio::open_touch()
    }

    /// The button that wakes the tiny screen. It never does anything with the attached computer.
    fn device_button(
        &self,
        at: &board_gpio::ButtonAt,
        options: &Options,
    ) -> io::Result<Box<dyn DeviceButton>> {
        at.open(&HEADER, options.gpio_chip.as_deref())
    }

    /// The two systems on the card, of which one runs. `None`: only the server can be updated.
    fn systems(&self, _options: &Options) -> Option<io::Result<Box<dyn TwoSystems>>> {
        None
    }

    /// Whether everything is simulated: no USB port, no network and no hardware is touched.
    fn is_simulated(&self) -> bool {
        false
    }
}

/// `None`: there is no such board.
pub fn find(name: &str) -> Option<&'static dyn Board> {
    match name {
        "sim" => Some(&Sim::Whole),
        "sim-lite" => Some(&Sim::Bare),
        "sim-touch" => Some(&Sim::Touch),
        "nanokvm-cube" | "nanokvm-pcie" => Some(&Sg2002 { bare: false }),
        "nanokvm-lite" => Some(&Sg2002 { bare: true }),
        "raspberry-pi" => Some(&RaspberryPi),
        "jetkvm" | "picokvm" => Some(&JetKvm),
        "comet-poe" => Some(&Comet),
        "pikvm-v3" => Some(&PIKVM_V3),
        "pikvm-v4-mini" => Some(&PIKVM_V4_MINI),
        "pikvm-v4-plus" => Some(&PIKVM_V4_PLUS),
        _ => None,
    }
}

/// The two systems, if this device has them and there is a folder for updates. An error: it has them, but they cannot be used.
pub fn systems(options: &Options) -> Option<io::Result<Systems>> {
    let folder = options.versions.as_deref()?;
    match options.hardware().systems(options)? {
        Ok(s) => Some(Ok(Systems::new(s, folder))),
        Err(e) => {
            gluur_core::log!("start: the systems on the card cannot be used: {e}");
            Some(Err(e))
        }
    }
}

// ---- The simulated computer ----

#[derive(PartialEq)]
enum Sim {
    Whole,
    /// Without power control and display, as the NanoKVM Lite.
    Bare,
    /// With a touch screen with colours, as the JetKVM.
    Touch,
}

fn sim_folder(options: &Options) -> PathBuf {
    options.state.join("sim")
}

impl Board for Sim {
    fn video(&self, options: &Options) -> io::Result<Box<dyn VideoSource>> {
        Ok(Box::new(board_sim::video(
            &sim_folder(options),
            options.rate,
            options.size,
        )?))
    }

    fn is_simulated(&self) -> bool {
        true
    }

    fn has_power(&self) -> bool {
        *self != Sim::Bare
    }

    fn systems(&self, options: &Options) -> Option<io::Result<Box<dyn TwoSystems>>> {
        let card = options.systems.as_deref()?;
        let open = board_sim::systems::SimSystems::open(card);
        Some(open.map(|s| -> Box<dyn TwoSystems> { Box::new(s) }))
    }

    fn screen(&self, _name: &str, wanted: &Wanted) -> Result<Option<Wiring>, String> {
        if *self == Sim::Bare {
            return no_screen(wanted);
        }
        if wanted.on == Some(false) {
            return Ok(None);
        }
        if *self == Sim::Touch {
            return Ok(Some(Wiring::Colors(Glass {
                upside_down: wanted.upside_down == Some(true),
                size: wanted.size.unwrap_or((280, 240)),
            })));
        }
        let (width, height) = wanted.size.unwrap_or((128, 64));
        Ok(Some(Wiring::Tiny(Tiny {
            panel: panel(Controller::Ssd1306, width, height)?,
            bus: "the simulator".into(),
            address: 0,
            button: Some(board_gpio::ButtonAt::Key {
                device: "sim".into(),
                code: 0,
            }),
        })))
    }

    fn display(&self, wiring: &Tiny, options: &Options) -> io::Result<AnyDisplay> {
        let p = &wiring.panel;
        let sim = sim_folder(options);
        let display = board_sim::display(&sim, p.width, p.height)?;
        Ok(AnyDisplay::Tiny(Box::new(display)))
    }

    fn glass(&self, glass: &Glass, options: &Options) -> io::Result<OpenGlass> {
        let (w, h) = glass.size;
        let display = board_sim::color_display(&sim_folder(options), w, h)?;
        Ok(OpenGlass {
            display: AnyDisplay::Colors(Box::new(display)),
            glass: glass.size,
            turn: Turn::No,
        })
    }

    fn touch(&self, options: &Options) -> io::Result<Box<dyn TouchPanel>> {
        Ok(Box::new(board_sim::touch(&sim_folder(options))?))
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
    let input = Box::new(board_sim::input(&sim)?);
    if !options.hardware().has_power() {
        return Ok(Simulated {
            input,
            buttons: None,
            supply: None,
        });
    }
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
        input,
        buttons: Some(Box::new(buttons)),
        supply: Some(Box::new(board_sim::supply(&sim)?)),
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

/// The panel as it is normally in this device, or turned round if the owner wants that. If the glass uses only a part of the lines, the
/// other end of the memory is at the top then.
fn turned(panel: Panel, wanted: &Wanted) -> Result<Panel, String> {
    let turn = wanted.upside_down == Some(true);
    let pages = panel.first_pages();
    let normally = match turn {
        true => pages.end() - panel.first_page,
        false => panel.first_page,
    };
    let first_page = wanted.first_page.unwrap_or(normally);
    if !pages.contains(&first_page) {
        return Err(match pages.end() {
            0 => "--screen-first-page can only be 0 for this display".into(),
            last => format!("--screen-first-page must be from 0 to {last} for this display"),
        });
    }
    Ok(Panel {
        first_page,
        upside_down: panel.upside_down != turn,
        ..panel
    })
}

// ---- Boards with the SG2002 ----

struct Sg2002 {
    /// The hardware of the Cube without power control and display. The device cannot say that itself, so the image does.
    bare: bool,
}

/// Our images have the same places on every board, on a card or an eMMC.
fn our_systems(options: &Options) -> Option<io::Result<Box<dyn TwoSystems>>> {
    let systems = board_sg2002::systems(&options.card)?;
    Some(systems.map(|s| -> Box<dyn TwoSystems> { Box::new(s) }))
}

const NO_DISPLAY: &str = "this board has no display";

/// The answer of a board that has none.
fn no_screen(wanted: &Wanted) -> Result<Option<Wiring>, String> {
    let nothing = Wanted {
        on: None,
        ..wanted.clone()
    };
    if wanted.on == Some(true) || nothing != Wanted::default() {
        return Err(NO_DISPLAY.into());
    }
    Ok(None)
}

impl Board for Sg2002 {
    fn video(&self, options: &Options) -> io::Result<Box<dyn VideoSource>> {
        let receiver = board_sg2002::board(&options.board)
            .ok_or_else(|| io::Error::other("its wiring is not known"))?;
        Ok(Box::new(board_sg2002::video(board_sg2002::Settings {
            start: options.size,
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

    fn has_power(&self) -> bool {
        !self.bare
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
        if self.bare {
            return no_screen(wanted);
        }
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
        let mut panel = panel(Controller::Ssd1306, width, height)?;
        // The Cube was seen on 2026-12-29: upright as it is, with the pages from 0.
        if name == "nanokvm-pcie" {
            // Seen on the card on 2026-12-27: this way the picture is upright, and the pages 0 to 3 are visible. The other way it is upside
            // down, and they are 4 to 7.
            (panel.upside_down, panel.first_page) = (true, 0);
        }
        Ok(Some(Wiring::Tiny(Tiny {
            panel: turned(panel, wanted)?,
            bus: "/dev/i2c-5".into(),
            address,
            button: Some(board_gpio::ButtonAt::Key {
                device: "gpio-keys".into(),
                code: 431,
            }),
        })))
    }

    fn systems(&self, options: &Options) -> Option<io::Result<Box<dyn TwoSystems>>> {
        our_systems(options)
    }

    fn buttons(&self, options: &Options) -> io::Result<Box<dyn PowerButtons>> {
        let places = match &options.buttons_at {
            Some(f) => board_sg2002::Places {
                chips: f.clone(),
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
            encoder: None,
            fast: false,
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

    /// Only a hint. No line is touched before the owner has chosen the board.
    fn start(&self, options: &Options) -> Option<board_gpio::Held> {
        if model(options).is_ok_and(|m| m.starts_with(COMPUTE_MODULE)) {
            gluur_core::log!(
                "start: this is a {COMPUTE_MODULE}. If it is in a PiKVM V4, use --board pikvm-v4-mini or pikvm-v4-plus"
            );
        }
        None
    }

    fn usb_help(&self) -> &'static str {
        USB_HELP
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
        Ok(Some(Wiring::Tiny(Tiny {
            panel: turned(panel(controller, width, height)?, wanted)?,
            // Pins 3 and 5 of the header.
            bus: wanted.bus.clone().unwrap_or_else(|| "/dev/i2c-1".into()),
            address: wanted.address.unwrap_or(0x3c),
            button: wanted.button.clone(),
        })))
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

// ---- The JetKVM, with an open kernel ----

/// Also for the PicoKVM of Luckfox, which has the same parts.
struct JetKvm;

impl Board for JetKvm {
    fn systems(&self, options: &Options) -> Option<io::Result<Box<dyn TwoSystems>>> {
        our_systems(options)
    }

    fn screen(&self, _name: &str, wanted: &Wanted) -> Result<Option<Wiring>, String> {
        let changed = Wanted {
            on: None,
            upside_down: None,
            ..wanted.clone()
        };
        if changed != Wanted::default() {
            let text = "the display of this board is known, so it needs only --screen on or off and --screen-upside-down";
            return Err(text.into());
        }
        if wanted.on == Some(false) {
            return Ok(None);
        }
        Ok(Some(Wiring::Colors(Glass {
            upside_down: wanted.upside_down == Some(true),
            size: (280, 240),
        })))
    }

    /// The two devices have another glass, and it is built in another way round. The kernel knows its size. Where the facts are from:
    /// `notes/screen.md`.
    fn glass(&self, glass: &Glass, _options: &Options) -> io::Result<OpenGlass> {
        let f = Framebuffer::open(
            std::path::Path::new("/dev/fb0"),
            std::path::Path::new("/sys/class/graphics/fb0"),
            std::path::Path::new("/sys/class/backlight/backlight"),
        )?;
        let size = f.glass();
        let turn = if size.0 == size.1 {
            Turn::Half
        } else {
            Turn::ThreeQuarters
        };
        let turn = if glass.upside_down {
            turn.upside_down()
        } else {
            turn
        };
        let f = f.turned(turn);
        if f.size().1 != 240 || f.size().0 < 240 {
            return Err(io::Error::other(format!(
                "nobody made pages for {}x{} pixels",
                f.size().0,
                f.size().1
            )));
        }
        Ok(OpenGlass {
            display: AnyDisplay::Colors(Box::new(f)),
            glass: size,
            turn,
        })
    }

    fn video(&self, options: &Options) -> io::Result<Box<dyn VideoSource>> {
        board_v4l2::open(board_v4l2::Settings {
            device: options.video_input.clone(),
            software: options.software_encoder,
            encoder: None,
            fast: true,
            rate: options.rate,
        })
    }

    fn video_requests(&self) -> &'static [u32] {
        RaspberryPi.video_requests()
    }

    fn shares_buttons(&self) -> bool {
        true
    }

    fn shared_buttons(&self, line: OwnedFd, _options: &Options) -> Option<Box<dyn PowerButtons>> {
        let buttons = board_jetkvm::atx::Buttons::from_fd(line);
        match buttons {
            Ok(b) => Some(Box::new(b)),
            Err(e) => {
                gluur_core::log!("input: no power buttons: {e}");
                None
            }
        }
    }

    /// The DC board says every second what it measures, so nobody has to say that it is there. With `--atx-board` the other one is.
    fn has_supply(&self, options: &Options) -> bool {
        options.board == "jetkvm" && !options.atx_board
    }

    fn supply_line(&self, options: &Options) -> io::Result<OwnedFd> {
        let line = options.serial_line.as_deref();
        board_jetkvm::dc::open(line.unwrap_or(std::path::Path::new(board_jetkvm::LINE)))
    }

    fn supply(&self, line: OwnedFd) -> Option<Box<dyn PowerSupply>> {
        Some(Box::new(board_jetkvm::dc::Supply::new(line)))
    }

    /// Something else can be at this connector, such as the console of the computer. So nothing is sent there before the owner says
    /// that it is the ATX board.
    fn buttons(&self, options: &Options) -> io::Result<Box<dyn PowerButtons>> {
        if !options.atx_board {
            let text = "nobody said that the ATX board is connected, see --atx-board";
            return Err(io::Error::other(text));
        }
        let line = options.serial_line.as_deref();
        let line = line.unwrap_or(std::path::Path::new(board_jetkvm::LINE));
        Ok(Box::new(board_jetkvm::atx::Buttons::open(line)?))
    }
}

// ---- The GL.iNet Comet PoE, with an open kernel ----

struct Comet;

impl Board for Comet {
    fn video(&self, options: &Options) -> io::Result<Box<dyn VideoSource>> {
        let encoder = if options.software_encoder {
            None
        } else {
            board_rockchip::open()
                .inspect(|_| gluur_core::log!("video: encoder of the RV1126B"))
                .inspect_err(|e| gluur_core::log!("video: {e}"))
                .ok()
        };
        board_v4l2::open(board_v4l2::Settings {
            device: options.video_input.clone(),
            software: options.software_encoder,
            encoder,
            fast: false,
            rate: options.rate,
        })
    }

    fn video_requests(&self) -> &'static [u32] {
        const FIRST: usize = board_v4l2::REQUESTS.len();
        const COUNT: usize = FIRST + board_rockchip::REQUESTS.len();
        const ALL: [u32; COUNT] = {
            let mut all = [0; COUNT];
            let mut i = 0;
            while i < COUNT {
                all[i] = if i < FIRST {
                    board_v4l2::REQUESTS[i]
                } else {
                    board_rockchip::REQUESTS[i - FIRST]
                };
                i += 1;
            }
            all
        };
        &ALL
    }

    fn shares_buttons(&self) -> bool {
        true
    }

    fn shared_buttons(&self, line: OwnedFd, _options: &Options) -> Option<Box<dyn PowerButtons>> {
        Some(Box::new(board_glinet::Buttons::from_fd(line)))
    }

    /// The extension has a number on USB, so nobody needs to say that it is there.
    fn buttons(&self, _options: &Options) -> io::Result<Box<dyn PowerButtons>> {
        Ok(Box::new(board_glinet::Buttons::open()?))
    }
}

const PI_4: &str = "Raspberry Pi 4";
const COMPUTE_MODULE: &str = "Raspberry Pi Compute Module 4";
const USB_HELP: &str = "the USB port is not ready to be a device. In /boot/firmware/config.txt there must be the line dtoverlay=dwc2,dr_mode=peripheral and no line otg_mode=1, and the module libcomposite must be loaded. Then restart the device";

/// What the device tree says about this computer.
fn model(options: &Options) -> io::Result<String> {
    let file = options.model_file.as_deref();
    let file = file.unwrap_or(std::path::Path::new("/proc/device-tree/model"));
    let text = std::fs::read(file)?;
    let text = String::from_utf8_lossy(&text);
    Ok(text.trim_end_matches(['\0', '\n']).to_owned())
}

// ---- PiKVM V3 and V4: a Raspberry Pi with parts that are always the same ----

/// The facts and where they are from: `notes/pikvm.md`.
struct PiKvm {
    /// How the model of the Raspberry Pi begins. On another one no line is touched.
    model: &'static str,
    light: u32,
    fixed: &'static [board_gpio::Fixed],
    height: u16,
    upside_down: bool,
    /// The line of a fan. The system controls it, and not this program.
    fan: Option<u32>,
}

const fn breaker(number: u32) -> board_gpio::Fixed {
    board_gpio::Fixed {
        name: "the USB connection to the computer",
        number,
        high: true,
    }
}

const V4_LINES: [board_gpio::Fixed; 2] = [
    breaker(22),
    board_gpio::Fixed {
        // The configuration of PiKVM has it, and does not say what it is.
        name: "the line that is always low",
        number: 6,
        high: false,
    },
];

static PIKVM_V3: PiKvm = PiKvm {
    model: PI_4,
    light: 24,
    fixed: &[breaker(5)],
    height: 32,
    upside_down: false,
    fan: Some(12),
};

const V4: PiKvm = PiKvm {
    model: COMPUTE_MODULE,
    light: 4,
    fixed: &V4_LINES,
    height: 32,
    upside_down: false,
    fan: None,
};

static PIKVM_V4_MINI: PiKvm = V4;

static PIKVM_V4_PLUS: PiKvm = PiKvm {
    height: 64,
    upside_down: true,
    fan: Some(13),
    ..V4
};

impl PiKvm {
    /// Another model has other things on the same lines.
    fn check(&self, options: &Options) -> io::Result<()> {
        let is = model(options).map_err(|e| {
            let text = format!("it is not known which Raspberry Pi this is: {e}");
            io::Error::new(e.kind(), text)
        })?;
        if is.starts_with(self.model) {
            return Ok(());
        }
        let text = format!(
            "{} is for a {}, and this is \"{is}\"",
            options.board, self.model
        );
        Err(io::Error::other(text))
    }

    fn fan(&self, chip: Option<&str>) {
        let Some(fan) = self.fan else { return };
        if matches!(board_gpio::is_driven(&HEADER, chip, fan), Ok(false)) {
            gluur_core::log!(
                "start: nothing controls the fan, and it may stand still. Put the line gpio={fan}=op,dh into /boot/firmware/config.txt for full speed, and restart the device"
            );
        }
    }
}

impl Board for PiKvm {
    fn video(&self, options: &Options) -> io::Result<Box<dyn VideoSource>> {
        RaspberryPi.video(options)
    }

    fn video_requests(&self) -> &'static [u32] {
        RaspberryPi.video_requests()
    }

    fn button_requests(&self) -> &'static [u32] {
        RaspberryPi.button_requests()
    }

    fn pins(&self) -> Option<board_gpio::Pins> {
        let pin = |number| Some(board_gpio::Pin { number, low: false });
        Some(board_gpio::Pins {
            power: pin(23),
            reset: pin(27),
            light: pin(self.light),
        })
    }

    fn start(&self, options: &Options) -> Option<board_gpio::Held> {
        let chip = options.gpio_chip.as_deref();
        let held = self.check(options).and_then(|()| {
            self.fan(chip);
            board_gpio::hold(&HEADER, chip, self.fixed)
        });
        held.map_err(|e| {
            gluur_core::log!("start: the USB port may not be connected to the computer: {e}");
        })
        .ok()
    }

    fn usb_help(&self) -> &'static str {
        USB_HELP
    }

    fn shared_buttons(&self, lines: OwnedFd, options: &Options) -> Option<Box<dyn PowerButtons>> {
        RaspberryPi.shared_buttons(lines, options)
    }

    fn buttons(&self, options: &Options) -> io::Result<Box<dyn PowerButtons>> {
        self.check(options)?;
        RaspberryPi.buttons(options)
    }

    fn screen(&self, _name: &str, wanted: &Wanted) -> Result<Option<Wiring>, String> {
        let changed = Wanted {
            on: None,
            first_page: None,
            upside_down: None,
            ..wanted.clone()
        };
        if changed != Wanted::default() {
            let text = "the display of this board is known, so it needs only --screen on or off, --screen-first-page and --screen-upside-down";
            return Err(text.into());
        }
        if wanted.on == Some(false) {
            return Ok(None);
        }
        Ok(Some(Wiring::Tiny(Tiny {
            panel: turned(
                Panel {
                    upside_down: self.upside_down,
                    ..panel(Controller::Ssd1306, 128, self.height)?
                },
                wanted,
            )?,
            bus: "/dev/i2c-1".into(),
            address: 0x3c,
            // None is described.
            button: None,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_board_is_complete() {
        for name in ["nanokvm-cube", "nanokvm-pcie", "nanokvm-lite"] {
            let b = find(name).unwrap();
            let lite = name == "nanokvm-lite";
            assert_eq!((b.has_power(), b.shares_buttons()), (!lite, false));
            // The same wiring of the video as the Cube.
            assert!(board_sg2002::board(name).is_some());
            assert!(
                !b.is_simulated() && !b.video_requests().is_empty(),
                "{name}"
            );
            assert!(b.crypto().is_some_and(|c| !c.requests.is_empty()), "{name}");
        }
        let none = Wanted::default();
        let at = |name: &str, w: &Wanted| {
            let screen = find(name).unwrap().screen(name, w)?;
            Ok::<_, String>(screen.map(|s| match s {
                Wiring::Tiny(t) => t,
                Wiring::Colors(_) => panic!("{name} has colours"),
            }))
        };
        for name in ["jetkvm", "sim-touch"] {
            let screen = |w: &Wanted| find(name).unwrap().screen(name, w);
            for turned in [None, Some(false), Some(true)] {
                let w = Wanted {
                    upside_down: turned,
                    ..none.clone()
                };
                let size = (280, 240);
                let upside_down = turned == Some(true);
                assert_eq!(
                    screen(&w),
                    Ok(Some(Wiring::Colors(Glass { upside_down, size })))
                );
            }
            let off = Wanted {
                on: Some(false),
                ..none.clone()
            };
            assert_eq!(screen(&off), Ok(None));
        }
        let page = Wanted {
            first_page: Some(0),
            ..none.clone()
        };
        assert!(find("jetkvm").unwrap().screen("jetkvm", &page).is_err());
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
            // The owner saw both on the PCIe card.
            let card = name == "nanokvm-pcie";
            for (turn, page, is) in [
                (None, None, Some((card, 0))),
                (Some(false), None, Some((card, 0))),
                (Some(true), None, Some((!card, if card { 4 } else { 0 }))),
                (Some(true), Some(0), Some((!card, 0))),
                (None, Some(4), card.then_some((true, 4))),
                (None, Some(5), None),
                (None, Some(8), None),
            ] {
                let w = Wanted {
                    upside_down: turn,
                    first_page: page,
                    ..none.clone()
                };
                let w = at(name, &w).ok().flatten();
                let w = w.map(|w| (w.panel.upside_down, w.panel.first_page));
                assert_eq!(w, is, "{name} {turn:?} {page:?}");
            }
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
        for name in ["nanokvm-lite", "sim-lite"] {
            assert!(!find(name).unwrap().has_power());
            assert_eq!(at(name, &none), Ok(None));
            for on in [Some(true), None] {
                let first_page = on.is_none().then_some(0);
                let some = Wanted {
                    on,
                    first_page,
                    ..none.clone()
                };
                assert!(at(name, &some).is_err());
            }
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
        for (name, light, held, height, fan) in [
            ("pikvm-v3", 24, vec![(5, true)], 32, Some(12)),
            ("pikvm-v4-mini", 4, vec![(22, true), (6, false)], 32, None),
            (
                "pikvm-v4-plus",
                4,
                vec![(22, true), (6, false)],
                64,
                Some(13),
            ),
        ] {
            let b = find(name).unwrap();
            let pins = b.pins().unwrap();
            let pin = |p: Option<board_gpio::Pin>| p.map(|p| (p.number, p.low));
            assert_eq!(pin(pins.power), Some((23, false)));
            assert_eq!(pin(pins.reset), Some((27, false)));
            assert_eq!(pin(pins.light), Some((light, false)));
            let w = at(name, &none).unwrap().unwrap();
            assert_eq!(
                (w.address, w.panel.width, w.panel.height),
                (0x3c, 128, height)
            );
            assert_eq!(w.panel.upside_down, height == 64);
            let own = match name {
                "pikvm-v3" => &PIKVM_V3,
                "pikvm-v4-mini" => &PIKVM_V4_MINI,
                _ => &PIKVM_V4_PLUS,
            };
            let fixed: Vec<_> = own.fixed.iter().map(|f| (f.number, f.high)).collect();
            assert_eq!((fixed, own.fan), (held, fan));
            // No line has two uses.
            assert!(own.fixed.iter().all(|f| !pins.uses(f.number)));
            assert!(!fan.is_some_and(|f| pins.uses(f)));
        }
        assert!(find("sim").unwrap().is_simulated());
        assert!(find("nanokvm").is_none() && find("").is_none());
    }
}
