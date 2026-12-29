//! The mark on the card that says which of two systems starts, as our boot loader reads and writes it.
//!
//! There are two copies of one sector. Only the one that does not count now is ever replaced, so a power cut leaves the old mark or the new
//! one. Each has a checksum and then names with values, each with a zero byte at its end.

use crate::board::{Mark, Slot};

pub const SIZE: usize = 512;

/// From here on the numbers begin again. It is far below the largest one, so that the boot loader can always count on.
const LAST: u32 = 0xffff_0000;

/// After so many minutes an unused USB drive closes; 0: never. The system around us puts it into the mark, for the boot loader.
const IDLE: &str = "gluur_page_idle";
const IDLES: [&str; 5] = ["0", "1", "5", "15", "60"];

/// A copy that counts, with its number and the value of [`IDLE`] if it has a good one. That one is not ours: we only keep it.
pub type Copy = (u32, Mark, Option<&'static str>);

/// CRC-32 as in zlib.
fn crc32(data: &[u8]) -> u32 {
    let step = |c: u32, _| (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg());
    !data
        .iter()
        .fold(!0, |c, b| (0..8).fold(c ^ u32::from(*b), step))
}

/// One copy. `None`: it is damaged, so it does not count.
pub fn read(data: &[u8]) -> Option<Copy> {
    let (sum, rest) = data.get(..SIZE)?.split_at(4);
    if sum != crc32(rest).to_le_bytes() {
        return None;
    }
    let get = |name: &str| {
        let all = rest.split(|b| *b == 0).take_while(|l| !l.is_empty());
        let mut all = all.filter_map(|l| std::str::from_utf8(l).ok()?.split_once('='));
        all.find(|(n, _)| *n == name).map(|(_, v)| v)
    };
    let number = get("gluur_n")?.strip_prefix("0x")?;
    let digits = number
        .bytes()
        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if get("gluur_mark") != Some("1") || !digits || number.len() > 8 {
        return None;
    }
    let number = u32::from_str_radix(number, 16).ok().filter(|n| *n > 0)?;
    let kept = Slot::from_name(get("gluur_keep")?)?;
    let once = get("gluur_once") == Some("yes");
    let idle = get(IDLE).and_then(|v| IDLES.into_iter().find(|i| *i == v));
    Some((number, Mark { kept, once }, idle))
}

pub fn text(number: u32, mark: Mark, idle: Option<&str>) -> [u8; SIZE] {
    let once = if mark.once { "yes" } else { "no" };
    let keep = mark.kept.name();
    let mut text =
        format!("gluur_mark=1\0gluur_n={number:#x}\0gluur_keep={keep}\0gluur_once={once}\0");
    if let Some(idle) = idle {
        text = format!("{text}{IDLE}={idle}\0");
    }
    let mut out = [0; SIZE];
    out[4..4 + text.len()].copy_from_slice(text.as_bytes());
    let sum = crc32(&out[4..]);
    out[..4].copy_from_slice(&sum.to_le_bytes());
    out
}

/// Which of the two copies counts.
pub fn newest(copies: &[Option<Copy>; 2]) -> Option<usize> {
    match copies {
        [None, None] => None,
        [a, b] => Some(usize::from(b.map_or(0, |b| b.0) > a.map_or(0, |a| a.0))),
    }
}

/// What to write to store this mark, and to which copy. Each one must be on the card before the next one is written.
pub fn writes(copies: &[Option<Copy>; 2], mark: Mark) -> Vec<(usize, [u8; SIZE])> {
    let now = newest(copies);
    let place = now.map_or(0, |n| 1 - n);
    let now = now.and_then(|n| copies[n]);
    let (number, idle) = now.map_or((0, None), |c| (c.0, c.2));
    if number < LAST {
        return vec![(place, text(number + 1, mark, idle))];
    }
    // The first one does not count until the second one replaces the high number, whether that is complete or not.
    vec![
        (place, text(1, mark, idle)),
        (1 - place, text(2, mark, idle)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Mark = Mark {
        kept: Slot::A,
        once: false,
    };
    const B: Mark = Mark {
        kept: Slot::B,
        once: true,
    };

    fn with(lines: &str) -> [u8; SIZE] {
        let mut out = [0; SIZE];
        out[4..4 + lines.len()].copy_from_slice(lines.as_bytes());
        let sum = crc32(&out[4..]);
        out[..4].copy_from_slice(&sum.to_le_bytes());
        out
    }

    #[test]
    fn it_is_what_the_boot_loader_expects() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        // The example of the boot loader's makers.
        let t = text(1, A, None);
        assert_eq!(t[..4], [0x1d, 0xc6, 0x12, 0x67]);
        let lines = b"gluur_mark=1\0gluur_n=0x1\0gluur_keep=a\0gluur_once=no\0\0";
        assert_eq!(t[4..4 + lines.len()], *lines);
        assert!(t[4 + lines.len()..].iter().all(|b| *b == 0));
        for (n, m) in [(1, A), (0x1c, B), (u32::MAX, A)] {
            assert_eq!(read(&text(n, m, None)), Some((n, m, None)));
        }
    }

    #[test]
    fn only_a_whole_copy_counts() {
        let good = text(7, B, None);
        assert_eq!(read(&good[..511]), None);
        for i in 0..SIZE {
            let mut bad = good;
            bad[i] ^= 4;
            assert_eq!(read(&bad), None, "{i}");
        }
        for blank in [0, 0xff] {
            assert_eq!(read(&[blank; SIZE]), None);
        }
        // In another order, with a line that we do not know.
        let other = "x=1\0gluur_once=yes\0y\0gluur_keep=b\0gluur_n=0x7\0gluur_mark=1\0";
        assert_eq!(read(&with(other)), Some((7, B, None)));
        let line = |mark, n, keep, once| {
            read(&with(&format!(
                "gluur_mark={mark}\0gluur_n={n}\0gluur_keep={keep}\0gluur_once={once}\0"
            )))
        };
        for once in ["no", "", "1", "YES", "yes "] {
            assert_eq!(line("1", "0x7", "a", once), Some((7, A, None)));
        }
        assert_eq!(
            read(&with("gluur_mark=1\0gluur_n=0x7\0gluur_keep=a\0")),
            Some((7, A, None))
        );
        for (mark, n, keep) in [
            ("2", "0x7", "a"),
            ("1", "0x0", "a"),
            ("1", "0x", "a"),
            ("1", "7", "a"),
            ("1", "0xG", "a"),
            ("1", "0x+7", "a"),
            ("1", "0x7A", "a"),
            ("1", "0x100000000", "a"),
            ("1", "0x7", "c"),
            ("1", "0x7", ""),
        ] {
            assert_eq!(line(mark, n, keep, "no"), None, "{mark} {n} {keep}");
        }
    }

    #[test]
    fn the_higher_number_counts() {
        let c = |a, b| [(a, A, None), (b, B, None)].map(|c| (c.0 > 0).then_some(c));
        for (a, b, which) in [
            (0, 0, None),
            (1, 0, Some(0)),
            (0, 1, Some(1)),
            (3, 2, Some(0)),
            (2, 3, Some(1)),
            (3, 3, Some(0)),
        ] {
            assert_eq!(newest(&c(a, b)), which);
        }
    }

    /// Update, trial, keep and going back all write through [`writes`], also with numbers that begin again.
    #[test]
    fn each_write_keeps_the_time_of_the_usb_drive() {
        for idle in IDLES.map(Some).into_iter().chain([None]) {
            for start in [1, LAST] {
                let mut card = [text(start, A, idle), [0; SIZE]];
                for mark in [B, A, B] {
                    let all = [read(&card[0]), read(&card[1])];
                    for (place, new) in writes(&all, mark) {
                        assert_eq!(read(&new).unwrap().2, idle);
                        card[place] = new;
                    }
                }
                let has = card
                    .iter()
                    .any(|c| c.windows(IDLE.len()).any(|w| w == IDLE.as_bytes()));
                assert_eq!(has, idle.is_some());
            }
        }
        // A wrong value is left out, and the mark counts all the same.
        for bad in ["", "2", "05", "-1", "600", "5 "] {
            let lines = format!("gluur_mark=1\0gluur_n=0x7\0gluur_keep=a\0{IDLE}={bad}\0");
            assert_eq!(read(&with(&lines)), Some((7, A, None)), "{bad:?}");
            let all = [read(&with(&lines)), None];
            assert_eq!(writes(&all, B), [(1, text(8, B, None))]);
        }
    }

    /// Stores marks one after the other, and looks at what counts when any write ends before, in the middle or after.
    #[test]
    fn at_each_moment_the_old_or_the_new_one_counts() {
        for start in [0, 1, LAST - 2, LAST, u32::MAX] {
            let mut card = [text(start.max(1), A, None), [0; SIZE]];
            if start == 0 {
                card[0] = [0; SIZE];
            }
            let all = |card: &[[u8; SIZE]; 2]| [read(&card[0]), read(&card[1])];
            let counts = |card: &_| newest(&all(card)).and_then(|n| all(card)[n]);
            for mark in [B, A, B, A, A, B] {
                let old = counts(&card).map(|c| c.1);
                for (place, new) in writes(&all(&card), mark) {
                    let mut torn = card;
                    torn[place][..100].copy_from_slice(&new[..100]);
                    torn[place][100..].fill(0x55);
                    let is = counts(&torn).map(|c| c.1);
                    assert!(is == old || is == Some(mark), "{start:#x}");
                    card[place] = new;
                    let is = counts(&card).map(|c| c.1);
                    assert!(is == old || is == Some(mark), "{start:#x}");
                }
                let (n, is, _) = counts(&card).unwrap();
                assert_eq!(is, mark);
                assert!(n <= LAST, "the boot loader can count on");
            }
        }
    }
}
