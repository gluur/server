//! The Gluur server. One program that starts itself again in several roles, each with only the rights it needs.

/// Like `println!`, and also for the record of the steps.
macro_rules! say {
    ($($text:tt)*) => { crate::say(format!($($text)*)) };
}

mod boards;
mod fetch;
mod import;
mod launcher;
mod probe;
mod roles;
#[allow(unsafe_code)]
mod sandbox;
mod screen;
mod start;
mod system;
mod test_capture;
mod test_crypto;
mod test_video;
mod trial;
mod usb_speed;
mod vitals;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use gluur_core::sizes::Next;
use gluur_core::steps;
use gluur_core::video::{Quality, Rate};
use gluur_update::link::{self, Info};
use gluur_update::package::{KEYS, PublicKey};
use gluur_update::versions::TRIAL;

const HELP: &str = "\
Gluur: see and control a computer from a browser.

Usage: gluur run --board <name> --state <folder> [options]
       gluur import-config --from <folder> --state <folder> --system-out <folder> [--root-password off]
       gluur import-config --unreadable --state <folder>
       gluur hash-password
       gluur test-roles --board <name> --state <folder>
       gluur test-crypto new|reuse|together|confined --board <name> --state <folder>
       gluur test-bridge
       gluur test-capture orderly|killed|held-orderly|held-killed|encoder-killed|early|hasty --board <name> --state <folder>
       gluur test-video <seconds> --board <name> --state <folder> [options]
       gluur test-screen <seconds> --board <name> --state <folder> [options]

  --board   the hardware: nanokvm-pcie, nanokvm-cube, nanokvm-lite, raspberry-pi, pikvm-v3, pikvm-v4-mini, pikvm-v4-plus, jetkvm,
            picokvm, comet-poe, or `sim`, a simulated device that runs on any Linux PC
  --state   folder for the password, the certificate and the settings
  --listen  where to listen, for HTTPS; normally 127.0.0.1:8443. [::]:8443 is every address of the device, IPv6 and IPv4
  --http-port  plain HTTP on this port only leads to the page over HTTPS. `off`: no such port. Normally it is 80 if the page is on 443, and
            otherwise there is none. When another program has the port, the server runs without it
  --webrtc-port  the UDP port of the picture, 1024 or higher. A firewall must let it through too. Normally it is the number of --listen, or
            8443 if that is below 1024: browsers ignore lower ones
  --fps     pictures per second, at most, and
  --kbps    size of the video. With one of these, or --complete-every, nobody can choose the quality in the browser. Normally somebody can,
            and it begins with 30 pictures and 3000 kbit per second
  --usb-id <vendor:product>  other numbers for our USB device than 1d6b:0104. With `none` the computer sees no keyboard, mouse and drive
  --images <folder>          keep the images for the virtual drive there instead of in the state folder; needs root and a Linux file system
  --key-pace <ms>            time from one key report to the next; normally 5
  --large-cd                 `on` if this kernel shows CD images above 2.3 GB completely; normally off

  --power-button <pin>       raspberry-pi only: the GPIO number to which the power button of the computer is connected, for example 23, or 23:low if a
  --reset-button <pin>       low level presses it. The same for the reset button and for the power light. Each one can be left out. Never
  --power-light <pin>        connect a pin directly to a computer; notes/boards.md shows how

  --atx-board                jetkvm only: `on` if the ATX board is connected, for the power and reset buttons. Then the server sends commands
                             to that connector, so do not use it with anything else there

  --screen <what>            the tiny screen on the device: `on` or `off`. Normally `on` for boards that have one. raspberry-pi: the kind
                             that you connected, ssd1306 or sh1106; normally there is none
  --screen-size <pixels>     raspberry-pi: 128x64, which is normal, or for an ssd1306 also 128x32, 64x48 or 64x32
  --screen-bus <device>      raspberry-pi: normally /dev/i2c-1
  --screen-address <number>  raspberry-pi: normally 0x3c
  --screen-button <what>     raspberry-pi: a button that wakes the screen and shows the next page: a GPIO number, like 17:low, or the name
                             of an input device and the code of a key, like gpio-keys:431
  --screen-first-page <n>    for a display with 32 lines that shows nothing: which part of its memory it shows, 0 to 4. Normally right for boards
                             that have a display; `gluur test-screen` helps to find out
  --screen-upside-down       `on`: turn the picture around, from how it normally is on this board
  --name-file <file>         the system writes there the name that it announces in the network, like gluur.local, for the tiny screen and the
                             certificate. The file may change and disappear at any time. Without it, the screen shows only the address

  --network         `on`: allow to change the network of the device in the browser. Only for a system on which nothing else does that. It needs
            root and the programs ip, udhcpc and wpa_supplicant, and /etc/resolv.conf must be a link to /run/gluur-net/resolv.conf
  --system-settings <folder> `ssh` (`on` or `off`), `root-password` (a hash, or `!`), `time` and `hostname` are there, for the system. With it administrators can turn
                             SSH on and off in the browser, and root gets the password of the first administrator
  --system-changed <program> runs after each change there and at the start, without arguments, as root. It applies the files, gives 0 if
                             that worked, and ends within 30 seconds. Only for a system that asks for both options
  --system-keys <file>       keys for root that are built into the system. SSH is on if they are there and nobody has chosen
  --time-file <file>         the system writes there how it goes with the clock; normally /run/gluur-time. Without the file the clock
                             cannot be set up in the browser. See notes/time.md
  --card-says <file>         for a device that starts from storage of its own and can have a memory card too: the system writes there what is in the
                             slot. Then the browser shows it, and administrators can erase a card. See notes/card.md
  --hostname-file <file>     the system writes there which name the device has when nobody chose one; normally /run/gluur-hostname-default. Without
                             the file the name cannot be changed in the browser. See notes/hostname.md
  --reset-file <file>        the system writes there that it can erase all settings; normally /run/gluur-factory-reset. Without the file nobody can
                             ask for that in the browser. See notes/reset.md
  --system-version <file>    on a card or an eMMC with two systems: the version of the system that runs; normally /etc/gluur-system-version
  --system-stays <file>      the server makes this file when a system on trial stays, for the guard that restarts the device otherwise;
                             normally /run/gluur-system-stays
  --restart-with <program>   restarts the device in order, and by force if that takes too long; normally /sbin/reboot
  --versions <folder>        keep installed updates there, and allow to install them; needs a Linux file system. Normally there are no updates

  For tests:
  --trial-time <seconds>     how long a new version may take until its page is there; normally 180
  --card <device>            nanokvm-*: the card with the two systems; normally /dev/mmcblk0
  --systems <folder>         sim: the folder with a simulated card that has two systems; `gluur-peep card make` makes one
  --network-trial <seconds>  how long somebody has to confirm new network settings; normally 300
  --screen-minute <ms>       a minute of the time until the tiny screen turns off; normally 60000
  --complete-every  pictures from one complete picture to the next; normally those of two seconds
  --gpio-chip <label>    look for the pins of the buttons on this GPIO chip
  --serial-line <device> jetkvm: the ATX board is there instead of at /dev/ttyS3
  --model-file <file>    read there which Raspberry Pi this is, instead of in /proc/device-tree/model
  --buttons-at <folder>  a folder with `hw` and the GPIO chips (chip0 ...), instead of /etc/kvm/hw and /sys/class/gpio
  --video           `off`: leave the video hardware alone, for a test of the other parts
  --video-input <device>  raspberry-pi: where the picture comes from, like /dev/video0. Normally the first HDMI input, or else the first
                    capture stick. `pattern`: pictures for a test, without any input
  --software-encoder  `on`: raspberry-pi: encode with the processor, also if a chip could do it
  --size <size>     the first size of the computer's screen to try, like 1280x720. Without it the board begins with the most likely one
  --engine          `off`: protect video packets in software, also if the board has a crypto engine
  --filter          `off`: no filter for system calls, for a kernel without them
  --steps <file>    write each step of a test to this file before it is done
  --trial <name>    test-video: one way to use the hardware, see crates/gluur/src/trial.rs
  --only <group>    test-roles: only this group of attempts
  --groups          `off`: hand each video packet to the kernel on its own

As root, each role gets its own user: web 8101, video 8102, input 8103, drive 8104, net 8105, screen 8106. The one that installs an update stays root, but
without the special rights of root, and sees only the folder of the versions. For a new system it also gets the two places of the one that does
not run, as open files. The one that looks for updates, when that is on, is 8107 and runs only for that moment.
The one that gets a certificate from the ACME server of the owner is 8108, and it is the same with that one.

`import-config` takes first settings from gluur.toml, tls.crt, tls.key and authorized_keys in a folder, before the server runs. What the
system has to do itself is in the folder of --system-out afterwards: ssh, root-password, time, hostname and authorized_keys. With `--root-password off`
the administrator's password is not for root, and that file is not written. When gluur.toml has a mistake and
there is no user, nobody can do the setup until it is right or gone. `--unreadable` says that the partition is there but cannot be mounted;
that closes the setup too. `hash-password` reads a password
and prints what can stand in gluur.toml instead of it.

`test-roles` checks that the roles cannot do what they should not. `test-video` checks the video input and stores a sample in the folder. Nothing else may use the video hardware.
On a touch screen with colours, `test-screen` shows colours and the place of a finger. On others it shows a frame and a line of text on the tiny screen in two ways, each for so many seconds, and says when its button is pressed and
released. No other program may use the screen then.
";

/// What the system around the server has for SSH, the clock and the name.
#[derive(Debug, Clone)]
pub struct Around {
    /// The files `ssh`, `root-password`, `time` and `hostname`.
    pub folder: PathBuf,
    /// Applies them.
    pub program: PathBuf,
    /// Keys for `root` that are built into the image.
    pub keys: Option<PathBuf>,
    /// There it says how it goes with the clock.
    pub time: PathBuf,
    /// There it says when an unused USB drive closes, on a device that can open the card as one.
    pub drive: PathBuf,
    /// There it says what is in the slot for a memory card, on a device that starts from other storage.
    pub card: Option<PathBuf>,
    /// There it says which name the device has when nobody chose one.
    pub hostname: PathBuf,
    /// There it says that it can erase all settings.
    pub reset: PathBuf,
    /// There it says which name it announces.
    pub announced: Option<PathBuf>,
}

/// What the command line asks for.
#[derive(Debug, Clone)]
pub struct Options {
    pub board: String,
    pub state: PathBuf,
    pub listen: SocketAddr,
    /// The port for plain HTTP, which only leads to the page.
    pub http_port: Option<u16>,
    /// The UDP port for WebRTC, if it is given.
    pub rtc_port: Option<u16>,
    /// For the start, until somebody chooses.
    pub rate: Rate,
    /// For a board that sets up its capture for one size.
    pub size: Option<Next>,
    /// Somebody can choose in the page: no other option says what the rate must be.
    pub choice: bool,
    pub video: bool,
    /// Use the crypto engine and grouped sending, where they are there.
    pub engine: bool,
    pub groups: bool,
    /// `None`: the computer gets no USB device.
    pub usb: Option<gluur_usb::Id>,
    pub images: Option<PathBuf>,
    /// From the starting process: that folder cannot be used.
    pub no_images: bool,
    pub key_pace: Duration,
    pub large_cd: bool,
    pub buttons_at: Option<PathBuf>,
    /// Where the owner connected the buttons, on a board where that can be anywhere.
    pub pins: board_gpio::Pins,
    pub gpio_chip: Option<String>,
    /// The ATX board of a JetKVM is connected.
    pub atx_board: bool,
    pub serial_line: Option<PathBuf>,
    /// Where to read which Raspberry Pi this is.
    pub model_file: Option<PathBuf>,
    /// The tiny screen on the device. `None`: there is none, or it stays off.
    pub screen: Option<screen::Wiring>,
    pub screen_minute: Duration,
    /// Where the system says under which name the network finds the device.
    pub name_file: Option<PathBuf>,
    /// The device from which the picture comes, on a board where there can be several.
    pub video_input: Option<PathBuf>,
    /// Encode with the processor, also if a chip could do it.
    pub software_encoder: bool,
    /// The folder with the installed versions.
    pub versions: Option<PathBuf>,
    /// The folder with what the system does for SSH, and the program that applies it.
    pub system: Option<Around>,
    /// The real card with two systems, and what belongs to it.
    pub card: board_sg2002::Card,
    /// The simulated card with two systems.
    pub systems: Option<PathBuf>,
    /// Whose signatures count for updates.
    pub update_keys: Vec<PublicKey>,
    pub trial_time: Duration,
    /// Where to look for updates in a test, and how long an hour is then.
    pub look: Option<(gluur_look::Instead, Duration)>,
    /// The owner can change the network of the device.
    pub network: bool,
    pub network_trial: Duration,
    /// What the starting process says about this version. Only for the roles.
    pub info: Info,
    /// Filter the system calls of the roles.
    pub filter: bool,
    /// Write each step of a test to this file.
    pub steps: Option<PathBuf>,
    /// Only for `test-video`.
    pub trial: Option<trial::Plan>,
    /// Only for `test-roles`: this group of attempts.
    pub only: Option<String>,
    /// The options as they were given, for the other roles.
    pub given: Vec<String>,
}

impl Options {
    pub fn hardware(&self) -> &'static dyn boards::Board {
        boards::find(&self.board).expect("checked with the options")
    }

    pub fn is_simulated(&self) -> bool {
        self.hardware().is_simulated()
    }
}

/// This build is for tests: it accepts updates that are signed with the keys of the option `--update-key <194 hexadecimal digits>`.
/// Then the keys of releases do not count.
const TEST_KEYS: bool = cfg!(any(debug_assertions, feature = "test-keys"));

/// Public test keys for a build of an image that is tried in a virtual machine, with a comma between them.
const GIVEN_KEYS: Option<&str> = option_env!("GLUUR_TEST_KEYS");
const _: () = assert!(
    TEST_KEYS || GIVEN_KEYS.is_none(),
    "GLUUR_TEST_KEYS is only for a build with the feature test-keys, which nobody may release"
);

/// The keys whose signatures count from the start: never those of releases and test keys together.
fn built_in_keys() -> Result<Vec<PublicKey>, String> {
    if !TEST_KEYS {
        return Ok(KEYS.to_vec());
    }
    let given = GIVEN_KEYS.unwrap_or_default().split(',');
    let given = given.filter(|k| !k.is_empty());
    given
        .map(|k| gluur_update::package::public_key(k).ok_or("GLUUR_TEST_KEYS was wrong".into()))
        .collect()
}

fn options(args: &[String]) -> Result<Options, String> {
    let (mut board, mut state) = (None, None);
    let mut listen = SocketAddr::from(([127, 0, 0, 1], 8443));
    let (mut rtc_port, mut http_port) = (None, None);
    let given = args.to_vec();
    let (mut fps, mut kbps, mut every) = (None, None, None);
    let (mut engine, mut groups, mut filter, mut video) = (true, true, true, true);
    let (mut steps, mut trial, mut only) = (None, None, None);
    let (mut atx_board, mut serial_line) = (false, None);
    let (mut usb, mut images, mut key_pace, mut large_cd, mut buttons_at) =
        (Some(gluur_usb::Id::default()), None, 5, false, None);
    let (mut pins, mut gpio_chip) = (board_gpio::Pins::default(), None);
    let (mut model_file, mut name_file) = (None, None);
    let (mut display, mut screen_minute) = (screen::Wanted::default(), gluur_screen::MINUTE);
    let (mut versions, mut keys, mut trial_time) = (None, built_in_keys()?, TRIAL);
    let (mut no_images, mut systems, mut look) = (false, None, None);
    let mut card = board_sg2002::Card::default();
    let (mut video_input, mut software_encoder) = (None, false);
    let (mut network, mut network_trial) = (None, gluur_net::TRIAL);
    let mut info = Info::default();
    let mut size = None;
    let (mut system_settings, mut system_changed, mut system_keys) = (None, None, None);
    let mut time_file = PathBuf::from("/run/gluur-time");
    let mut card_file = None;
    let mut drive_file = PathBuf::from("/run/gluur-usb-drive");
    let mut hostname_file = PathBuf::from("/run/gluur-hostname-default");
    let mut reset_file = PathBuf::from("/run/gluur-factory-reset");
    let mut args = args.iter();
    while let Some(name) = args.next() {
        let value = args.next().ok_or_else(|| format!("{name} needs a value"))?;
        match name.as_str() {
            "--board" => board = Some(value.clone()),
            "--state" => state = Some(PathBuf::from(value)),
            "--listen" => {
                listen = value
                    .parse()
                    .map_err(|_| format!("{value} is not an address with a port"))?
            }
            "--http-port" => {
                http_port = Some(match value.as_str() {
                    "off" => None,
                    _ => Some(number(name, value, 0, 65535)? as u16),
                })
            }
            "--webrtc-port" => {
                let port = value.parse().ok();
                rtc_port = Some(port.filter(|p| *p >= gluur_web::RTC_PORT_MIN).ok_or_else(|| {
                    format!("--webrtc-port must be from {} to 65535, because browsers ignore lower ports for WebRTC", gluur_web::RTC_PORT_MIN)
                })?)
            }
            "--fps" => fps = Some(number(name, value, 1, 60)?),
            "--kbps" => kbps = Some(number(name, value, 100, 50_000)?),
            "--complete-every" => every = Some(number(name, value, 1, 1000)?),
            "--video" => video = switch(name, value)?,
            "--engine" => engine = switch(name, value)?,
            "--filter" => filter = switch(name, value)?,
            "--usb-id" if value == "none" => usb = None,
            "--usb-id" => {
                let id = value.parse().map_err(|()| {
                    format!("{name} must be `none`, or two numbers of four hexadecimal digits, like 1234:abcd")
                })?;
                usb = Some(id);
            }
            "--images" => images = Some(PathBuf::from(value)),
            "--no-images" => no_images = switch(name, value)?,
            "--key-pace" => key_pace = number(name, value, 0, 1000)?,
            "--large-cd" => large_cd = switch(name, value)?,
            "--buttons-at" => buttons_at = Some(PathBuf::from(value)),
            "--power-button" => pins.power = Some(pin(name, value)?),
            "--reset-button" => pins.reset = Some(pin(name, value)?),
            "--power-light" => pins.light = Some(pin(name, value)?),
            "--atx-board" => atx_board = switch(name, value)?,
            "--serial-line" => serial_line = Some(PathBuf::from(value)),
            "--gpio-chip" => gpio_chip = Some(value.clone()),
            "--model-file" => model_file = Some(PathBuf::from(value)),
            "--name-file" => name_file = Some(PathBuf::from(value)),
            "--screen" => match value.as_str() {
                "ssd1306" => display.controller = Some(tiny_screen::Controller::Ssd1306),
                "sh1106" => display.controller = Some(tiny_screen::Controller::Sh1106),
                "on" => display.on = Some(true),
                "off" => display.on = Some(false),
                _ => return Err(format!("{name} must be on, off, ssd1306 or sh1106")),
            },
            "--screen-size" => {
                let size = value
                    .split_once('x')
                    .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
                display.size = Some(size.ok_or_else(|| format!("{name} must be like 128x64"))?);
            }
            "--screen-bus" => display.bus = Some(PathBuf::from(value)),
            "--screen-address" => {
                let n = value.strip_prefix("0x").map(|h| u8::from_str_radix(h, 16));
                let n = n.and_then(Result::ok).filter(|n| (0x08..=0x77).contains(n));
                display.address = Some(n.ok_or_else(|| format!("{name} must be like 0x3c"))?);
            }
            "--screen-button" => {
                let button = value.parse().map_err(|()| {
                    format!(
                        "{name} must be a GPIO number, like 17:low, or a key, like gpio-keys:431"
                    )
                })?;
                display.button = Some(button);
            }
            // What is possible depends on the display.
            "--screen-first-page" => {
                let page = value
                    .parse()
                    .map_err(|_| format!("{name} must be a number"))?;
                display.first_page = Some(page);
            }
            "--screen-minute" => {
                screen_minute = Duration::from_millis(number(name, value, 1, 60_000)?.into());
            }
            "--screen-upside-down" => display.upside_down = Some(switch(name, value)?),
            "--video-input" => video_input = Some(PathBuf::from(value)),
            "--software-encoder" => software_encoder = switch(name, value)?,
            "--versions" => versions = Some(PathBuf::from(value)),
            "--systems" => systems = Some(PathBuf::from(value)),
            "--system-settings" => system_settings = Some(PathBuf::from(value)),
            "--system-changed" => system_changed = Some(PathBuf::from(value)),
            "--system-keys" => system_keys = Some(PathBuf::from(value)),
            "--time-file" => time_file = PathBuf::from(value),
            "--card-says" => card_file = Some(PathBuf::from(value)),
            "--usb-drive-file" => drive_file = PathBuf::from(value),
            "--hostname-file" => hostname_file = PathBuf::from(value),
            "--reset-file" => reset_file = PathBuf::from(value),
            "--card" => card.disk = PathBuf::from(value),
            "--system-version" => card.version = PathBuf::from(value),
            "--system-stays" => card.stays = PathBuf::from(value),
            "--restart-with" => card.restart = PathBuf::from(value),
            // Only builds for tests know this, so that nobody can make a released program accept a test key.
            "--update-key" if TEST_KEYS => {
                let key = gluur_update::package::public_key(value);
                keys.push(key.ok_or_else(|| format!("{name} must be 194 hexadecimal digits"))?);
            }
            "--look-instead" if TEST_KEYS => {
                look = Some(look_instead(value).ok_or_else(|| {
                    format!("{name} must be <resolver>,<port>,<certificate file>,<ms of an hour>")
                })?);
            }
            "--trial-time" => {
                trial_time = Duration::from_secs(number(name, value, 1, 86_400)?.into());
            }
            "--network" => network = Some(switch(name, value)?),
            "--network-trial" => {
                network_trial = Duration::from_secs(number(name, value, 1, 3600)?.into());
            }
            "--info" => info = Info::read(value).ok_or("bad --info")?,
            "--size" => size = Some(value.parse().map_err(|e| format!("{name}: {e}"))?),
            "--steps" => steps = Some(PathBuf::from(value)),
            "--only" => only = Some(value.clone()),
            "--trial" => {
                let plan = trial::plan(value);
                trial = Some(plan.ok_or_else(|| format!("{name} must be {}", trial::NAMES))?);
            }
            "--groups" => groups = switch(name, value)?,
            _ => return Err(format!("unknown option {name}")),
        }
    }
    let board = board.ok_or("--board is missing")?;
    let normal = Quality::default().rate();
    let mut rate = Rate::new(fps.unwrap_or(normal.fps), kbps.unwrap_or(normal.kbps));
    rate.group = every.unwrap_or(rate.group);
    let hardware = boards::find(&board).ok_or_else(|| format!("unknown board {board}"))?;
    if !pins.is_empty() && !hardware.has_free_pins() && !hardware.is_simulated() {
        return Err(format!("{board} does not need pins for the buttons"));
    }
    if let Some(known) = hardware.pins() {
        pins = known;
    }
    if (atx_board || serial_line.is_some()) && !matches!(&board[..], "jetkvm" | "picokvm") {
        return Err("--atx-board and --serial-line are only for the jetkvm".into());
    }
    if systems.is_some() && (!hardware.is_simulated() || versions.is_none()) {
        return Err("--systems is only for `sim`, and needs --versions".into());
    }
    let system = match (system_settings, system_changed) {
        (None, None) if system_keys.is_none() && card_file.is_none() => None,
        (Some(folder), Some(program))
            if folder.is_absolute()
                && program.is_absolute()
                && [&system_keys, &card_file]
                    .iter()
                    .all(|p| p.as_ref().is_none_or(|p| p.is_absolute())) =>
        {
            Some(Around {
                folder,
                program,
                keys: system_keys,
                time: time_file,
                drive: drive_file,
                card: card_file,
                hostname: hostname_file,
                reset: reset_file,
                announced: name_file.clone(),
            })
        }
        _ => {
            return Err(
                "--system-settings and --system-changed need each other, --system-keys and --card-says need both, and all need whole paths".into(),
            );
        }
    };
    let screen = hardware.screen(&board, &display)?;
    // The first bus of the header is on these pins.
    let tiny = match &screen {
        Some(screen::Wiring::Tiny(t)) => Some(t),
        _ => None,
    };
    if tiny.is_some_and(|s| s.bus.ends_with("i2c-1")) && (pins.uses(2) || pins.uses(3)) {
        return Err("GPIO 2 and 3 are there for the display".into());
    }
    if let Some(board_gpio::ButtonAt::Pin(p)) = tiny.and_then(|s| s.button.as_ref())
        && pins.uses(p.number)
    {
        return Err(format!("GPIO {} is there for two buttons", p.number));
    }
    Ok(Options {
        screen,
        screen_minute,
        network: network.unwrap_or(hardware.is_simulated()),
        network_trial,
        board,
        state: state.ok_or("--state is missing")?,
        listen,
        http_port: http_port.unwrap_or((listen.port() == 443).then_some(80)),
        rtc_port,
        rate,
        size,
        choice: video && fps.is_none() && kbps.is_none() && every.is_none(),
        engine,
        video,
        groups,
        usb,
        images,
        no_images,
        key_pace: Duration::from_millis(key_pace.into()),
        large_cd,
        buttons_at,
        pins,
        gpio_chip,
        atx_board,
        serial_line,
        model_file,
        name_file,
        video_input,
        software_encoder,
        versions,
        system,
        card,
        systems,
        update_keys: keys,
        trial_time,
        look,
        info,
        filter,
        steps,
        trial,
        only,
        given,
    })
}

/// Only for builds for tests, so that a released program cannot be sent to another site.
fn look_instead(text: &str) -> Option<(gluur_look::Instead, Duration)> {
    let parts: Vec<&str> = text.split(',').collect();
    let [resolver, port, file, hour] = parts[..] else {
        return None;
    };
    let instead = gluur_look::Instead {
        resolver: resolver.parse().ok()?,
        port: port.parse().ok()?,
        root: std::fs::read(file).ok()?,
    };
    Some((instead, Duration::from_millis(hour.parse().ok()?)))
}

/// Opens the record of the steps, if there is one.
fn record(who: &str, options: &Options) -> std::io::Result<()> {
    options
        .steps
        .as_ref()
        .map_or(Ok(()), |p| steps::open(p, who))
}

/// A line of a test, for the person and for the record.
fn say(text: String) {
    steps::record(&text);
    println!("{text}");
}

/// One of the installed versions, started by [`launcher`]. Standard input is the link to it.
fn serve(options: &Options) -> std::io::Result<()> {
    use std::os::fd::AsFd;
    sandbox::ignore_hang_up()?;
    let launcher = std::io::stdin().as_fd().try_clone_to_owned()?;
    let text = link::receive(&launcher)?;
    let info = text.as_deref().and_then(Info::read);
    let info = info.ok_or_else(|| std::io::Error::other("no information about this version"))?;
    start::run(options, info, Some(launcher))
}

fn switch(name: &str, value: &str) -> Result<bool, String> {
    match value {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("{name} must be `on` or `off`")),
    }
}

fn pin(name: &str, value: &str) -> Result<board_gpio::Pin, String> {
    let text = || format!("{name} must be a GPIO number, like 23, or 23:low");
    value.parse().map_err(|()| text())
}

fn number(name: &str, value: &str, least: u32, most: u32) -> Result<u32, String> {
    let n = value.parse().ok().filter(|n| (least..=most).contains(n));
    n.ok_or_else(|| format!("{name} must be a number from {least} to {most}"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `udhcpc` starts us for each event of an address.
    if let Some(done) = args.first().and_then(|a| gluur_net::dhcp_event(a)) {
        return match done {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        };
    }
    let result = match args.first().map(String::as_str) {
        Some("run") => options(&args[1..]).and_then(|o| match o.trial {
            Some(_) => Err("--trial is only for test-video".into()),
            None => Ok(match &o.versions {
                Some(folder) => launcher::run(folder, &o),
                None => start::run(&o, Info::default(), None),
            }),
        }),
        Some("serve") => options(&args[1..]).map(|o| serve(&o)),
        // Used by `run` for the processes it starts.
        Some("role") if args.len() > 1 => options(&args[2..]).map(|o| roles::run(&args[1], &o)),
        Some("probe") if args.len() > 3 => {
            return match options(&args[4..]) {
                Ok(o) => probe::run(&args[1], &args[2], &args[3], &o),
                Err(_) => ExitCode::from(2),
            };
        }
        Some("import-config") => match import::command(&args[1..]) {
            Ok(Ok(import::Outcome::Refused)) => return ExitCode::FAILURE,
            r => r.map(|r| r.map(|_| ())),
        },
        Some("hash-password") if args.len() == 1 => Ok(import::hash_password()),
        Some("test-roles") => match options(&args[1..]).map(|o| probe::test(&o)) {
            Ok(Ok(false)) => return ExitCode::FAILURE,
            r => r.map(|r| r.map(|_| ())),
        },
        Some("test-crypto") if args.len() > 1 => {
            match options(&args[2..]).map(|o| {
                record("test-crypto", &o)?;
                test_crypto::run(&args[1], &o)
            }) {
                Ok(Ok(false)) => return ExitCode::FAILURE,
                r => r.map(|r| r.map(|_| ())),
            }
        }
        Some("test-bridge") if args.len() == 1 => {
            return match board_sg2002::bridge_signal() {
                Ok(Some(s)) => {
                    println!("ok    the bridge reports {}x{}", s.width, s.height);
                    ExitCode::SUCCESS
                }
                Ok(None) => {
                    println!("ok    the bridge reports no signal");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    println!("FAIL  {e}");
                    ExitCode::FAILURE
                }
            };
        }
        // Used by `test-capture`.
        Some("hold") if args.len() > 1 => {
            options(&args[2..]).map(|o| test_capture::hold(&args[1], &o))
        }
        Some("test-capture") if args.len() > 1 => {
            match options(&args[2..]).map(|o| {
                record("test-capture", &o)?;
                test_capture::run(&args[1], &o)
            }) {
                Ok(Ok(false)) => return ExitCode::FAILURE,
                r => r.map(|r| r.map(|_| ())),
            }
        }
        Some("test-video") if args.len() > 1 => {
            let seconds = number("the time", &args[1], 1, 600);
            match seconds.and_then(|s| Ok(test_video::run(&options(&args[2..])?, s.into()))) {
                Ok(Ok(false)) => return ExitCode::FAILURE,
                r => r.map(|r| r.map(|_| ())),
            }
        }
        Some("test-screen") if args.len() > 1 => {
            let seconds = number("the time", &args[1], 1, 600);
            match seconds.and_then(|s| Ok(screen::test(s.into(), &options(&args[2..])?))) {
                Ok(Ok(false)) => return ExitCode::FAILURE,
                r => r.map(|r| r.map(|_| ())),
            }
        }
        Some("--version") => {
            let tests = match TEST_KEYS {
                true => " (only for tests: accepts updates with test keys, and none of a release)",
                false => "",
            };
            println!("gluur {}{tests}", gluur_update::this());
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        _ => Err(format!("what should I do?\n\n{HELP}")),
    };
    match result {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(e)) => {
            gluur_core::log!(
                "gluur {}: {e}",
                args.get(1)
                    .filter(|_| args[0] == "role")
                    .map_or("", String::as_str)
            );
            ExitCode::FAILURE
        }
        Err(e) => {
            gluur_core::log!("gluur: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_checked() {
        let parse = |s: &str| options(&s.split_whitespace().map(String::from).collect::<Vec<_>>());
        let o = parse("--board sim --state /tmp/x --listen [::1]:1").unwrap();
        assert_eq!(o.listen, "[::1]:1".parse().unwrap());
        for (more, port) in [
            ("", None),
            ("--listen [::]:443", Some(80)),
            ("--listen [::]:443 --http-port off", None),
            ("--http-port 8080", Some(8080)),
        ] {
            let o = parse(&format!("--board sim --state /tmp/x {more}")).unwrap();
            assert_eq!(o.http_port, port, "{more}");
        }
        for (more, id) in [
            ("", Some((0x1d6b, 0x0104))),
            ("--usb-id 1234:abcd", Some((0x1234, 0xabcd))),
            ("--usb-id none", None),
        ] {
            let o = parse(&format!("--board sim --state /tmp/x {more}")).unwrap();
            assert_eq!(o.usb.map(|i| (i.vendor, i.product)), id, "{more}");
        }
        for bad in [
            "",
            "--board sim",
            "--board x --state y",
            "--board sim --state",
            "--board sim --state x --listen 1",
            "--board sim --state x --http-port x",
            "--board sim --state x --http-port 65536",
            "--board sim --state x --webrtc-port 443",
            "--board sim --state x --webrtc-port 1023",
            "--board sim --state x --webrtc-port 0",
            "--board sim --state x --webrtc-port 65536",
            "--board sim --state x --fps 0",
            "--board sim --state x --kbps x",
            "--board sim --state x --engine 1",
            "--board sim --state x --usb-id 1",
            "--board sim --state x --usb-id 0000:0001",
            "--board sim --state x --update-key 12",
            "--board sim --state x --trial-time 0",
            "--board sim --state x --network 1",
            "--board sim --state x --network-trial 0",
            "--board raspberry-pi --state x --screen on",
            "--board raspberry-pi --state x --screen-size 128x64",
            "--board raspberry-pi --state x --screen ssd1306 --screen-size 1x1",
            "--board raspberry-pi --state x --screen ssd1306 --screen-address 60",
            "--board raspberry-pi --state x --screen ssd1306 --screen-first-page 3",
            "--board nanokvm-pcie --state x --screen-first-page 8",
            "--board nanokvm-pcie --state x --screen-first-page x",
            "--board raspberry-pi --state x --screen ssd1306 --reset-button 27 --screen-button 27:low",
            "--board nanokvm-pcie --state x --screen-bus /dev/i2c-4",
            "--board pikvm-v3 --state x --power-button 23",
            "--board pikvm-v4-plus --state x --screen-address 0x3d",
            "--board jetkvm --state x --screen-size 240x240",
            "--board jetkvm --state x --screen-first-page 0",
            "--board pikvm-v4 --state x",
            "--x y",
            "--board sim --state x --systems y",
            "--board nanokvm-pcie --state x --versions z --systems y",
            "--board sim --state x --system-settings /y",
            "--board sim --state x --system-changed /y",
            "--board jetkvm --state x --card-says /y",
            "--board sim --state x --system-settings y --system-changed /z",
            "--board sim --state x --system-keys /y",
            "--board sim --state x --system-settings /y --system-changed /z --system-keys k",
            "--board sim --state x --system-settings /y --system-changed z",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
