//! The video pipeline: the order of the steps, and reading pictures.
//!
//! From nanokvm-go, rewritten in Rust for Gluur. Differences: the memory for the encoder lives as long as the
//! pipeline, so that everything that needs root happens once at the start; and pools of an earlier process are always freed.

use std::io;
use std::time::{Duration, Instant};

use gluur_core::board::VideoSource;
use gluur_core::sizes::{self, Next, Pace, Search, Seen};
use gluur_core::steps;
use gluur_core::video::{MAX_PICTURE, Picture, Rate, Signal};

use crate::counters::Counters;
use crate::kernel::{
    EMPTY_SLOT, EXISTS, Fail, Kernel, NO_MEMORY, NO_OBJECT, NOTHING_YET, Node, Part, Request,
    WAIT_ENDED,
};
use crate::layout::*;
use crate::{EncoderNode, Settings, Size, Trial, Usable};

/// Two blocks for the input and two for the encoder.
const BLOCKS: u32 = 2;
/// The encoder wastes bits on noise below these.
const LOWEST_QUANTISER: u32 = 20;
const LOWEST_QUANTISER_COMPLETE: u32 = 16;
/// The driver counts how often the pools were set up. More rounds than this mean that something else is wrong.
const ROUNDS: usize = 16;
/// Set up the encoder again after this many failures in a row.
const FAILURES: u32 = 90;

/// A picture for the encoder: brightness, then colour at half the height.
const fn picture_bytes(s: Size) -> u32 {
    s.width.next_multiple_of(64) * s.height * 3 / 2
}
/// The encoder reads whole rows of 16 lines, so it reads past the end of a picture with 1080 lines.
const fn block_bytes(s: Size) -> u32 {
    s.width.next_multiple_of(64) * s.height.next_multiple_of(16) * 3 / 2
}
const fn input_block_bytes(s: Size) -> u32 {
    s.width.next_multiple_of(64) * s.height.next_multiple_of(32) * 2
}
const fn encoder_buffer(s: Size) -> u32 {
    (s.width * s.height / 2).next_multiple_of(1024)
}

const INPUT_TO_SCALER: (End, End) = (End(INPUT, 0), End(SCALER, 0));
const SCALER_TO_ENCODER: (End, End) = (End(SCALER, 0), End(ENCODER, 0));

type Done = Result<(), Fail>;

/// Kernel requests with their arguments.
struct Calls(Box<dyn Kernel>);

impl Calls {
    fn plain(&mut self, r: Request) -> Done {
        self.0.call(r, &mut [])
    }

    fn one(&mut self, r: Request, bytes: &mut [u8]) -> Done {
        self.0.call(r, &mut [Part { at: 0, bytes }])
    }

    /// A request whose argument names further data, by its address at `at`.
    fn two(&mut self, r: Request, first: &mut [u8], at: usize, second: &mut [u8]) -> Done {
        self.0.call(
            r,
            &mut [
                Part {
                    at: 0,
                    bytes: first,
                },
                Part { at, bytes: second },
            ],
        )
    }

    fn pools(&mut self, what: u32, data: &mut [u8]) -> Done {
        self.two(POOLS, &mut command(what, 0), 8, data)
    }

    fn pools_plain(&mut self, what: u32, value: u32) -> Done {
        self.one(POOLS, &mut command(what, value.into()))
    }

    fn input(&mut self, s: InputStep, data: Option<&mut [u8]>) -> Done {
        let mut step = input_step(s);
        match data {
            Some(d) => self.two(VI_SET, &mut step, VI_STEP_DATA, d),
            None => self.one(VI_SET, &mut step),
        }
    }

    fn bind(&mut self, connect: bool, (from, to): (End, End)) -> Done {
        self.one(SYS_BIND, &mut bind(connect, from, to))
    }

    /// Requests that need only the number of the scaler (always 0) and its output.
    fn scaler(&mut self, r: Request, output: u8) -> Done {
        let mut b = [0; 8];
        b[4] = output;
        self.one(r, &mut b[..r.size])
    }

    fn scaler_pool(&mut self, r: Request, pool: u32) -> Done {
        let mut b = [0; 12];
        put32(&mut b, 8, pool);
        self.one(r, &mut b)
    }

    /// The capture device comes last, some time after capture stopped. s6-capture-stop.md, 5.3: a precaution, not tested.
    fn close_capture(&mut self) {
        for n in [Node::Mipi, Node::Vpss, Node::Sys, Node::Base] {
            self.0.close(n);
        }
        std::thread::sleep(SETTLE);
        self.0.close(Node::Vi);
    }

    fn open_capture(&mut self) -> Done {
        Node::CAPTURE.into_iter().try_for_each(|n| self.0.open(n))
    }
}

/// The running encoder.
struct Encoder {
    /// Pictures per second from the computer that the scaler was set up for.
    from: u32,
    /// Only a complete picture may come next.
    need_complete: bool,
    failures: u32,
}

/// From each start of the encoder to the first request for a picture or its stop. At least 50 ms: s9-encoder-start.md, 3. Without the right
/// to raise priorities, the worker in the kernel may otherwise never begin, and then a stop waits without end. This makes that unlikely
/// and does not rule it out, so it is longer than it must be.
pub(crate) const WORKER: Duration = Duration::from_millis(100);
const _: () = assert!(WORKER.as_millis() >= 50);
/// From the end of capture to the close of its device. At least 50 ms: s6-capture-stop.md, 5.3.
const SETTLE: Duration = Duration::from_millis(if cfg!(test) { 1 } else { 200 });
/// Wait at most this long for the first complete picture before capture stops. To stop during that picture may be able to stall the
/// chip. s6-capture-stop.md, 3 and 5.1: likely, not proven.
const FIRST: Duration = Duration::from_millis(if cfg!(test) { 60 } else { 2000 });

/// The driver measures the size, so what it says counts at once.
const PACE: Pace = Pace {
    steady: Duration::ZERO,
    ..Pace::BOARD
};

pub struct Video {
    k: Calls,
    settings: Settings,
    counters: Counters,
    /// The size that everything here is set up for. It stays the same until the process ends.
    size: Size,
    search: Search,
    /// No encoder comes after this one.
    ending: bool,
    /// Something may have to be taken down.
    up: bool,
    /// Capture was started and not stopped.
    capturing: bool,
    /// When that was.
    since: Option<Instant>,
    pool: Option<u32>,
    encoder: Option<Encoder>,
    began: Instant,
}

impl Video {
    pub(crate) fn new(
        kernel: Box<dyn Kernel>,
        settings: Settings,
        usable: Usable,
        counters: Counters,
    ) -> Result<Self, Fail> {
        let start = settings.start.unwrap_or(usable.list[0].into());
        if !usable.takes(start.size) {
            let text = format!("{} does not work with this capture driver", start.size);
            return Err(Fail::Io("size", io::Error::other(text)));
        }
        gluur_core::log!("video: set up for {}", start.size);
        let mut v = Video {
            k: Calls(kernel),
            settings,
            counters,
            size: start.size.into(),
            search: Search::new(usable.list, start, PACE).with_others(usable.step),
            ending: false,
            up: false,
            capturing: false,
            since: None,
            pool: None,
            encoder: None,
            began: Instant::now(),
        };
        v.k.open_capture()?;
        v.clean_up()?;
        v.bring_up()?;
        Ok(v)
    }

    /// Only for tests: capture belongs to another process.
    pub(crate) fn only_encoder(
        kernel: Box<dyn Kernel>,
        settings: Settings,
        pool: u32,
    ) -> Result<Self, Fail> {
        let mut v = Video {
            k: Calls(kernel),
            settings,
            counters: Counters::default(),
            size: sizes::COMMON[0].into(),
            search: Search::new(
                sizes::COMMON[..1].into(),
                sizes::COMMON[0].into(),
                Pace::BOARD,
            ),
            ending: false,
            up: false,
            capturing: false,
            since: None,
            pool: Some(pool),
            encoder: None,
            began: Instant::now(),
        };
        for n in [Node::Sys, Node::Vpss, Node::Encoder] {
            v.k.0.open(n)?;
        }
        if v.remove_old_encoder()? {
            let _ = v.k.scaler(OUT_DISABLE, 0);
            let _ = v.k.scaler_pool(OUT_DETACH, pool);
        }
        Ok(v)
    }

    pub fn pool(&self) -> Option<u32> {
        self.pool
    }

    /// 0 without a signal, or before it was measured.
    pub fn pictures_per_second(&self) -> u32 {
        self.counters.fps()
    }

    /// An encoder may be left of a process that was killed. Returns whether there was one.
    fn remove_old_encoder(&mut self) -> Result<bool, Fail> {
        match self.k.one(ENC_GET_SETTINGS, &mut [0; 112]) {
            Ok(()) => {
                gluur_core::log!("video: removing an encoder that was left behind");
                let _ = self.k.bind(false, SCALER_TO_ENCODER);
                self.destroy_encoder();
                Ok(true)
            }
            Err(f) if matches!(f.number(), Some(NO_OBJECT | EMPTY_SLOT)) => Ok(false),
            Err(f) => Err(f),
        }
    }

    /// Takes down what an earlier process left when it was killed.
    fn clean_up(&mut self) -> Done {
        self.k.0.open(Node::Encoder)?;
        self.remove_old_encoder()?;
        if self.settings.trial.node == EncoderNode::Reopen {
            self.k.0.close(Node::Encoder);
        }
        match self.k.0.has_pools() {
            Some(false) => return Ok(()),
            Some(true) => {}
            None => return Err(Fail::Io("/proc/cvitek/vb", io::ErrorKind::NotFound.into())),
        }
        gluur_core::log!("video: removing memory pools that were left behind");
        // First everything that may still write to them. Most of these do not exist, and that is fine.
        for output in 0..2 {
            let channel = u32::from(output);
            let _ = self
                .k
                .bind(false, (End(SCALER, channel), End(ENCODER, channel)));
            let _ = self.k.scaler(OUT_DISABLE, output);
        }
        // Nobody knows whether capture was stopped before, so this may be a second time. s6-capture-stop.md, 5.5 allows it here.
        self.capturing = true;
        self.stop_capture();
        for _ in 0..ROUNDS {
            self.k.pools_plain(POOL_RELEASE_ALL, 0)?;
            if self.k.0.has_pools() != Some(true) {
                break;
            }
        }
        // The old connections to the drivers do not work any more after this.
        self.k.close_capture();
        std::thread::sleep(SETTLE);
        self.k.open_capture()
    }

    fn stop_capture(&mut self) {
        let _ = self.k.bind(false, INPUT_TO_SCALER);
        // Only once for each start.
        if std::mem::take(&mut self.capturing) {
            let _ = self.k.input(VI_DISABLE_CHANNEL, None);
        }
        let _ = self.k.scaler(GROUP_STOP, 0);
        let _ = self.k.scaler(GROUP_DESTROY, 0);
    }

    /// Whether a complete picture was captured since the start.
    pub fn captured(&self) -> bool {
        self.counters.captured()
    }

    fn wait_for_first_picture(&mut self) {
        if !self.capturing || self.captured() {
            return;
        }
        steps::note("wait for a complete picture before capture stops");
        // If the role failed early, nothing reads them yet.
        self.counters.start();
        // When capture runs for longer than any first picture took, this wait has been done already.
        let long = self
            .since
            .map_or(FIRST, |b| (2 * FIRST).saturating_sub(b.elapsed()));
        let end = Instant::now() + FIRST.min(long);
        while !self.captured() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        steps::note(if self.captured() {
            "it came"
        } else {
            "none came"
        });
    }

    fn bring_up(&mut self) -> Done {
        self.counters.begin();
        let size = self.size;
        let k = &mut self.k;
        let common = pool(input_block_bytes(size), BLOCKS, "gluur_input");
        k.pools(POOL_CONFIG, &mut common_pools(&common))?;
        // The driver ignores new settings, without an error, while old pools exist.
        let mut now = [0; POOL_CONFIGS];
        k.pools(POOL_READ_CONFIG, &mut now)?;
        if get32(&now, 0) != 1 || now[8..17] != common[..9] {
            return Err(Fail::Io(
                "memory pools",
                io::Error::other("old pools are still there; restart the device"),
            ));
        }
        k.pools_plain(POOL_INIT, 0)?;
        // From here on, dropping this takes everything down again.
        self.up = true;

        let mut ready = command(SYS_IS_READY, 0);
        k.one(SYS_GET, &mut ready)?;
        if get64(&ready, 8) == 0 {
            k.two(SYS_SET, &mut command(SYS_INPUT_MODE, 0), 8, &mut [0; 24])?;
            k.two(SYS_SET, &mut command(SYS_SCALER_MODE, 0), 8, &mut [0; 12])?;
            k.one(SYS_SET, &mut command(SYS_SET_READY, 1))?;
        }

        let create = k.one(GROUP_CREATE, &mut scaler(size));
        if create.as_ref().is_err_and(|f| f.number() == Some(EXISTS)) {
            let _ = k.scaler(GROUP_STOP, 0);
            k.scaler(GROUP_DESTROY, 0)?;
            k.close_capture();
            std::thread::sleep(SETTLE);
            k.open_capture()?;
            k.one(GROUP_CREATE, &mut scaler(size))?;
        } else {
            create?;
        }
        k.scaler(GROUP_RESET, 0)?;
        k.scaler(GROUP_START, 0)?;
        k.bind(true, INPUT_TO_SCALER)?;

        k.input(VI_DEVICE, Some(&mut input_device(size)))?;
        k.input(VI_ENABLE_DEVICE, None)?;
        for r in MIPI {
            if r.size == 4 {
                k.one(r, &mut [0; 4])?;
            } else {
                k.one(r, &mut receiver(&self.settings.receiver))?;
            }
        }
        // They may be right already, so go on: without them there are just no pictures.
        if let Err(f) = k.0.set_pins() {
            gluur_core::log!("video: {f}");
        }
        k.input(VI_CREATE_PIPE, Some(&mut input_pipe(size)))?;
        k.input(VI_START_PIPE, None)?;
        k.two(
            VI_SET,
            &mut input_control(VI_SOURCE),
            VI_CONTROL_DATA,
            &mut input_source(size),
        )?;
        k.input(VI_CHANNEL, Some(&mut input_channel(size)))?;
        // This also makes the driver use the source settings from above.
        k.one(VI_GET, &mut input_control(VI_BUFFER_SIZE))?;
        self.capturing = true;
        self.since = Some(Instant::now());
        k.input(VI_ENABLE_CHANNEL, None)?;

        let mut p = pool(block_bytes(size), BLOCKS, "gluur_h264");
        k.pools(POOL_CREATE, &mut p)?;
        let (number, address) = pool_result(&p);
        self.pool = Some(number);
        // The encoder also reads the lines past the end of the picture. Without this they would hold old memory.
        let (picture, block) = (picture_bytes(size), block_bytes(size));
        // There are none when the height is a multiple of 16.
        if block > picture {
            for i in 0..BLOCKS {
                let at = address + u64::from(i * block + picture);
                k.0.fill(at, (block - picture) as usize, 0x80)?;
            }
        }
        Ok(())
    }

    fn start_encoder(&mut self) -> Done {
        let Settings {
            fps, kbps, group, ..
        } = self.settings;
        // Before the first measurement: most computers send 60.
        let from = Some(self.counters.fps()).filter(|n| *n > 0).unwrap_or(60);
        let to = fps.min(from);
        let pool = self
            .pool
            .ok_or(Fail::Io("encoder", io::ErrorKind::NotConnected.into()))?;
        let size = self.size;
        let k = &mut self.k;
        k.one(OUT_SET, &mut scaler_output(size, from, to))?;
        k.scaler_pool(OUT_ATTACH, pool)?;
        self.encoder = Some(Encoder {
            from,
            need_complete: true,
            failures: 0,
        });
        k.scaler(OUT_ENABLE, 0)?;
        if self.settings.trial.node == EncoderNode::Reopen {
            k.0.open(Node::Encoder)?;
        }
        k.one(
            ENC_CREATE,
            &mut encoder_settings(size, encoder_buffer(size), group, to, kbps),
        )?;
        let mut vui = [0; 28];
        k.one(ENC_GET_VUI, &mut vui)?;
        set_timing(&mut vui, to);
        k.one(ENC_SET_VUI, &mut vui)?;
        // Only before the first start does the encoder use this.
        let mut rate = [0; 292];
        k.one(ENC_GET_RATE, &mut rate)?;
        set_lowest_quantiser(&mut rate, LOWEST_QUANTISER, LOWEST_QUANTISER_COMPLETE);
        k.one(ENC_SET_RATE, &mut rate)?;
        k.bind(true, SCALER_TO_ENCODER)?;
        let started = k.one(ENC_START, &mut (-1i32).to_le_bytes());
        // Also after an error: what follows then is a stop.
        std::thread::sleep(WORKER);
        started
    }

    fn destroy_encoder(&mut self) {
        let _ = self.k.plain(ENC_STOP);
        let _ = self.k.plain(ENC_RESET);
        let _ = self.k.plain(ENC_DESTROY);
        match self.settings.trial.node {
            EncoderNode::Reopen => self.k.0.close(Node::Encoder),
            EncoderNode::Keep if self.ending => self.k.0.close(Node::Encoder),
            _ => {}
        }
    }

    /// Undoes `start_encoder`, also when that stopped half-way.
    fn stop_encoder(&mut self) {
        if self.encoder.take().is_none() {
            return;
        }
        let _ = self.k.bind(false, SCALER_TO_ENCODER);
        self.destroy_encoder();
        let _ = self.k.scaler(OUT_DISABLE, 0);
        if let Some(p) = self.pool {
            let _ = self.k.scaler_pool(OUT_DETACH, p);
        }
    }

    /// Waits for the next picture and copies it. `None`: there was none in time.
    fn read(&mut self, timeout: Duration) -> Result<Option<Picture>, Fail> {
        let mut packs = [0; PACKS * PACK];
        let mut picture = [0; PICTURE];
        let mut request = [0; 16];
        put32(&mut picture, 8, PACKS as u32);
        put32(&mut request, 8, timeout.as_millis().clamp(1, 1000) as u32);
        let got = self.k.0.call(
            ENC_GET_PICTURE,
            &mut [
                Part {
                    at: 0,
                    bytes: &mut request,
                },
                Part {
                    at: 0,
                    bytes: &mut picture,
                },
                Part {
                    at: 0,
                    bytes: &mut packs,
                },
            ],
        );
        match got {
            Ok(()) => {}
            // These may come at once instead of at the end of the wait.
            Err(f)
                if matches!(
                    f.number(),
                    None | Some(NOTHING_YET | WAIT_ENDED | NO_MEMORY)
                ) =>
            {
                std::thread::sleep(Duration::from_millis(5));
                return Ok(None);
            }
            Err(f) => return Err(f),
        }
        let time = self.began.elapsed().as_micros() as u64;
        let count = (get32(&picture, 8) as usize).min(PACKS);
        let copied = self.copy(&packs[..count * PACK]);
        // Every picture has to be released, whatever happened with it, or the encoder waits forever.
        let released = self.k.one(ENC_RELEASE_PICTURE, &mut picture);
        let (complete, data) = copied?;
        released?;
        Ok(Some(Picture {
            complete,
            time,
            data,
        }))
    }

    fn copy(&mut self, packs: &[u8]) -> Result<(bool, Vec<u8>), Fail> {
        let bad = || Fail::Io("get picture", io::ErrorKind::InvalidData.into());
        let packs: Option<Vec<Pack>> = packs.chunks(PACK).map(pack).collect();
        let packs = packs.ok_or_else(bad)?;
        let size: usize = packs.iter().map(|p| p.length).sum();
        if size > MAX_PICTURE {
            return Err(bad());
        }
        let mut data = Vec::with_capacity(size);
        for p in packs.iter().filter(|p| p.length > 0) {
            self.k.0.copy(p.address, p.length, &mut data)?;
        }
        Ok((packs.iter().any(|p| p.kind == COMPLETE), data))
    }

    fn next(&mut self, complete: bool, timeout: Duration) -> Result<Option<Picture>, Fail> {
        // The computer changed its picture rate: the scaler would pass on too many or too few.
        // Small differences are measuring errors.
        let now = self.counters.fps();
        if self
            .encoder
            .as_ref()
            .is_some_and(|e| now > 0 && 10 * now.abs_diff(e.from) > e.from)
        {
            self.stop_encoder();
        }
        if self.encoder.is_none() {
            // It begins with a complete picture anyway.
            if let Err(f) = self.start_encoder() {
                self.stop_encoder();
                return Err(f);
            }
        } else if complete {
            self.want_complete()?;
        }
        // The start of the encoder does not count.
        let end = Instant::now() + timeout;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            let got = self.read(left);
            let Some(e) = &mut self.encoder else {
                return Ok(None);
            };
            match got {
                Ok(None) => return Ok(None),
                Ok(Some(p)) => {
                    self.counters.set_captured();
                    e.failures = 0;
                    if p.data.is_empty() {
                        // It did not fit into the memory of the encoder. The pictures after it depend on it.
                        self.want_complete()?;
                    } else if p.complete || !e.need_complete {
                        e.need_complete = false;
                        return Ok(Some(p));
                    }
                }
                Err(f) => {
                    e.failures += 1;
                    let lost = matches!(f.number(), Some(NO_OBJECT | EMPTY_SLOT));
                    if lost || e.failures > FAILURES {
                        gluur_core::log!("video: starting the encoder again: {f}");
                        self.stop_encoder();
                        return Ok(None);
                    }
                    self.want_complete()?;
                }
            }
        }
    }

    fn want_complete(&mut self) -> Done {
        if let Some(e) = &mut self.encoder {
            e.need_complete = true;
        }
        self.k.one(ENC_COMPLETE, &mut [1])
    }
}

impl VideoSource for Video {
    fn confined(&mut self) {
        self.counters.start();
    }

    fn signal(&mut self) -> Signal {
        match self.counters.fps() {
            // The first measurement takes some seconds.
            0 if !self.counters.measured() => Signal::Unknown,
            0 => match self.search.unusable() {
                Some(size) => Signal::Unusable(size.into()),
                // We are looking for its size.
                None if self.counters.starts() => Signal::Unknown,
                None => Signal::None,
            },
            fps => Signal::Active {
                width: self.size.width as u16,
                height: self.size.height as u16,
                fps: fps.min(self.settings.fps) as u16,
            },
        }
    }

    fn start_again(&mut self) -> Option<Next> {
        if !self.counters.measured() {
            return None;
        }
        let told = self.counters.source();
        let seen = Seen {
            starts: self.counters.starts(),
            pictures: self.counters.fps() > 0 || self.counters.arrive(),
            // One that nobody expects must be seen twice.
            told: told
                .filter(|s| s.twice || self.search.expects(s.size))
                .map(|s| s.size),
        };
        self.search.look(seen, true, Instant::now())
    }

    fn next_picture(&mut self, complete: bool, timeout: Duration) -> io::Result<Option<Picture>> {
        Ok(self.next(complete, timeout)?)
    }

    /// The encoder takes these only when it is created, so the next picture starts a new one. Capture goes on.
    fn set_rate(&mut self, Rate { fps, kbps, group }: Rate) {
        let s = &mut self.settings;
        if (s.fps, s.kbps, s.group) != (fps, kbps, group) {
            (s.fps, s.kbps, s.group) = (fps, kbps, group);
            self.stop_encoder();
        }
    }

    fn pause(&mut self) {
        self.stop_encoder();
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        let Trial { hasty, early, .. } = self.settings.trial;
        if hasty {
            self.counters.leave();
        } else if !early {
            self.wait_for_first_picture();
        }
        self.ending = true;
        self.stop_encoder();
        // If there was no encoder now. The memory pools go away after this.
        if self.settings.trial.node != EncoderNode::KeepToExit {
            self.k.0.close(Node::Encoder);
        }
        if self.up {
            if let Some(p) = self.pool {
                let _ = self.k.pools_plain(POOL_DESTROY, p);
            }
            self.stop_capture();
            let _ = self.k.pools_plain(POOL_RELEASE_ALL, 0);
        }
        // The rest of a read can take a second. Capture does not wait for that, only the close of its device.
        if !hasty {
            self.counters.stop();
        }
        if hasty {
            for n in Node::CAPTURE {
                self.k.0.close(n);
            }
        }
        self.k.close_capture();
    }
}

#[cfg(test)]
mod tests;
