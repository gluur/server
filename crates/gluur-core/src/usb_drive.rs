//! The card as a USB drive for the computer at the USB port. The system does it; we choose when an unused drive closes, and ask for it.
//! See notes/usb-drive.md.

/// The choices of the time after which an unused drive closes, in minutes. 0: never.
pub const MINUTES: [u8; 5] = [0, 1, 5, 15, 60];
/// Longer than the file of the system.
pub const FILE_MAX: usize = 64;

/// What the system says: one line `minutes N`. `None`: it is anything else.
pub fn read(text: &str) -> Option<u8> {
    let n = text.strip_prefix("minutes ")?.strip_suffix('\n')?;
    MINUTES.into_iter().find(|m| m.to_string() == n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_these_choices_count() {
        for m in MINUTES {
            assert_eq!(read(&format!("minutes {m}\n")), Some(m));
        }
        for bad in [
            "",
            "5\n",
            "minutes 5",
            "minutes 2\n",
            "minutes 05\n",
            "minutes 5\nx\n",
        ] {
            assert_eq!(read(bad), None, "{bad:?}");
        }
    }
}
