//! The video input, and the way of a picture from there through the encoder.

use std::io;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gluur_core::board::VideoSource;
use gluur_core::sizes::Size;
use gluur_core::video::{Colours, Mode, Picture, Rate, Signal, Small, Why};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::edid::{FAST_CLOCK, edid};
use crate::encoder::{Chip, Encoder, Raw, Shared};
use crate::media::Chain;
use crate::node::{Code, Device, Fill, Format, Map, Node, Timings, Way};
use crate::pattern::Pattern;
use crate::picture::{self, Jpeg, Yuv};
use crate::scaler::{self, Scaler};
use crate::software::Software;

/// The largest picture that we take from an input.
const MOST: (u32, u32) = (1920, 1080);

/// Not larger than that, also on its side. The page tells the browser H.264 with level 4.2, which is up to 8704 blocks.
fn fits((width, height): (u32, u32)) -> bool {
    let side = 16..=1920;
    side.contains(&width)
        && side.contains(&height)
        && width.div_ceil(16) * height.div_ceil(16) <= 8704
}
/// A capture stick should make at least so many pictures per second, even if they are smaller then.
const FLUENT: u32 = 20;
/// Drivers have no message for every change of the signal.
const LOOK: Duration = Duration::from_secs(1);
const BUFFERS: u32 = 4;
/// Between two small pictures. The processor makes them, so not more than somebody needs to see what happens.
const SMALL: Duration = Duration::from_millis(100);
/// And for so many times as long as one takes, so that the rest has enough time.
const REST: u32 = 9;
/// Without a picture for so long something is wrong. A computer that changes its picture size needs less.
const SILENCE: Duration = Duration::from_secs(5);

pub struct Settings {
    /// Where the picture comes from. `None`: the first HDMI input, or the first capture stick. `pattern`: pictures for tests.
    pub device: Option<PathBuf>,
    /// Encode with the processor, even if a chip could do it.
    pub software: bool,
    /// The encoder of this board, if it is none that Linux lists as a video device.
    pub encoder: Option<Box<dyn Encoder>>,
    /// This board manages 1920x1080 with 60 pictures per second, if the driver of its input does not say otherwise.
    pub fast: bool,
    pub rate: Rate,
}

enum Kind {
    /// It gets a digital signal and knows its timings. The number is that of the input.
    Hdmi(u32),
    /// It always sends pictures of the size that we choose.
    Stick(Format, u32),
}

struct Stream {
    format: Format,
    /// Without these the pictures go directly into the memory of the encoder.
    maps: Vec<Map>,
    /// The memory of the encoder, once a small picture was wanted.
    theirs: Vec<Map>,
    /// When the next picture is due, in microseconds, and the time between two of them.
    due: u64,
    step: u64,
    last: Instant,
    /// The next picture can lack its first lines.
    first: bool,
}

/// The formats that come out of the parts of an input, for each of ours. In one step per dot, or in two.
const BUS: [(Code, [u32; 2]); 2] = [
    (Code::UYVY, [0x200f, 0x2006]),
    (Code::YUYV, [0x2011, 0x2008]),
];

struct Input {
    device: Device,
    kind: Kind,
    /// The parts before it, if they are devices of their own.
    chain: Option<Chain>,
}

impl Input {
    /// The device that knows the signal.
    fn receiver(&self) -> &Device {
        self.chain.as_ref().map_or(&self.device, |c| &c.receiver)
    }
}

struct Video {
    device: Device,
    kind: Kind,
    chain: Option<Chain>,
    /// The receiver says when the signal changes.
    tells: bool,
    encoder: Box<dyn Encoder>,
    rate: Rate,
    /// The size and the pictures per second that come in.
    source: Option<((u32, u32), u32)>,
    timings: Option<Timings>,
    looked: Option<Instant>,
    stream: Option<Stream>,
    /// Whoever watches needs a complete picture first.
    wanted: bool,
    /// Memory of the encoder does not work for this device.
    copies: bool,
    jpeg: Jpeg,
    yuv: Yuv,
    /// The room for small pictures, when the next one is due, and the last one.
    room: Option<(u16, u16)>,
    made: Option<Instant>,
    small: Option<Small>,
    /// `None`: this board has none, or it failed.
    scaler: Option<Scaler>,
    /// The last complaint about a picture, to write each only once.
    complaint: String,
}

/// The device nodes with this name and a number.
pub(crate) fn nodes(name: &str) -> Vec<PathBuf> {
    let number =
        |p: &PathBuf| -> Option<u32> { p.file_name()?.to_str()?.strip_prefix(name)?.parse().ok() };
    let entries = std::fs::read_dir("/dev").into_iter().flatten().flatten();
    let mut all: Vec<PathBuf> = entries
        .map(|e| e.path())
        .filter(|p| number(p).is_some())
        .collect();
    all.sort_by_key(number);
    all
}

pub(crate) fn find_encoder() -> Option<Box<dyn Encoder>> {
    for path in nodes("video") {
        if let Ok(Some((device, named))) = Device::open(&path)
            && named.encodes
            && Chip::is_one(&device)
        {
            gluur_core::log!("video: encoder {} at {}", named.name, path.display());
            return Some(Box::new(Chip::new(device)));
        }
    }
    None
}

/// What a device is to us. `any`: somebody chose it, so it can be any camera.
fn kind(device: &Device, driver: &str, any: bool, takes: &[Code]) -> io::Result<Option<Kind>> {
    if let Some(i) = device.inputs().iter().position(|i| i.digital) {
        return Ok(Some(Kind::Hdmi(i as u32)));
    }
    if any || driver == "uvcvideo" {
        return stick(device, takes).map(Some);
    }
    Ok(None)
}

/// Chooses the best pictures of a capture stick. It scales by itself, so any size shows the whole screen.
fn stick(device: &Device, takes: &[Code]) -> io::Result<Kind> {
    let mut best = None;
    for code in device.formats(Way::In) {
        if code != Code::MJPG && !takes.contains(&code) {
            continue;
        }
        for size in device.sizes(code, MOST) {
            let fps = device.fastest(code, size);
            // Enough pictures, then the size, then up to 30 pictures, then less work for the processor, then more pictures.
            let rank = (
                fps == 0 || fps >= FLUENT,
                size.0 * size.1,
                fps.min(30),
                code != Code::MJPG,
                fps,
            );
            if best.as_ref().is_none_or(|(r, _)| rank > *r) {
                let f = Format {
                    code,
                    width: size.0,
                    height: size.1,
                    ..Format::default()
                };
                best = Some((rank, f));
            }
        }
    }
    let (rank, format) =
        best.ok_or_else(|| io::Error::other("the input has no format that we know"))?;
    Ok(Kind::Stick(format, rank.4))
}

/// Opens the input and the encoder.
pub fn open(settings: Settings) -> io::Result<Box<dyn VideoSource>> {
    let encoder = (settings.encoder).or_else(|| (!settings.software).then(find_encoder).flatten());
    let encoder = encoder.unwrap_or_else(|| {
        gluur_core::log!("video: the processor encodes");
        Box::new(Software::new())
    });
    if settings.device.as_deref() == Some(Path::new("pattern")) {
        return Ok(Box::new(Pattern::new(encoder, settings.rate)));
    }
    let takes = encoder.takes();
    let some = settings.device.is_some();
    let mut found = None;
    for path in (settings.device).map_or_else(|| nodes("video"), |d| vec![d]) {
        let device = match open_input(&path, some, &takes) {
            Ok(Some(d)) => d,
            Ok(None) => continue,
            Err(e) => {
                gluur_core::log!("video: {}: {e}", path.display());
                continue;
            }
        };
        let hdmi = matches!(device.kind, Kind::Hdmi(_));
        // An HDMI input is better than a stick, which can be a camera too.
        if hdmi || found.is_none() {
            found = Some((path, device));
        }
        if hdmi {
            break;
        }
    }
    let (path, input) =
        found.ok_or_else(|| io::Error::other("no HDMI input and no capture stick"))?;
    match &input.kind {
        Kind::Hdmi(_) => gluur_core::log!("video: HDMI input at {}", path.display()),
        Kind::Stick(f, fps) => gluur_core::log!(
            "video: capture stick at {}, {}x{} {:?}, {fps} pictures per second",
            path.display(),
            f.width,
            f.height,
            f.code
        ),
    }
    let mut tells = false;
    if let Kind::Hdmi(number) = input.kind {
        if input.chain.is_none() {
            input.device.set_input(number)?;
        }
        let receiver = input.receiver();
        let ours = edid(settings.fast && receiver.fastest_clock() >= FAST_CLOCK);
        // The computer sees the screen disappear for a moment, so only if it is needed.
        if receiver.edid(number).ok().as_ref() != Some(&ours)
            && let Err(e) = receiver.set_edid(number, &ours)
        {
            gluur_core::log!("video: the computer cannot learn which sizes work: {e}");
        }
        tells = receiver.subscribe(number).is_ok();
    }
    let Input {
        device,
        kind,
        chain,
    } = input;
    Ok(Box::new(Video {
        device,
        kind,
        chain,
        tells,
        encoder,
        rate: settings.rate,
        source: None,
        timings: None,
        looked: None,
        stream: None,
        wanted: true,
        copies: false,
        jpeg: Jpeg::default(),
        yuv: Yuv::new(0, 0),
        room: None,
        made: None,
        small: None,
        scaler: scaler::find(),
        complaint: String::new(),
    }))
}

fn open_input(path: &Path, any: bool, takes: &[Code]) -> io::Result<Option<Input>> {
    let Some((device, named)) = Device::open(path)? else {
        return Ok(None);
    };
    if !named.captures || named.encodes {
        return Ok(None);
    }
    if named.in_parts
        && let Some(chain) = Chain::find(path)?
    {
        return Ok(Some(Input {
            device,
            kind: Kind::Hdmi(0),
            chain: Some(chain),
        }));
    }
    let kind = kind(&device, &named.driver, any, takes)?;
    Ok(kind.map(|kind| Input {
        device,
        kind,
        chain: None,
    }))
}

/// Finds a format that goes through all parts of an input, and sets it there.
fn through(chain: &Chain, t: &Timings, works: impl Fn(Code) -> bool) -> io::Result<Format> {
    let mut problem = io::Error::other("the input and the encoder have no format in common");
    for (code, buses) in BUS.into_iter().filter(|b| works(b.0)) {
        for bus in buses {
            match chain.set_format(bus, t) {
                Err(e) => problem = e,
                Ok(is) => {
                    let (width, height) = is.size();
                    return Ok(Format {
                        code,
                        width,
                        height,
                        colours: is.colours(),
                        ..Format::default()
                    });
                }
            }
        }
    }
    Err(problem)
}

/// Whether two measured rates are the same one. A receiver can say 60 now and 61 a second later.
fn about(a: u32, b: u32) -> bool {
    a.abs_diff(b) * 30 <= a.max(b)
}

/// Whether a picture is due, and when the next one is. Half a period early is on time, because pictures do not come evenly.
fn is_due(due: &mut u64, step: u64, time: u64) -> bool {
    if time + step / 2 < *due {
        return false;
    }
    // After a pause it starts anew.
    *due = if time > *due + step { time } else { *due } + step;
    true
}

impl Video {
    /// How many pictures per second we make of those that come in. 0: nobody knows how many that are.
    fn fps(&self, come: u32) -> u32 {
        let wanted = self.rate.fps.max(1);
        if come == 0 { wanted } else { wanted.min(come) }
    }

    /// The device that knows the signal.
    fn receiver(&self) -> &Device {
        self.chain.as_ref().map_or(&self.device, |c| &c.receiver)
    }

    fn look(&mut self) {
        let changed = self.receiver().changed();
        if !changed && self.looked.is_some_and(|t| t.elapsed() < LOOK) {
            return;
        }
        self.looked = Some(Instant::now());
        let found = match &self.kind {
            Kind::Hdmi(_) => match self.receiver().timings() {
                Ok(t) if t.size().0 > 0 && t.size().1 > 0 => Some(t),
                // The driver does not want to say it now.
                Err(e) if e.kind() == io::ErrorKind::ResourceBusy => self.timings,
                _ => None,
            },
            Kind::Stick(f, fps) => {
                self.source = Some(((f.width, f.height), *fps));
                return;
            }
        };
        let same = match (&found, &self.timings) {
            (Some(new), Some(old)) => {
                (new.size(), new.is_interlaced()) == (old.size(), old.is_interlaced())
                    && about(new.fps(), old.fps())
            }
            (new, old) => new.is_none() && old.is_none(),
        };
        if changed || !same {
            self.halt();
            self.timings = found;
        }
        self.source = self.timings.map(|t| (t.size(), t.fps()));
    }

    fn halt(&mut self) {
        if self.stream.take().is_some() {
            let _ = self.device.stop(Way::In);
        }
        // First those who use its memory.
        let _ = self.device.request(Way::In, 0, false);
        if let Some(s) = &mut self.scaler {
            s.stop();
        }
        self.encoder.stop();
        self.wanted = true;
    }

    fn wish(&self) -> io::Result<Format> {
        let Some(t) = &self.timings else {
            let Kind::Stick(f, _) = &self.kind else {
                return Err(io::Error::other("no signal"));
            };
            return Ok(*f);
        };
        if t.is_interlaced() {
            return Err(io::Error::other("the computer sends half pictures"));
        }
        self.receiver().set_timings(t)?;
        let takes = self.encoder.takes();
        let has = self.device.formats(Way::In);
        if let Some(chain) = &self.chain {
            return through(chain, t, |c| has.contains(&c) && takes.contains(&c));
        }
        let code = [Code::UYVY, Code::YUYV, Code::NV12, Code::YU12]
            .into_iter()
            .find(|c| has.contains(c) && takes.contains(c));
        let (width, height) = t.size();
        Ok(Format {
            code: code.ok_or_else(|| {
                io::Error::other(format!("the input has only {has:?}, the encoder {takes:?}"))
            })?,
            width,
            height,
            ..Format::default()
        })
    }

    fn begin(&mut self) -> io::Result<()> {
        let wish = self.wish()?;
        let mut format = self.device.set_format(Way::In, &wish)?;
        let same = (format.width, format.height) == (wish.width, wish.height);
        if !same && matches!(self.kind, Kind::Hdmi(_)) {
            return Err(io::Error::other("the input does not take its own size"));
        }
        let fps = match &self.kind {
            Kind::Stick(_, fps) => {
                if *fps > 0 {
                    // As many as it can: we leave out what is too much. Some have only one rate and say no.
                    let _ = self.device.set_interval(Way::In, *fps);
                }
                *fps
            }
            Kind::Hdmi(_) => self.timings.map_or(0, |t| t.fps()),
        };
        // Encoders want even sides, and only `YU12` from our memory if somebody has to change the picture first.
        let to_encoder = if format.code == Code::MJPG {
            Format {
                code: Code::YU12,
                stride: 0,
                size: 0,
                ..format
            }
        } else {
            format
        };
        let to_encoder = Format {
            width: to_encoder.width & !1,
            height: to_encoder.height & !1,
            ..to_encoder
        };
        self.yuv = Yuv::new(to_encoder.width as usize, to_encoder.height as usize);
        let rate = Rate {
            fps: self.fps(fps),
            ..self.rate
        };
        self.encoder.start(&to_encoder, rate)?;
        let mut maps = Vec::new();
        let shared = !self.copies
            && format.code != Code::MJPG
            && matches!(self.kind, Kind::Hdmi(_))
            && self.share(&mut format)?;
        if !shared {
            format = self.device.set_format(Way::In, &wish)?;
            let count = self.device.request(Way::In, BUFFERS, false)?.min(32);
            for i in 0..count {
                maps.push(self.device.map(Way::In, i)?);
                self.device.queue(Way::In, i, Fill::Empty, false)?;
            }
        }
        let started = self.device.start(Way::In);
        self.stream = Some(Stream {
            format,
            maps,
            theirs: Vec::new(),
            due: 0,
            step: 1_000_000 / u64::from(rate.fps),
            last: Instant::now(),
            // Some receivers begin in the middle of a picture, and nothing says so.
            first: self.chain.is_some(),
        });
        started?;
        // A new encoder begins with a complete picture.
        self.wanted = true;
        Ok(())
    }

    /// Lets the input write directly into the memory of the encoder. The processor reads the memory of an input very slowly on some
    /// boards. `false` if these two cannot do it.
    fn share(&mut self, format: &mut Format) -> io::Result<bool> {
        let Some(Shared {
            memory,
            length,
            format: theirs,
        }) = self.encoder.shared()
        else {
            return Ok(false);
        };
        let wish = Format {
            stride: theirs.stride,
            size: theirs.size,
            ..*format
        };
        let try_it = || -> io::Result<Format> {
            let is = self.device.set_format(Way::In, &wish)?;
            if (is.width, is.height, is.stride) != (wish.width, wish.height, theirs.stride) {
                return Err(io::Error::other("other room behind each line"));
            }
            let count = self.device.request(Way::In, memory.len() as u32, true)?;
            for (i, fd) in (0..count).zip(memory) {
                self.device
                    .queue(Way::In, i, Fill::Into(fd.as_fd(), length), true)?;
            }
            // With fewer than two the input has nowhere to write while the encoder reads.
            if count < 2 {
                return Err(io::Error::other("too few buffers"));
            }
            Ok(is)
        };
        match try_it() {
            Ok(is) => {
                *format = is;
                Ok(true)
            }
            Err(e) => {
                gluur_core::log!("video: the input cannot write into the encoder's memory: {e}");
                self.copies = true;
                let _ = self.device.stop(Way::In);
                self.device.request(Way::In, 0, true)?;
                Ok(false)
            }
        }
    }

    /// Takes the newest picture of the input to the encoder.
    fn feed(&mut self) -> io::Result<()> {
        let Some(stream) = &mut self.stream else {
            return Ok(());
        };
        let foreign = stream.maps.is_empty();
        if foreign {
            // What the encoder has read can be written again.
            while let Some(i) = self.encoder.returned() {
                give(&self.device, self.encoder.as_ref(), i)?;
            }
        }
        // An older one that nobody took yet is worth nothing any more.
        let mut newest = None;
        while let Some(done) = self.device.dequeue(Way::In, foreign)? {
            stream.last = Instant::now();
            // Half a picture, for example at the start.
            let whole = !done.broken && !std::mem::take(&mut stream.first);
            let usable = whole && is_due(&mut stream.due, stream.step, done.time);
            let back = if usable {
                newest.replace(done)
            } else {
                Some(done)
            };
            if let Some(b) = back {
                if foreign {
                    give(&self.device, self.encoder.as_ref(), b.index)?;
                } else {
                    self.device.queue(Way::In, b.index, Fill::Empty, false)?;
                }
            }
        }
        let Some(done) = newest else { return Ok(()) };
        let start = Instant::now();
        let room = self.room.filter(|_| self.made.is_none_or(|t| start >= t));
        if let Some(room) = room {
            let scaled = match (&mut self.scaler, self.encoder.shared()) {
                (Some(s), Some(shared)) if foreign => {
                    s.begin(&shared, done.index, &stream.format, room)
                }
                _ => Err(io::ErrorKind::Unsupported.into()),
            };
            if let Err(e) = &scaled
                && let Some(mut s) = self.scaler.take_if(|_| foreign)
            {
                gluur_core::log!("video: the processor makes the small pictures: {e}");
                s.stop();
            }
            if foreign && scaled.is_err() && stream.theirs.is_empty() {
                let shared = self.encoder.shared();
                let maps = shared.map(|s| {
                    s.memory
                        .iter()
                        .map(|m| Map::of(m.as_fd(), s.length))
                        .collect()
                });
                match maps.unwrap_or(Ok(Vec::new())) {
                    Ok(maps) => stream.theirs = maps,
                    Err(e) => {
                        gluur_core::log!("video: no picture for the screen on the device: {e}");
                        self.room = None;
                    }
                }
            }
            let maps = if foreign {
                &stream.theirs
            } else {
                &stream.maps
            };
            if scaled.is_err()
                && let Some(map) = maps.get(done.index as usize)
            {
                let new = picture::small(map, &stream.format, room);
                self.small = new.or(self.small.take());
            }
            self.made = Some(start + SMALL.max((REST + 1) * start.elapsed()));
        }
        if foreign {
            return self.encoder.encode_shared(done.index, done.used, done.time);
        }
        let result = match stream.maps.get(done.index as usize) {
            None => Err(io::Error::other(
                "the input gave a buffer that does not exist",
            )),
            Some(map) => {
                let data = &map[..done.used.min(map.len())];
                if stream.format.code == Code::MJPG {
                    match self.jpeg.decode(data, &mut self.yuv) {
                        Ok(()) => {
                            if let Some(room) = room {
                                // Pictures of a stick are JPEG, and those have all values.
                                let colours = Colours {
                                    new: false,
                                    full: true,
                                };
                                self.small = self.yuv.small(room, colours);
                            }
                            self.encoder.encode(Raw::Ours(&self.yuv), done.time)
                        }
                        Err(e) => {
                            // Cheap sticks send a broken one now and then.
                            if e != self.complaint {
                                gluur_core::log!("video: left out a broken picture: {e}");
                                self.complaint = e;
                            }
                            Ok(false)
                        }
                    }
                } else {
                    let from = Raw::Device(data, &stream.format);
                    self.encoder.encode(from, done.time)
                }
            }
        };
        self.device.queue(Way::In, done.index, Fill::Empty, false)?;
        result.map(|_| ())
    }

    fn next(&mut self, timeout: Duration) -> io::Result<Option<Picture>> {
        let end = Instant::now() + timeout;
        loop {
            self.feed()?;
            while let Some(p) = self.encoder.take()? {
                // Pictures that went in before the wish are still coming out.
                if p.complete || !self.wanted {
                    self.wanted = false;
                    return Ok(Some(p));
                }
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let input = PollFlags::IN | PollFlags::PRI;
            let mut fds = vec![PollFd::from_borrowed_fd(self.device.fd(), input)];
            if let Some(fd) = self.encoder.fd() {
                fds.push(PollFd::from_borrowed_fd(fd, PollFlags::IN));
            }
            if let Some(c) = self.chain.as_ref().filter(|_| self.tells) {
                fds.push(PollFd::from_borrowed_fd(c.receiver.fd(), PollFlags::PRI));
            }
            let time = Timespec {
                tv_sec: left.as_secs() as i64,
                tv_nsec: left.subsec_nanos().into(),
            };
            match poll(&mut fds, Some(&time)) {
                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
            if fds.iter().any(|f| f.revents().contains(PollFlags::PRI)) {
                // The signal changed. The caller asks for it before the next picture.
                break;
            }
            let trouble = |f: &PollFd<'_>| f.revents().intersects(PollFlags::ERR | PollFlags::HUP);
            if fds.iter().any(trouble) {
                // Both also say so when they have nothing in their queues, for example while the encoder reads everything. So only
                // wait a little; `SILENCE` ends it if it stays so.
                std::thread::sleep(Duration::from_millis(5).min(left));
            }
        }
        if self
            .stream
            .as_ref()
            .is_some_and(|s| s.last.elapsed() > SILENCE)
        {
            return Err(io::Error::other("the input sends no pictures"));
        }
        Ok(None)
    }
}

/// Gives a buffer of the encoder back to the input.
fn give(device: &Device, encoder: &dyn Encoder, index: u32) -> io::Result<()> {
    let Shared { memory, length, .. } = encoder
        .shared()
        .ok_or_else(|| io::Error::other("the memory of the encoder is gone"))?;
    let fd = memory
        .get(index as usize)
        .ok_or_else(|| io::Error::other("a buffer that does not exist"))?;
    let fill = Fill::Into(fd.as_fd(), length);
    device.queue(Way::In, index, fill, true)
}

impl VideoSource for Video {
    fn signal(&mut self) -> Signal {
        self.look();
        let halves = self.timings.is_some_and(|t| t.is_interlaced());
        self.source.map_or(Signal::None, |(size, fps)| {
            let short = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
            if halves || !fits(size) {
                return Signal::Unusable(Mode {
                    why: if fits(size) { Why::Signal } else { Why::Size },
                    size: Some(Size::new(short(size.0), short(size.1))),
                    fps: short(fps),
                });
            }
            Signal::Active {
                width: short(size.0),
                height: short(size.1),
                fps: short(self.fps(fps)),
            }
        })
    }

    fn sent(&self) -> u16 {
        let fps = self.source.map_or(0, |(_, fps)| fps);
        u16::try_from(fps).unwrap_or(0)
    }

    fn next_picture(&mut self, complete: bool, timeout: Duration) -> io::Result<Option<Picture>> {
        // An input can say that there is no picture, or one that we cannot use. The page says which.
        if !matches!(self.signal(), Signal::Active { .. }) {
            std::thread::sleep(timeout);
            return Ok(None);
        }
        if self.stream.is_none() {
            if let Err(e) = self.begin() {
                self.halt();
                return Err(e);
            }
        } else if complete && !self.wanted {
            self.wanted = true;
            // An encoder that cannot do it starts anew.
            if self.encoder.complete().is_err() {
                self.halt();
                return Ok(None);
            }
        }
        let result = self.next(timeout);
        if result.is_err() {
            self.halt();
        }
        result
    }

    fn set_rate(&mut self, rate: Rate) {
        if rate != self.rate {
            self.rate = rate;
            self.halt();
        }
    }

    fn want_small(&mut self, room: Option<(u16, u16)>) {
        (self.room, self.small) = (room, None);
    }

    fn small(&mut self) -> Option<Small> {
        match self.scaler.as_mut().map(Scaler::take) {
            None | Some(Ok(None)) => {}
            Some(Ok(new)) => self.small = new,
            Some(Err(e)) => {
                gluur_core::log!("video: the processor makes the small pictures: {e}");
                self.scaler = None;
            }
        }
        self.small.take()
    }

    fn pause(&mut self) {
        self.halt();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_usual_sizes_fit_and_larger_ones_do_not() {
        for s in gluur_core::sizes::COMMON {
            assert!(fits((s.width.into(), s.height.into())), "{s}");
        }
        assert!(fits((1366, 768)) && fits((1080, 1920)));
        for large in [
            (1920, 1200),
            (2560, 1080),
            (2560, 1440),
            (3840, 2160),
            (0, 0),
        ] {
            assert!(!fits(large), "{large:?}");
        }
    }

    #[test]
    fn a_rate_measured_twice_is_the_same_and_another_one_is_not() {
        for (a, b) in [(60, 60), (60, 61), (59, 61), (30, 31), (0, 0)] {
            assert!(about(a, b) && about(b, a), "{a} {b}");
        }
        for (a, b) in [(24, 25), (25, 30), (30, 60), (50, 60), (60, 75), (0, 60)] {
            assert!(!about(a, b) && !about(b, a), "{a} {b}");
        }
    }

    #[test]
    fn leaves_out_pictures_evenly() {
        let count = |source: u64, wanted: u64| {
            let mut due = 0;
            // Two seconds, each picture up to 2 ms early or late.
            let times =
                (0..2 * source).map(|i| 5_000_000 + i * 1_000_000 / source + i * 7 % 4 * 1000);
            times
                .filter(|t| is_due(&mut due, 1_000_000 / wanted, *t))
                .count() as i64
        };
        for (source, wanted) in [(60, 30), (60, 10), (30, 30), (50, 30), (60, 60), (25, 10)] {
            let n = count(source, wanted);
            assert!((n - 2 * wanted as i64).abs() <= 1, "{source} {wanted}: {n}");
        }
        // Slower than wanted: all of them.
        assert_eq!(count(15, 30), 30);
    }
}
