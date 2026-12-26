//! H.264 from a chip behind a video device with two directions, as the kernel describes it in "Memory-to-Memory Stateful Video Encoder
//! Interface". The Raspberry Pi 4 has one.

use std::collections::VecDeque;
use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};

use gluur_core::video::{Picture, Rate};

use crate::node::{Code, Fill, Format, Map, Node, Way};
use crate::picture::{self, Yuv};

const BITRATE_MODE: u32 = 0x0099_09ce;
const BITRATE: u32 = 0x0099_09cf;
const B_PICTURES: u32 = 0x0099_09ca;
const GROUP: u32 = 0x0099_09cb;
const HEADER_MODE: u32 = 0x0099_09d8;
const REPEAT_HEADERS: u32 = 0x0099_09e2;
const COMPLETE_NOW: u32 = 0x0099_09e5;
const INTRA_PERIOD: u32 = 0x0099_0a66;
const COARSEST: u32 = 0x0099_0a62;
const LEVEL: u32 = 0x0099_0a67;
const PROFILE: u32 = 0x0099_0a6b;

const PROFILE_MAIN: i32 = 2;
const LEVEL_4_0: i32 = 11;
const LEVEL_4_2: i32 = 13;

/// Pictures that wait for the encoder. More of them would only make everything later.
const INPUTS: u32 = 4;
const OUTPUTS: u32 = 4;

/// A picture for an encoder.
pub enum Raw<'a> {
    Device(&'a [u8], &'a Format),
    Ours(&'a Yuv),
}

/// The memory of an encoder, for the device that writes pictures into it.
pub struct Shared<'a> {
    pub memory: &'a [OwnedFd],
    /// The bytes in each of them.
    pub length: usize,
    pub format: Format,
}

/// Makes a stream of H.264 from pictures.
pub trait Encoder {
    /// The formats that it takes, besides `YU12` from our own memory.
    fn takes(&self) -> Vec<Code>;

    /// Starts for pictures like this. The first one becomes complete.
    fn start(&mut self, from: &Format, rate: Rate) -> io::Result<()>;

    /// Buffers of the encoder into which a capture device can write, with their layout, if there can be any.
    fn shared(&self) -> Option<Shared<'_>> {
        None
    }

    /// The buffer with this index was filled by the capture device. It comes back through `returned`.
    fn encode_shared(&mut self, _index: u32, _used: usize, _time: u64) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn returned(&mut self) -> Option<u32> {
        None
    }

    /// `false`: it has too much to do, and the picture is left out.
    fn encode(&mut self, from: Raw<'_>, time: u64) -> io::Result<bool>;

    /// The next picture of the stream, if one is ready.
    fn take(&mut self) -> io::Result<Option<Picture>>;

    /// The next picture that goes in becomes complete.
    fn complete(&mut self) -> io::Result<()>;

    /// Something to wait for until `take` or `returned` has something.
    fn fd(&self) -> Option<BorrowedFd<'_>> {
        None
    }

    fn stop(&mut self);
}

/// How coarse pictures may become.
///
/// The encoder of the Raspberry Pi 4 starts with a coarse picture and then leaves a still screen as it is, up to 16 of 255 steps too dark
/// or too bright, although it could use many more bits. A limit makes it do better, but with a fixed one a film needs far more bits than
/// it may. So the limit gets stricter while little happens, and goes away when much happens.
struct Limit {
    now: i32,
    /// Bytes for each picture at the wanted bit rate.
    budget: usize,
    /// Of the last pictures, the newest counts most.
    mean: usize,
}

const NONE: i32 = 51;
const STRICTEST: i32 = 24;

impl Limit {
    fn new(rate: Rate) -> Self {
        Limit {
            now: NONE,
            budget: (rate.kbps as usize * 125 / rate.fps.max(1) as usize).max(1),
            mean: 0,
        }
    }

    /// Notes the size of a picture. Returns the new limit if it changed.
    fn note(&mut self, size: usize) -> Option<i32> {
        self.mean = (3 * self.mean + size) / 4;
        let before = self.now;
        if size > 2 * self.budget || self.mean > self.budget {
            self.now = NONE;
        } else if self.mean < self.budget / 3 {
            self.now = (self.now - 3).max(STRICTEST);
        }
        (self.now != before).then_some(self.now)
    }
}

#[derive(Default)]
struct Run {
    format: Format,
    inputs: Vec<Map>,
    exported: Vec<OwnedFd>,
    free: Vec<u32>,
    outputs: Vec<Map>,
    /// Buffers that the capture device can fill again.
    back: VecDeque<u32>,
    shared: bool,
    limit: Option<Limit>,
}

pub struct Chip<N> {
    node: N,
    run: Option<Run>,
    /// The parameter sets, if the encoder gives them only once.
    sets: Vec<u8>,
}

/// The kinds of the parts of a stream with start codes.
fn kinds(data: &[u8]) -> impl Iterator<Item = u8> {
    data.windows(4)
        .filter(|w| w[..3] == [0, 0, 1])
        .map(|w| w[3] & 31)
}

const SETS: [u8; 2] = [7, 8];

impl<N: Node> Chip<N> {
    pub fn new(node: N) -> Self {
        Chip {
            node,
            run: None,
            sets: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn node(&self) -> &N {
        &self.node
    }

    /// Whether this is an encoder for us, and not a decoder or a scaler.
    pub fn is_one(node: &N) -> bool {
        node.formats(Way::In).contains(&Code::H264) && Self::ours(node).is_some()
    }

    /// What it takes from our own memory.
    fn ours(node: &N) -> Option<Code> {
        let takes = node.formats(Way::Out);
        [Code::YU12, Code::NV12]
            .into_iter()
            .find(|c| takes.contains(c))
    }

    fn settings(&self, f: &Format, rate: Rate) {
        let n = &self.node;
        let blocks = f.width.div_ceil(16) * f.height.div_ceil(16) * rate.fps;
        let level = if blocks > 245_760 {
            LEVEL_4_2
        } else {
            LEVEL_4_0
        };
        let group = i32::try_from(rate.group).unwrap_or(i32::MAX);
        // Not every encoder knows all of them, and each has something that works without.
        for (id, value) in [
            (BITRATE_MODE, 0),
            (B_PICTURES, 0),
            (HEADER_MODE, 1),
            (REPEAT_HEADERS, 1),
            (PROFILE, PROFILE_MAIN),
            (LEVEL, level),
            (COARSEST, NONE),
            (GROUP, group),
            (INTRA_PERIOD, group),
        ] {
            let _ = n.set_control(id, value);
        }
        // Without this one a slow network gets too much.
        let bits = i32::try_from(rate.kbps.saturating_mul(1000)).unwrap_or(i32::MAX);
        if let Err(e) = n.set_control(BITRATE, bits) {
            gluur_core::log!("video: the encoder takes no bit rate: {e}");
        }
        if let Err(e) = n.set_interval(Way::Out, rate.fps) {
            gluur_core::log!("video: the encoder takes no picture rate: {e}");
        }
    }

    fn prepare(&mut self, from: &Format, rate: Rate) -> io::Result<Run> {
        let n = &self.node;
        let mut from = *from;
        if from.code == Code::YU12 {
            // Some take the colours only in pairs. `Yuv` can write both.
            from.code = Self::ours(n).unwrap_or(from.code);
        }
        // First the stream, because that can change what goes in.
        n.set_format(
            Way::In,
            &Format {
                code: Code::H264,
                width: from.width,
                height: from.height,
                size: (from.width * from.height / 2).max(512 * 1024),
                ..Format::default()
            },
        )?;
        let format = n.set_format(Way::Out, &Format { size: 0, ..from })?;
        if format.width < from.width || format.height < from.height {
            return Err(io::Error::other(format!(
                "the encoder does not take {}x{}",
                from.width, from.height
            )));
        }
        if (format.width, format.height) != (from.width, from.height)
            && let Err(e) = n.crop(from.width, from.height)
        {
            gluur_core::log!(
                "video: the picture has an edge, because the encoder cuts none off: {e}"
            );
        }
        self.settings(&from, rate);
        let count = n.request(Way::Out, INPUTS, false)?.min(32);
        let map = |way, count| (0..count).map(|i| n.map(way, i)).collect::<io::Result<_>>();
        let mut run = Run {
            format,
            inputs: map(Way::Out, count)?,
            free: (0..count).collect(),
            limit: Some(Limit::new(rate)),
            ..Run::default()
        };
        // Not every driver can share its memory.
        run.exported = (0..count)
            .map(|i| n.export(Way::Out, i))
            .collect::<io::Result<_>>()
            .unwrap_or_default();
        let count = n.request(Way::In, OUTPUTS, false)?.min(32);
        run.outputs = map(Way::In, count)?;
        for i in 0..count {
            n.queue(Way::In, i, Fill::Empty, false)?;
        }
        n.start(Way::Out)?;
        n.start(Way::In)?;
        Ok(run)
    }

    /// Takes back what the encoder has read.
    fn collect(&mut self) -> io::Result<()> {
        let Some(run) = &mut self.run else {
            return Ok(());
        };
        while let Some(done) = self.node.dequeue(Way::Out, false)? {
            if run.shared {
                run.back.push_back(done.index);
            } else {
                run.free.push(done.index);
            }
        }
        Ok(())
    }
}

fn not_running() -> io::Error {
    io::Error::other("the encoder does not run")
}

impl<N: Node> Encoder for Chip<N> {
    fn takes(&self) -> Vec<Code> {
        self.node.formats(Way::Out)
    }

    fn start(&mut self, from: &Format, rate: Rate) -> io::Result<()> {
        self.stop();
        self.sets.clear();
        match self.prepare(from, rate) {
            Ok(run) => {
                self.run = Some(run);
                Ok(())
            }
            Err(e) => {
                self.stop();
                Err(io::Error::new(e.kind(), format!("encoder: {e}")))
            }
        }
    }

    fn shared(&self) -> Option<Shared<'_>> {
        let run = self.run.as_ref()?;
        (!run.exported.is_empty()).then_some(Shared {
            memory: &run.exported,
            length: run.inputs.first()?.len(),
            format: run.format,
        })
    }

    fn encode_shared(&mut self, index: u32, used: usize, time: u64) -> io::Result<()> {
        let run = self.run.as_mut().ok_or_else(not_running)?;
        run.shared = true;
        self.node
            .queue(Way::Out, index, Fill::Full(used, time), false)
    }

    fn returned(&mut self) -> Option<u32> {
        self.run.as_mut()?.back.pop_front()
    }

    fn encode(&mut self, from: Raw<'_>, time: u64) -> io::Result<bool> {
        self.collect()?;
        let run = self.run.as_mut().ok_or_else(not_running)?;
        let Some(index) = run.free.pop() else {
            return Ok(false);
        };
        let (to, f) = (&mut run.inputs[index as usize], &run.format);
        let fits = match from {
            Raw::Device(b, from) => picture::copy_packed(b, from, to, f),
            Raw::Ours(yuv) => yuv.write(to, f),
        };
        if !fits {
            run.free.push(index);
            return Err(io::Error::other(
                "the picture does not fit into the encoder",
            ));
        }
        let used = if f.size == 0 {
            to.len()
        } else {
            to.len().min(f.size as usize)
        };
        self.node
            .queue(Way::Out, index, Fill::Full(used, time), false)?;
        Ok(true)
    }

    fn take(&mut self) -> io::Result<Option<Picture>> {
        self.collect()?;
        let Some(run) = &mut self.run else {
            return Ok(None);
        };
        while let Some(done) = self.node.dequeue(Way::In, false)? {
            let from = run
                .outputs
                .get(done.index as usize)
                .and_then(|m| m.get(..done.used))
                .ok_or_else(|| io::Error::other("the encoder gave a buffer that does not exist"))?;
            let picture = (!done.broken && !from.is_empty()).then(|| from.to_vec());
            self.node.queue(Way::In, done.index, Fill::Empty, false)?;
            let Some(mut data) = picture else {
                if done.broken {
                    return Err(io::Error::other("the encoder failed at a picture"));
                }
                continue;
            };
            let has = |k: u8| kinds(&data).any(|n| n == k);
            let (complete, content) = (has(5), has(1) || has(5));
            if !content {
                // The parameter sets alone. They belong in front of each complete picture.
                if kinds(&data).any(|k| SETS.contains(&k)) {
                    self.sets = data;
                }
                continue;
            }
            // A complete picture is large in any case.
            if !complete
                && let Some(limit) = &mut run.limit
                && let Some(new) = limit.note(data.len())
                && self.node.set_control(COARSEST, new).is_err()
            {
                // This one has no such limit.
                run.limit = None;
            }
            if complete && !has(SETS[0]) {
                data.splice(0..0, self.sets.iter().copied());
            }
            return Ok(Some(Picture {
                complete,
                time: done.time,
                data,
            }));
        }
        Ok(None)
    }

    fn complete(&mut self) -> io::Result<()> {
        self.node.set_control(COMPLETE_NOW, 1)
    }

    fn fd(&self) -> Option<BorrowedFd<'_>> {
        self.run.is_some().then(|| self.node.fd())
    }

    fn stop(&mut self) {
        // Also after half a start.
        self.run = None;
        for way in [Way::Out, Way::In] {
            let _ = self.node.stop(way);
            let _ = self.node.request(way, 0, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_follows_what_happens() {
        // 12.5 kB for each picture.
        let mut l = Limit::new(Rate {
            fps: 30,
            kbps: 3000,
            group: 60,
        });
        for _ in 0..9 {
            l.note(100);
        }
        assert_eq!(l.now, STRICTEST);
        assert_eq!(l.note(100), None);
        // One picture with much in it is enough.
        assert_eq!(l.note(30_000), Some(NONE));
        // At the wanted rate it stays without a limit.
        for _ in 0..100 {
            assert_eq!(l.note(12_000), None);
        }
        // Slowly more, too.
        for _ in 0..30 {
            l.note(1000);
        }
        assert_eq!(l.now, STRICTEST);
        for _ in 0..30 {
            l.note(14_000);
        }
        assert_eq!(l.now, NONE);
    }
}
