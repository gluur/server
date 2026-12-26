//! H.264 from the processor, for boards without an encoder that Linux knows, such as the Raspberry Pi 5.

use std::io;

use gluur_core::video::{Picture, Rate};
use rusty_h264_common::YuvPlanes;
use rusty_h264_encoder::EncoderConfig;

use crate::encoder::{Encoder, Raw};
use crate::node::{Code, Format};
use crate::picture::Yuv;

#[derive(Default)]
pub struct Software {
    run: Option<(rusty_h264_encoder::Encoder, Yuv)>,
    ready: Option<Picture>,
}

impl Encoder for Software {
    fn takes(&self) -> Vec<Code> {
        vec![Code::NV12, Code::YU12, Code::UYVY, Code::YUYV]
    }

    fn start(&mut self, from: &Format, rate: Rate) -> io::Result<()> {
        self.stop();
        let yuv = Yuv::new(from.width as usize, from.height as usize);
        // Every picture comes out at once: nothing here looks at later ones.
        let mut c = EncoderConfig::baseline(yuv.width, yuv.height);
        c.level_idc = 42;
        c.gop_size = rate.group;
        c.bitrate = rate.kbps.saturating_mul(1000);
        c.framerate = rate.fps as f32;
        let e = rusty_h264_encoder::Encoder::new(c)
            .map_err(|e| io::Error::other(format!("software encoder: {e:?}")))?;
        self.run = Some((e, yuv));
        Ok(())
    }

    fn encode(&mut self, from: Raw<'_>, time: u64) -> io::Result<bool> {
        let (encoder, own) = self
            .run
            .as_mut()
            .ok_or_else(|| io::Error::other("the encoder does not run"))?;
        let yuv = match from {
            Raw::Ours(yuv) => yuv,
            Raw::Device(b, f) => {
                if !own.fill(b, f) {
                    return Err(io::Error::other("a picture with too little data"));
                }
                own
            }
        };
        let (y, u, v) = yuv.parts();
        let (w, h) = (yuv.width, yuv.height);
        let planes = YuvPlanes::new(w, h, y, u, v, w, w / 2)
            .ok_or_else(|| io::Error::other("a picture without a size"))?;
        let data = encoder
            .encode_planes(&planes)
            .map_err(|e| io::Error::other(format!("software encoder: {e:?}")))?;
        let complete = data
            .windows(4)
            .any(|w| w[..3] == [0, 0, 1] && w[3] & 31 == 5);
        self.ready = Some(Picture {
            complete,
            time,
            data,
        });
        Ok(true)
    }

    fn take(&mut self) -> io::Result<Option<Picture>> {
        Ok(self.ready.take())
    }

    fn complete(&mut self) -> io::Result<()> {
        if let Some((e, _)) = &mut self.run {
            e.request_keyframe();
        }
        Ok(())
    }

    fn stop(&mut self) {
        (self.run, self.ready) = (None, None);
    }
}
