//! How fast our USB device is for the attached computer. See notes/host-control.md.

/// What somebody can choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speed {
    /// Slow at first, and fast when the operating system of the computer asks for it. Only some kernels can do that.
    Automatic,
    /// As fast as the port can.
    Fast,
    /// Always slow, for a computer that has trouble with the others.
    Compatible,
}

impl Speed {
    pub const ALL: [Speed; 3] = [Speed::Automatic, Speed::Fast, Speed::Compatible];

    pub fn name(self) -> &'static str {
        match self {
            Speed::Automatic => "automatic",
            Speed::Fast => "fast",
            Speed::Compatible => "compatible",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Speed::ALL.into_iter().find(|s| s.name() == name)
    }
}

/// What the kernel calls the speeds, and how many Mbit/s they are.
const RATES: [(&str, u16); 4] = [
    ("full-speed", 12),
    ("high-speed", 480),
    ("super-speed", 5000),
    ("super-speed-plus", 10_000),
];

/// The speed in use, in Mbit/s. `None`: no computer uses the port.
pub fn rate(text: &str) -> Option<u16> {
    let is = |r: &(&str, u16)| r.0 == text.trim();
    RATES.into_iter().find(is).map(|r| r.1)
}

/// What is there, for the web role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    /// How many changes of this web role are done, so that it knows its answer. It begins again after 255.
    pub done: u8,
    /// Somebody can choose.
    pub possible: bool,
    /// [`Speed::Automatic`] is one of the choices.
    pub automatic: bool,
    /// The last change worked.
    pub works: bool,
    pub chosen: Speed,
    /// In Mbit/s, see [`rate`].
    pub now: Option<u16>,
}

impl State {
    pub(crate) fn encode(&self) -> [u8; 5] {
        let flags = [self.possible, self.automatic, self.works];
        let flags = flags.iter().rev().fold(0, |all, f| all << 1 | u8::from(*f));
        let [low, high] = self.now.unwrap_or(0).to_le_bytes();
        [self.done, flags, self.chosen as u8, low, high]
    }

    pub(crate) fn decode(data: &[u8]) -> Option<Self> {
        let [done, flags @ 0..8, chosen, low, high] = *data else {
            return None;
        };
        let now = match u16::from_le_bytes([low, high]) {
            0 => None,
            n => Some(RATES.into_iter().find(|r| r.1 == n)?.1),
        };
        Some(State {
            done,
            possible: flags & 1 != 0,
            automatic: flags & 2 != 0,
            works: flags & 4 != 0,
            chosen: *Speed::ALL.get(usize::from(chosen))?,
            now,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_rates_are_known_or_nothing() {
        for s in Speed::ALL {
            assert_eq!(Speed::from_name(s.name()), Some(s));
        }
        for bad in ["", "Fast", "fast\n", "slow"] {
            assert_eq!(Speed::from_name(bad), None, "{bad:?}");
        }
        assert_eq!(rate("high-speed\n"), Some(480));
        assert_eq!(rate("full-speed\n"), Some(12));
        assert_eq!(rate("UNKNOWN\n"), None);
    }
}
