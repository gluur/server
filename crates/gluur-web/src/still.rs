//! A still picture for somebody who cannot watch a video: decodes one complete picture of the video in software and makes a JPEG of it.
//! The encoder of the board can make a JPEG too, but only as a second stream next to the video, and that was never tried on a device.

use rusty_h264_decoder::Decoder;

use crate::jpeg::{self, Planes};

/// The longest side of a picture. Larger ones are made smaller by whoever looks at them, and then nobody knows where a pixel is.
const LONGEST: u32 = 1280;
const QUALITY: u8 = 80;

/// A part of the screen, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// How large a picture of a part with this size is. The whole screen in this size gives the places for the mouse.
pub fn shown(width: u32, height: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= LONGEST {
        return (width, height);
    }
    let scale = |v: u32| ((v * LONGEST + longest / 2) / longest).max(1);
    (scale(width), scale(height))
}

/// Which old values make up each new one, and how much each counts. They count 256 together.
fn spans(from: usize, length: usize, new: usize) -> Vec<(usize, Vec<u32>)> {
    // In units of 1/new, so that there is nothing to round.
    let span = |i: usize| {
        let (start, end) = (i * length, (i + 1) * length);
        let (first, last) = (start / new, (end - 1) / new);
        let part = |k: usize| end.min((k + 1) * new) - start.max(k * new);
        let mut before = 0;
        let mut sum = 0;
        let weights = (first..=last).map(|k| {
            sum += part(k);
            let now = 256 * sum / length;
            (now - std::mem::replace(&mut before, now)) as u32
        });
        (from + first, weights.collect())
    };
    (0..new).map(span).collect()
}

/// Makes a part of a plane smaller. Each new value is the mean of all that it covers, so thin letters do not disappear.
fn shrink(
    plane: &[u8],
    stride: usize,
    area: [usize; 4],
    size: (usize, usize),
    look: &[u8; 256],
) -> Vec<u8> {
    let [x, y, width, height] = area;
    let (columns, rows) = (spans(x, width, size.0), spans(y, height, size.1));
    let mut out = Vec::with_capacity(size.0 * size.1);
    let mut sums = vec![0u32; size.0];
    for (first, weights) in rows {
        sums.fill(0);
        for (line, down) in plane.chunks_exact(stride).skip(first).zip(&weights) {
            for (sum, (first, across)) in sums.iter_mut().zip(&columns) {
                let values = line[*first..].iter().zip(across);
                *sum += down * values.map(|(v, w)| u32::from(*v) * w).sum::<u32>();
            }
        }
        out.extend(sums.iter().map(|s| look[(s >> 16) as usize]));
    }
    out
}

/// Video uses 16 to 235 (240 for colours), and JPEG everything.
fn look(top: f32, middle: f32) -> [u8; 256] {
    std::array::from_fn(|v| {
        let zero = if middle == 0.0 { 16.0 } else { middle };
        ((v as f32 - zero) * 255.0 / (top - 16.0) + middle)
            .round()
            .clamp(0.0, 255.0) as u8
    })
}

/// `video` is one complete picture. `None` if it cannot be read, or if the part is outside of it. This takes long.
pub fn jpeg(video: &[u8], area: Option<Area>) -> Option<Vec<u8>> {
    let f = Decoder::new().decode(video).ok()??;
    let (width, height) = (u32::try_from(f.width).ok()?, u32::try_from(f.height).ok()?);
    let a = area.unwrap_or(Area {
        x: 0,
        y: 0,
        width,
        height,
    });
    let inside = a.width > 0
        && a.height > 0
        && a.x.checked_add(a.width)? <= width
        && a.y.checked_add(a.height)? <= height;
    let half = (f.width / 2, f.height / 2);
    let whole =
        f.y.len() == f.width * f.height && [&f.u, &f.v].iter().all(|p| p.len() == half.0 * half.1);
    if !inside || !whole || half.0 == 0 || half.1 == 0 {
        return None;
    }
    let (w, h) = shown(a.width, a.height);
    let size = (w as usize, h as usize);
    let [x, y, aw, ah] = [a.x, a.y, a.width, a.height].map(|v| v as usize);
    // The colours have half the size, and at least one value.
    let (cx, cy) = ((x / 2).min(half.0 - 1), (y / 2).min(half.1 - 1));
    let colours = [
        cx,
        cy,
        aw.div_ceil(2).min(half.0 - cx),
        ah.div_ceil(2).min(half.1 - cy),
    ];
    let small = (size.0.div_ceil(2), size.1.div_ceil(2));
    let chroma = |p: &[u8]| shrink(p, half.0, colours, small, &look(240.0, 128.0));
    let planes = Planes {
        width: size.0,
        height: size.1,
        y: shrink(&f.y, f.width, [x, y, aw, ah], size, &look(235.0, 0.0)),
        cb: chroma(&f.u),
        cr: chroma(&f.v),
    };
    jpeg::encode(&planes, QUALITY)
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(shown(1920, 1080), (1280, 720));
        assert_eq!(shown(1280, 720), (1280, 720));
        assert_eq!(shown(1024, 768), (1024, 768));
        assert_eq!(shown(1080, 1920), (720, 1280));
        assert_eq!(shown(5000, 1), (1280, 1));
        assert_eq!(shown(1, 1), (1, 1));
    }

    #[test]
    fn every_value_counts_once() {
        for (length, new) in [(1920, 1280), (7, 7), (7, 3), (1, 1), (3, 5), (1080, 719)] {
            let all = spans(10, length, new);
            assert_eq!(all.len(), new);
            assert_eq!(all[0].0, 10);
            for (first, weights) in &all {
                assert_eq!(weights.iter().sum::<u32>(), 256);
                assert!(first + weights.len() <= 10 + length);
            }
            let (first, weights) = all.last().unwrap();
            assert_eq!(first + weights.len(), 10 + length);
        }
        // White stays white, and a line of one pixel stays visible.
        let same: [u8; 256] = std::array::from_fn(|i| i as u8);
        let mut plane = vec![255; 90];
        assert_eq!(
            shrink(&plane, 9, [0, 0, 9, 10], (6, 7), &same),
            vec![255; 42]
        );
        for row in plane.chunks_mut(9) {
            row[4] = 0;
        }
        let row = &shrink(&plane, 9, [0, 0, 9, 10], (6, 7), &same)[..6];
        assert!(row.iter().any(|v| *v < 180), "{row:?}");
    }

    /// One picture in the profile that the encoder of the board uses, made by x264: `smptehdbars` of ffmpeg with a white grid. The sum is of
    /// what ffmpeg decodes.
    #[test]
    fn a_picture_of_another_encoder_is_decoded_exactly() {
        let video = include_bytes!("testdata/main-1080.h264");
        let f = Decoder::new().decode(video).unwrap().unwrap();
        assert_eq!((f.width, f.height), (1920, 1080));
        let sum = Sha256::digest([f.y, f.u, f.v].concat());
        assert_eq!(
            crate::files::hex(&sum),
            "dbf762359862dc0de8b22f24579befc5876514bcc81c0256c1187d8c8a6060a1"
        );
        let (w, h, rgb) = crate::jpeg::tests::read(&jpeg(video, None).unwrap());
        assert_eq!((w, h), (1280, 720));
        // The yellow bar, away from the grid.
        let at = 3 * (100 * w + 350);
        let near = |got: u8, want: u8| got.abs_diff(want) < 40;
        let c = &rgb[at..at + 3];
        assert!(near(c[0], 191) && near(c[1], 191) && c[2] < 60, "{c:?}");
    }

    /// Our own encoder makes one part with each thread. All of them must be in the screenshot.
    #[test]
    fn a_picture_in_several_parts_is_whole() {
        let (width, height) = (640, 480);
        let mut e = screen_h264::Encoder::new(screen_h264::Config {
            width,
            height,
            kbps: 20_000,
            fps: 30,
            threads: 3,
        })
        .unwrap();
        // Darker at the top, brighter at the bottom.
        let y: Vec<u8> = (0..width * height)
            .map(|i| 40 + (i / width / 120 * 50) as u8)
            .collect();
        let c = vec![128; width * height / 4];
        let planes =
            rusty_h264_common::YuvPlanes::new(width, height, &y, &c, &c, width, width / 2).unwrap();
        let video = e.encode(&planes).unwrap();
        let parts = video.windows(4).filter(|w| w[..3] == [0, 0, 1]).count();
        assert_eq!(parts, 2 + 3);
        let (w, h, rgb) = crate::jpeg::tests::read(&jpeg(&video, None).unwrap());
        assert_eq!((w, h), (width, height));
        for quarter in 0..4 {
            let is = rgb[3 * ((quarter * 120 + 60) * w + 320)];
            let wanted = (24 + quarter * 50) * 255 / 219;
            assert!(
                usize::from(is).abs_diff(wanted) < 8,
                "{quarter}: {is}, {wanted}"
            );
        }
    }

    #[test]
    fn junk_is_no_picture() {
        for bad in [
            &b""[..],
            b"\0\0\0\x01",
            b"\0\0\0\x01\x65\x88\x84",
            &[0xff; 300],
        ] {
            assert!(jpeg(bad, None).is_none());
        }
    }

    #[test]
    fn the_range_of_video_becomes_the_whole_range() {
        let y = look(235.0, 0.0);
        assert_eq!([y[0], y[16], y[235], y[255]], [0, 0, 255, 255]);
        let c = look(240.0, 128.0);
        assert_eq!([c[16], c[128], c[240]], [1, 128, 255]);
    }
}
