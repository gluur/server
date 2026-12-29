//! A chip that makes pictures smaller, such as the RGA of Rockchip. It reads the memory of the encoder by itself, so the processor has
//! almost nothing to do: on the RV1106 1.5 ms for a picture, and 9 ms without it.

use std::io;

use gluur_core::video::Small;

use crate::encoder::Shared;
use crate::node::{Code, Device, Fill, Format, Map, Node, Way};
use crate::picture;
use crate::video::nodes;

/// What a running one was made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Job {
    from: Format,
    room: (u16, u16),
}

struct Run {
    job: Job,
    to: Format,
    map: Map,
    /// It works on a picture.
    busy: bool,
}

pub struct Scaler<N: Node = Device> {
    node: N,
    run: Option<Run>,
}

/// The first one that takes pictures from an input and gives them for a display.
pub fn find() -> Option<Scaler> {
    for path in nodes("video") {
        if let Ok(Some((device, named))) = Device::open(&path)
            && named.encodes
            && let Some(s) = Scaler::new(device)
        {
            gluur_core::log!("video: scaler {} at {}", named.name, path.display());
            return Some(s);
        }
    }
    None
}

impl<N: Node> Scaler<N> {
    pub fn new(node: N) -> Option<Self> {
        let is = node.formats(Way::In).contains(&Code::RGBP)
            && node.formats(Way::Out).contains(&Code::UYVY);
        is.then_some(Scaler { node, run: None })
    }

    /// Begins with this picture in the memory of the encoder. If it still works on another one, it does nothing.
    pub fn begin(
        &mut self,
        shared: &Shared<'_>,
        index: u32,
        from: &Format,
        room: (u16, u16),
    ) -> io::Result<()> {
        let job = Job { from: *from, room };
        if self.run.as_ref().is_none_or(|r| r.job != job) {
            self.stop();
            self.run = Some(self.prepare(job, shared.memory.len() as u32)?);
        }
        let Some(run) = self.run.as_mut().filter(|r| !r.busy) else {
            return Ok(());
        };
        let memory = shared
            .memory
            .get(index as usize)
            .ok_or_else(|| io::Error::other("a buffer that does not exist"))?;
        let fill = Fill::Into(std::os::fd::AsFd::as_fd(memory), shared.length);
        self.node.queue(Way::Out, index, fill, true)?;
        self.node.queue(Way::In, 0, Fill::Empty, false)?;
        run.busy = true;
        Ok(())
    }

    fn prepare(&self, job: Job, count: u32) -> io::Result<Run> {
        let n = &self.node;
        let Job { from, room } = job;
        let (width, height) = Small::fit((from.width as usize, from.height as usize), room)
            .ok_or_else(|| io::Error::other("a picture without a size"))?;
        let c = picture::colours(&from);
        let from = Format {
            // The names of the kernel for BT.709 and BT.601, and for the range.
            colours: [if c.new { 3 } else { 1 }, 0, if c.full { 1 } else { 2 }, 0],
            ..from
        };
        let is = n.set_format(Way::Out, &from)?;
        if (is.width, is.height, is.stride) != (from.width, from.height, from.stride) {
            return Err(io::Error::other("the scaler does not take this picture"));
        }
        let to = n.set_format(
            Way::In,
            &Format {
                code: Code::RGBP,
                width: width as u32,
                height: height as u32,
                ..Format::default()
            },
        )?;
        if (to.width, to.height) != (width as u32, height as u32) || to.stride < 2 * to.width {
            return Err(io::Error::other("the scaler does not make this size"));
        }
        if n.request(Way::Out, count, true)? < count || n.request(Way::In, 1, false)? < 1 {
            return Err(io::Error::other("the scaler has too few buffers"));
        }
        let map = n.map(Way::In, 0)?;
        if map.len() < (to.stride * to.height) as usize {
            return Err(io::Error::other("a small picture without enough memory"));
        }
        n.start(Way::Out)?;
        n.start(Way::In)?;
        Ok(Run {
            job,
            to,
            map,
            busy: false,
        })
    }

    /// The small picture, once it is ready.
    pub fn take(&mut self) -> io::Result<Option<Small>> {
        let Some(run) = self.run.as_mut().filter(|r| r.busy) else {
            return Ok(None);
        };
        let Some(done) = self.node.dequeue(Way::In, false)? else {
            return Ok(None);
        };
        // It gives both back at the same time.
        let read = self.node.dequeue(Way::Out, true)?;
        run.busy = false;
        if done.broken || read.is_none_or(|r| r.broken) {
            return Err(io::Error::other("the scaler failed at a picture"));
        }
        let (width, stride) = (run.to.width as usize, run.to.stride as usize);
        // In one go, because this memory has no cache.
        let data = run.map[..stride * run.to.height as usize].to_vec();
        let lines = data.chunks(stride);
        let dots = lines.flat_map(|l| l[..2 * width].as_chunks::<2>().0);
        Ok(Some(Small {
            width: run.to.width as u16,
            height: run.to.height as u16,
            dots: dots.map(|d| u16::from_le_bytes(*d)).collect(),
        }))
    }

    /// It lets go of all memory.
    pub fn stop(&mut self) {
        self.run = None;
        for way in [Way::Out, Way::In] {
            let _ = self.node.stop(way);
            let _ = self.node.request(way, 0, way == Way::Out);
        }
    }
}
