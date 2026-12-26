//! H.264 from the processor, for boards without an encoder that Linux knows, such as the Raspberry Pi 5.

use std::io;

use gluur_core::video::{Picture, Rate};
use rusty_h264_common::YuvPlanes;
use screen_h264::Config;

use crate::encoder::{Encoder, Raw};
use crate::node::{Code, Format};
use crate::picture::Yuv;

/// More than this were not measured.
const THREADS: usize = 3;

pub struct Software {
    threads: usize,
    run: Option<Run>,
    ready: Option<Picture>,
}

struct Run {
    encoder: screen_h264::Encoder,
    own: Yuv,
    /// The next picture is complete.
    complete: bool,
}

impl Software {
    /// It counts the processors, which reads files. So this must come before the filter for system calls.
    pub fn new() -> Self {
        // One is left for everything else.
        let others = std::thread::available_parallelism().map_or(1, |n| n.get() - 1);
        Software {
            threads: others.clamp(1, THREADS),
            run: None,
            ready: None,
        }
    }
}

impl Encoder for Software {
    fn takes(&self) -> Vec<Code> {
        vec![Code::NV12, Code::YU12, Code::UYVY, Code::YUYV]
    }

    /// Complete pictures come only when somebody asks, not after each `rate.group`: a still screen would lose its sharpness each time.
    /// Every viewer that misses something asks.
    fn start(&mut self, from: &Format, rate: Rate) -> io::Result<()> {
        self.stop();
        let own = Yuv::new(from.width as usize, from.height as usize);
        let encoder = screen_h264::Encoder::new(Config {
            width: own.width,
            height: own.height,
            kbps: rate.kbps,
            fps: rate.fps,
            threads: self.threads,
        })
        .ok_or_else(|| {
            let (w, h) = (own.width, own.height);
            io::Error::other(format!("the software encoder cannot do {w}x{h}"))
        })?;
        self.run = Some(Run {
            encoder,
            own,
            complete: true,
        });
        Ok(())
    }

    fn encode(&mut self, from: Raw<'_>, time: u64) -> io::Result<bool> {
        let run = self
            .run
            .as_mut()
            .ok_or_else(|| io::Error::other("the encoder does not run"))?;
        let yuv = match from {
            Raw::Ours(yuv) => yuv,
            Raw::Device(b, f) => {
                if !run.own.fill(b, f) {
                    return Err(io::Error::other("a picture with too little data"));
                }
                &run.own
            }
        };
        let (y, u, v) = yuv.parts();
        let (w, h) = (yuv.width, yuv.height);
        let data = YuvPlanes::new(w, h, y, u, v, w, w / 2)
            .and_then(|planes| run.encoder.encode(&planes))
            .ok_or_else(|| io::Error::other("a picture of another size"))?;
        self.ready = Some(Picture {
            complete: std::mem::take(&mut run.complete),
            time,
            data,
        });
        Ok(true)
    }

    fn take(&mut self) -> io::Result<Option<Picture>> {
        Ok(self.ready.take())
    }

    fn complete(&mut self) -> io::Result<()> {
        if let Some(run) = &mut self.run {
            run.encoder.request_complete();
            run.complete = true;
        }
        Ok(())
    }

    fn stop(&mut self) {
        (self.run, self.ready) = (None, None);
    }
}
