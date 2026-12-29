//! What the attached computer learns about "its screen": VESA E-EDID 1.4 with one CTA-861 block, for HDMI.
//!
//! No size here needs a faster clock than 108 MHz. With 16 bits for each pixel that is 1.7 Gbit/s, and two lanes to the processor carry
//! 1.9 Gbit/s; most HATs have only two. More pictures per second at 1920x1080 would not fit, or barely, and the encoder of the Raspberry
//! Pi 4 is meant for 30. The two sizes that we recommend need only 74.25 MHz.
//!
//! A board with a faster way to the processor and a faster encoder says so, and then the best size is 1920x1080 with 60.

/// A size with its pauses: active, front, sync, back, across and down.
struct Mode {
    /// In steps of 10 kHz.
    clock: u16,
    across: [u16; 4],
    down: [u16; 4],
    /// Millimetres, for the size of letters.
    screen: [u16; 2],
}

/// 1920x1080 with 30 pictures per second. CTA-861 calls it 34.
const FULL: Mode = Mode {
    clock: 7425,
    across: [1920, 88, 44, 148],
    down: [1080, 4, 5, 36],
    screen: [510, 287],
};
/// The same with 60. CTA-861 calls it 16.
const FASTEST: Mode = Mode {
    clock: 14850,
    ..FULL
};
/// The clock of the fastest size, in Hz.
pub const FAST_CLOCK: u64 = 148_500_000;
/// 1280x720 with 60. CTA-861 calls it 4.
const FAST: Mode = Mode {
    clock: 7425,
    across: [1280, 110, 40, 220],
    down: [720, 5, 5, 20],
    screen: [510, 287],
};

fn detailed(m: &Mode) -> [u8; 18] {
    let blank = |a: &[u16; 4]| a[1] + a[2] + a[3];
    let high = |a: u16, b: u16| ((a >> 8) << 4 | b >> 8) as u8;
    let ([w, front, sync, _], [h, before, during, _]) = (m.across, m.down);
    let (rest, below) = (blank(&m.across), blank(&m.down));
    let clock = m.clock.to_le_bytes();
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

/// A size of the DMT standard in two bytes: width, height and pictures per second.
fn standard(width: u16, height: u16, rate: u8) -> [u8; 2] {
    let shape = match (
        height * 16 / width,
        height * 4 % (width * 3),
        height * 5 % (width * 4),
    ) {
        (_, 0, _) => 1,
        (_, _, 0) => 2,
        (9, ..) => 3,
        _ => 0,
    };
    [(width / 8 - 31) as u8, shape << 6 | (rate - 60)]
}

/// Up to 108 MHz.
const MORE: [(u16, u16, u8); 6] = [
    (1280, 1024, 60),
    (1600, 900, 60),
    (1440, 900, 60),
    (1280, 800, 60),
    (1280, 960, 60),
    (1152, 864, 75),
];

fn block(content: &[u8]) -> [u8; 128] {
    let mut b = [0; 128];
    b[..content.len()].copy_from_slice(content);
    // All bytes together are 0.
    b[127] = b.iter().fold(0u8, |a, b| a.wrapping_sub(*b));
    b
}

/// `fast`: 1920x1080 with 60 pictures per second works too.
pub fn edid(fast: bool) -> Vec<u8> {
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
    // 720x400 with 70, and 640x480, 800x600 and 1024x768 with 60 pictures per second, for the first screens of a computer that starts.
    a.extend([0b1010_0001, 0b0000_1000, 0]);
    for (width, height, rate) in MORE {
        a.extend(standard(width, height, rate));
    }
    // No others.
    a.extend([1; 4]);
    a.extend(detailed(if fast { &FASTEST } else { &FULL }));
    a.extend(detailed(&FAST));
    a.extend([0, 0, 0, 0xfc, 0]);
    a.extend(b"Gluur\n       ");
    // From 24 to 75 pictures and 15 to 70 thousand lines per second, up to 110 or 150 MHz, and only the sizes that are listed.
    a.extend([
        0,
        0,
        0,
        0xfd,
        0,
        24,
        75,
        15,
        70,
        if fast { 15 } else { 11 },
        1,
    ]);
    a.extend(b"\n      ");
    // One more block.
    a.push(1);
    let mut c = vec![2, 3, 0, 0];
    // The same two sizes by their numbers, the first one as the best, and 720x480 and 720x576.
    if fast {
        c.extend([0x45, 0x80 | 16, 34, 4, 3, 18]);
    } else {
        c.extend([0x44, 0x80 | 34, 4, 3, 18]);
    }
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
        let e = edid(false);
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
        // The other sizes, read back.
        let more: Vec<_> = e[38..50]
            .chunks(2)
            .map(|b| {
                let width = (u16::from(b[0]) + 31) * 8;
                let (a, b) = [(10, 16), (3, 4), (4, 5), (9, 16)][usize::from(b[1] >> 6)];
                (width, width * a / b)
            })
            .collect();
        assert_eq!(more, MORE.map(|m| (m.0, m.1)));
        assert_eq!(e[50..54], [1; 4]);
    }

    #[test]
    fn a_fast_board_offers_60() {
        let (e, slow) = (edid(true), edid(false));
        assert_eq!(e.len(), 256);
        for b in e.chunks(128) {
            assert_eq!(b.iter().fold(0u8, |a, b| a.wrapping_add(*b)), 0);
        }
        // Only the clock of the best size differs, and the limit of all.
        let clock = u64::from(u16::from_le_bytes([e[54], e[55]])) * 10_000;
        assert_eq!((clock, clock), (2200 * 1125 * 60, FAST_CLOCK));
        assert_eq!(e[56..99], slow[56..99]);
        assert!(u64::from(e[99]) * 10_000_000 >= clock);
        // The best one by its number, and the one with 30 is still there. The rest starts where the block says.
        assert_eq!(e[132..138], [0x45, 0x90, 34, 4, 3, 18]);
        assert_eq!((e[130], &e[138..144]), (16, &slow[137..143]));
    }
}
