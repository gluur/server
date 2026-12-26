//! What the attached computer learns about "its screen": VESA E-EDID 1.4 with one CTA-861 block, for HDMI.
//!
//! No size here needs a faster clock than 74.25 MHz. With 16 bits for each pixel that is 1.2 Gbit/s, which two lanes to the processor
//! carry easily; most HATs have only two. More pictures per second at 1920x1080 would not, or barely, and the encoder of the Raspberry
//! Pi 4 is meant for 30.

/// A size with its pauses: active, front, sync, back, across and down.
struct Mode {
    across: [u16; 4],
    down: [u16; 4],
    /// Millimetres, for the size of letters.
    screen: [u16; 2],
}

/// 1920x1080 with 30 pictures per second. CTA-861 calls it 34.
const FULL: Mode = Mode {
    across: [1920, 88, 44, 148],
    down: [1080, 4, 5, 36],
    screen: [510, 287],
};
/// 1280x720 with 60. CTA-861 calls it 4.
const FAST: Mode = Mode {
    across: [1280, 110, 40, 220],
    down: [720, 5, 5, 20],
    screen: [510, 287],
};
/// In steps of 10 kHz.
const CLOCK: u16 = 7425;

fn detailed(m: &Mode) -> [u8; 18] {
    let blank = |a: &[u16; 4]| a[1] + a[2] + a[3];
    let high = |a: u16, b: u16| ((a >> 8) << 4 | b >> 8) as u8;
    let ([w, front, sync, _], [h, before, during, _]) = (m.across, m.down);
    let (rest, below) = (blank(&m.across), blank(&m.down));
    let clock = CLOCK.to_le_bytes();
    [
        clock[0],
        clock[1],
        w as u8,
        rest as u8,
        high(w, rest),
        h as u8,
        below as u8,
        high(h, below),
        front as u8,
        sync as u8,
        (before << 4 | during) as u8,
        ((front >> 8) << 6 | (sync >> 8) << 4) as u8,
        m.screen[0] as u8,
        m.screen[1] as u8,
        high(m.screen[0], m.screen[1]),
        0,
        0,
        // Not interlaced, separate sync, both positive.
        0b0001_1110,
    ]
}

fn block(content: &[u8]) -> [u8; 128] {
    let mut b = [0; 128];
    b[..content.len()].copy_from_slice(content);
    // All bytes together are 0.
    b[127] = b.iter().fold(0u8, |a, b| a.wrapping_sub(*b));
    b
}

pub fn edid() -> Vec<u8> {
    let mut a = vec![0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0];
    // The maker in three letters of 5 bits. Nobody gave us a name of our own, so this one says "NIL".
    let maker = b"NIL"
        .iter()
        .fold(0u16, |a, c| a << 5 | u16::from(c - b'@'));
    a.extend(maker.to_be_bytes());
    // No product number and no serial number; made in 2026; version 1.4.
    a.extend([1, 0, 0, 0, 0, 0, 0, 36, 1, 4]);
    // A digital HDMI input with 8 bits for each colour; 51 by 29 cm; gamma 2.2; sRGB; the first detailed size is the best.
    a.extend([0b1010_0010, 51, 29, 120, 0b0000_0110]);
    // The colours of sRGB.
    a.extend([0xee, 0x91, 0xa3, 0x54, 0x4c, 0x99, 0x26, 0x0f, 0x50, 0x54]);
    // 640x480, 800x600 and 1024x768 with 60 pictures per second, for the first screens of a computer that starts.
    a.extend([0b0010_0001, 0b0000_1000, 0]);
    // No others.
    a.extend([1; 16]);
    a.extend(detailed(&FULL));
    a.extend(detailed(&FAST));
    a.extend([0, 0, 0, 0xfc, 0]);
    a.extend(b"Gluur\n       ");
    // From 24 to 75 pictures and 15 to 70 thousand lines per second, up to 80 MHz, and only the sizes that are listed.
    a.extend([0, 0, 0, 0xfd, 0, 24, 75, 15, 70, 8, 1]);
    a.extend(b"\n      ");
    // One more block.
    a.push(1);
    let mut c = vec![2, 3, 0, 0];
    // The same two sizes by their numbers, the first one as the best.
    c.extend([0x42, 0x80 | 34, 4]);
    // "This is HDMI", at the address 1.0.0.0. Without it a computer sends DVI.
    c.extend([0x65, 0x03, 0x0c, 0x00, 0x10, 0x00]);
    c[2] = c.len() as u8;
    [block(&a), block(&c)].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_well_formed() {
        let e = edid();
        assert_eq!(e.len(), 256);
        for b in e.chunks(128) {
            assert_eq!(b.iter().fold(0u8, |a, b| a.wrapping_add(*b)), 0);
        }
        assert_eq!((e[18], e[19], e[126], e[128], e[129]), (1, 4, 1, 2, 3));
        // Where the first detailed size starts, read back as the standard says.
        let d = &e[54..72];
        let two = |low: u8, high: u8| u32::from(low) | u32::from(high) << 8;
        let (w, h) = (two(d[2], d[4] >> 4), two(d[5], d[7] >> 4));
        let (rest, below) = (two(d[3], d[4] & 15), two(d[6], d[7] & 15));
        assert_eq!((w, h), (1920, 1080));
        assert_eq!(two(d[0], d[1]) * 10_000, (w + rest) * (h + below) * 30);
        let d = &e[72..90];
        let (w, h) = (two(d[2], d[4] >> 4), two(d[5], d[7] >> 4));
        let (rest, below) = (two(d[3], d[4] & 15), two(d[6], d[7] & 15));
        assert_eq!((w, h), (1280, 720));
        assert_eq!(two(d[0], d[1]) * 10_000, (w + rest) * (h + below) * 60);
        assert_eq!(&e[95..100], b"Gluur");
    }
}
