//! A display with an SSD1306 on an I2C bus, and a key, both made with interfaces that the kernel has for that: CUSE (`linux/fuse.h`) and
//! uinput (`linux/uinput.h`). The glass is that of a NanoKVM PCIe, as its owner saw it. So a server can be tested with the real calls. It knows the commands of the data sheet that a picture needs.

use std::convert::Infallible;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

struct Glass {
    memory: [[u8; 128]; 8],
    page: usize,
    column: usize,
    on: bool,
    pump: bool,
    /// The settings: segments and lines in the other order, and how many lines.
    turned: [bool; 2],
    lines: usize,
    /// The bytes that a command still needs.
    waits: Vec<u8>,
}

impl Glass {
    fn command(&mut self, byte: u8) {
        self.waits.push(byte);
        let long = matches!(self.waits[0], 0x20 | 0x81 | 0x8d | 0xa8 | 0xd3 | 0xda);
        if long && self.waits.len() < 2 {
            return;
        }
        match std::mem::take(&mut self.waits)[..] {
            [c @ 0x00..=0x0f] => self.column = self.column & 0xf0 | usize::from(c),
            [c @ 0x10..=0x17] => self.column = self.column & 0x0f | usize::from(c & 7) << 4,
            // The data sheet knows only 0 to 7. We take the others for the same.
            [c @ 0xb0..=0xbf] => self.page = usize::from(c & 7),
            [c @ 0xae..=0xaf] => self.on = c == 0xaf,
            [c @ 0xa0..=0xa1] => self.turned[0] = c == 0xa1,
            [c @ (0xc0 | 0xc8)] => self.turned[1] = c == 0xc8,
            [0xa8, n] => self.lines = usize::from(n) + 1,
            [0x8d, v] => self.pump = v & 4 != 0,
            _ => {}
        }
    }

    fn data(&mut self, byte: u8) {
        self.memory[self.page][self.column] = byte;
        self.column = (self.column + 1) % 128;
    }

    /// 64x32 pixels: the first 32 lines of the controller, and the columns in the middle.
    fn text(&self) -> String {
        let mut text = String::from(match (self.on, self.pump) {
            (true, true) => "on\n",
            (true, false) => "on, but without a voltage\n",
            _ => "off\n",
        });
        for y in 0..32 {
            for x in 32..96 {
                let x = if self.turned[0] { 127 - x } else { x };
                let y = if self.turned[1] {
                    self.lines - 1 - y
                } else {
                    y
                };
                let lit = self.on && self.memory[y / 8][x] >> (y % 8) & 1 == 1;
                text.push(if lit { '#' } else { '.' });
            }
            text.push('\n');
        }
        text
    }
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    let part = b.get(at..at + 4).and_then(|p| p.try_into().ok());
    part.map_or(0, u32::from_ne_bytes)
}

const OPEN: u32 = 14;
const WRITE: u32 = 16;
const RELEASE: u32 = 18;
const FLUSH: u32 = 25;
const INTERRUPT: u32 = 36;
const IOCTL: u32 = 39;
const INIT: u32 = 4096;

/// Numbers one after another, as in the structures of the kernel.
fn numbers(all: &[u32]) -> Vec<u8> {
    all.iter().flat_map(|n| n.to_ne_bytes()).collect()
}

pub fn run(bus: &str, address: u16, folder: &Path) -> io::Result<Infallible> {
    let keys = key(folder.join("key"))?;
    std::thread::spawn(move || {
        let Err(e) = keys.run();
        println!("FAIL  the key: {e}");
    });
    let mut cuse = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/cuse")?;
    let mut glass = Glass {
        memory: [[0x5a; 128]; 8],
        page: 0,
        column: 0,
        on: false,
        pump: false,
        turned: [false; 2],
        lines: 64,
        waits: Vec::new(),
    };
    // Which address the program uses.
    let mut chosen = 0;
    let mut addresses = File::create(folder.join("addresses"))?;
    let mut bytes = 0;
    let mut buffer = vec![0; 128 * 1024];
    loop {
        let n = cuse.read(&mut buffer)?;
        let b = &buffer[..n];
        let (kind, body) = (u32_at(b, 4), b.get(40..).unwrap_or_default());
        while kind == WRITE && folder.join("hangs").exists() {
            std::thread::sleep(Duration::from_millis(20));
        }
        let answer = match kind {
            INIT => {
                let mut a = numbers(&[u32_at(body, 0), u32_at(body, 4), 0, 0, 65536, 65536]);
                a.resize(72, 0);
                a.extend(format!("DEVNAME={bus}\0").bytes());
                Ok(a)
            }
            OPEN => Ok(vec![0; 16]),
            RELEASE | FLUSH => Ok(Vec::new()),
            // Only the numbers of i2c-dev that take no address.
            IOCTL => match u32_at(body, 12) {
                0x0703 => {
                    chosen = u32_at(body, 16);
                    writeln!(addresses, "0x{chosen:02x}")?;
                    Ok(vec![0; 16])
                }
                0x0701 | 0x0702 => Ok(vec![0; 16]),
                _ => Err(libc::ENOTTY),
            },
            WRITE => {
                let data = body.get(40..).unwrap_or_default();
                if chosen != u32::from(address) || folder.join("gone").exists() {
                    Err(libc::ENXIO)
                } else {
                    match data.split_first() {
                        Some((0x00, all)) => all.iter().for_each(|b| glass.command(*b)),
                        Some((0x40, all)) => all.iter().for_each(|b| glass.data(*b)),
                        _ => {}
                    }
                    bytes += data.len();
                    let new = folder.join("new");
                    std::fs::write(&new, glass.text())?;
                    std::fs::rename(new, folder.join("shown"))?;
                    std::fs::write(folder.join("bytes"), bytes.to_string())?;
                    Ok(numbers(&[data.len() as u32, 0]))
                }
            }
            INTERRUPT => continue,
            _ => Err(libc::ENOSYS),
        };
        let (error, answer) = match answer {
            Ok(a) => (0, a),
            Err(e) => (-e, Vec::new()),
        };
        let mut out = numbers(&[16 + answer.len() as u32, error as u32]);
        out.extend(&b[8..16]);
        out.extend(answer);
        match cuse.write(&out) {
            // The program that asked is gone.
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {}
            r => drop(r?),
        }
    }
}

struct Key {
    device: File,
    pipe: PathBuf,
}

const CODE: u16 = 431;

const BTN_TOUCH: u16 = 330;

/// `struct input_event`, of which the time counts in words of the processor.
fn event(kind: u16, code: u16, value: i32) -> Vec<u8> {
    let mut e = vec![0; 2 * size_of::<libc::c_ulong>()];
    e.extend(kind.to_ne_bytes());
    e.extend(code.to_ne_bytes());
    e.extend(value.to_ne_bytes());
    e
}

/// A touch screen with this size. Each line in the pipe is a place such as `120 200`, or `up`.
pub fn touch(width: i32, height: i32, pipe: &Path) -> io::Result<Infallible> {
    let device = OpenOptions::new().write(true).open("/dev/uinput")?;
    let set = |request: libc::c_ulong, value: libc::c_int| {
        // SAFETY: these requests take a number and no address.
        let r = unsafe { libc::ioctl(device.as_raw_fd(), request as _, value) };
        if r < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    };
    // Keys and which one, places and which ones: UI_SET_EVBIT, UI_SET_KEYBIT and UI_SET_ABSBIT.
    set(0x4004_5564, 1)?;
    set(0x4004_5565, BTN_TOUCH.into())?;
    set(0x4004_5564, 3)?;
    set(0x4004_5567, 0)?;
    set(0x4004_5567, 1)?;
    let mut about = b"gluur-touch".to_vec();
    about.resize(80 + 8 + 4, 0);
    // The largest values of the 64 kinds of places, then three other lists.
    about.extend([width - 1, height - 1].iter().flat_map(|n| n.to_ne_bytes()));
    about.resize(80 + 8 + 4 + 4 * 64 * 4, 0);
    (&device).write_all(&about)?;
    // UI_DEV_CREATE
    set(0x5501, 0)?;
    loop {
        for line in std::fs::read_to_string(pipe)?.lines() {
            let place = line.split_once(' ');
            let place = place.and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)));
            let mut all = event(1, BTN_TOUCH, place.is_some().into());
            if let Some((x, y)) = place {
                all.extend([event(3, 0, x), event(3, 1, y)].concat());
            }
            all.extend(event(0, 0, 0));
            (&device).write_all(&all)?;
        }
    }
}

/// The same name and code as on our boards. Each line in the pipe is `down` or `up`.
fn key(pipe: PathBuf) -> io::Result<Key> {
    let mut device = OpenOptions::new().write(true).open("/dev/uinput")?;
    let set = |request: libc::c_ulong, value: libc::c_int| {
        // SAFETY: these three requests take a number and no address.
        let r = unsafe { libc::ioctl(device.as_raw_fd(), request as _, value) };
        if r < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    };
    // Keys, and which one: UI_SET_EVBIT and UI_SET_KEYBIT.
    set(0x4004_5564, 1)?;
    set(0x4004_5565, CODE.into())?;
    // `struct uinput_user_dev`: the name, four numbers, one more, and four lists of 64.
    let mut about = b"gpio-keys".to_vec();
    about.resize(80 + 8 + 4 + 4 * 64 * 4, 0);
    device.write_all(&about)?;
    // SAFETY: UI_DEV_CREATE takes nothing.
    let r = unsafe { libc::ioctl(device.as_raw_fd(), 0x5501 as _, 0) };
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Key { device, pipe })
}

impl Key {
    fn run(mut self) -> io::Result<Infallible> {
        loop {
            // It ends when the writer is done, and then the next one can come.
            let text = std::fs::read_to_string(&self.pipe)?;
            for word in text.split_whitespace() {
                let key = event(1, CODE, i32::from(word == "down"));
                self.device.write_all(&[key, event(0, 0, 0)].concat())?;
            }
        }
    }
}
