//! The size of the attached computer's screen, for boards that must set up their capture for one size.
//!
//! Such a board gets no pictures at all when the computer uses another size. Some drivers measure which size that is, and then it comes next.
//! Otherwise the video role ends and starts again with the next likely size, until pictures come. What was tried goes from one process to the next.

use std::fmt;
use std::str::FromStr;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Size {
    pub width: u16,
    pub height: u16,
}

impl Size {
    pub const fn new(width: u16, height: u16) -> Self {
        Size { width, height }
    }
}

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}", self.width, self.height)
    }
}

impl FromStr for Size {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let wrong = "a size looks like 1280x720, with even sides from 16 to 4096";
        let (w, h) = text.split_once('x').ok_or(wrong)?;
        let side = |t: &str| {
            t.parse()
                .ok()
                .filter(|v: &u16| (16..=4096).contains(v) && v % 2 == 0)
        };
        side(w)
            .zip(side(h))
            .map(|(w, h)| Size::new(w, h))
            .ok_or(wrong)
    }
}

/// The usual sizes up to 1920x1080, the most likely first.
pub const COMMON: [Size; 18] = [
    Size::new(1920, 1080),
    Size::new(1280, 720),
    Size::new(1024, 768),
    Size::new(800, 600),
    Size::new(640, 480),
    Size::new(720, 400),
    Size::new(1280, 1024),
    Size::new(1600, 900),
    Size::new(1680, 1050),
    Size::new(1440, 900),
    Size::new(1280, 800),
    Size::new(1360, 768),
    Size::new(1280, 960),
    Size::new(1152, 864),
    Size::new(1440, 1080),
    Size::new(1400, 1050),
    Size::new(720, 480),
    Size::new(720, 576),
];

/// How the video role should start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Next {
    pub size: Size,
    /// One bit for each size in the list of the board that gave no pictures since something last worked, and after them one for any size
    /// that is not in the list. The two highest bits: all were tried, once or twice, and none worked. The next one: the first in the list
    /// had its second chance.
    pub tried: u32,
}

const ONCE: u32 = 1 << 31;
const TWICE: u32 = 1 << 30;
const AGAIN: u32 = 1 << 29;
/// After so many sizes the first one comes again. A computer that starts can change to it while it is being tried, and a board that saw
/// another size before gets no pictures then.
const FEW: u32 = 4;

impl From<Size> for Next {
    fn from(size: Size) -> Self {
        Next { size, tried: 0 }
    }
}

impl fmt::Display for Next {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{:x}", self.size, self.tried)
    }
}

impl FromStr for Next {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let Some((size, tried)) = text.split_once(',') else {
            return text.parse().map(|s: Size| s.into());
        };
        let tried =
            u32::from_str_radix(tried, 16).map_err(|_| "after the size comes what was tried")?;
        Ok(Next {
            size: size.parse()?,
            tried,
        })
    }
}

/// What the video input shows now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    /// The computer sends something.
    pub starts: bool,
    /// Pictures arrive.
    pub pictures: bool,
    /// What the receiver says about the size, if it can be asked. It can be wrong right after a change.
    pub told: Option<Size>,
}

#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// Something is sent and no picture arrives for so long: the size is another one.
    pub patience: Duration,
    /// The receiver must say the same for so long.
    pub steady: Duration,
    /// Nothing is sent for so long: what comes next can be another computer.
    pub quiet: Duration,
    /// Between tries, after all sizes were tried twice. Each try uses the hardware.
    pub rest: Duration,
}

impl Pace {
    pub const BOARD: Pace = Pace {
        patience: Duration::from_millis(1500),
        steady: Duration::from_secs(3),
        quiet: Duration::from_secs(5),
        rest: Duration::from_secs(60),
    };
}

/// Whether a board can take a size that is not in its list: the width is a multiple of `step`, and it is not smaller or larger than what was
/// ever tried. Pictures have half as many lines of colour, so their number is even.
pub fn fits(size: Size, step: u16) -> bool {
    size.width.is_multiple_of(step)
        && size.height.is_multiple_of(2)
        && (640..=1920).contains(&size.width)
        && (400..=1080).contains(&size.height)
}

pub struct Search {
    list: Vec<Size>,
    /// The board also takes other sizes whose width is a multiple of this. `None`: only those in the list.
    step: Option<u16>,
    pace: Pace,
    now: Next,
    /// With this size, pictures came, or nothing was sent for a while. So if none come now, it may still be the right one: some boards
    /// do not go on by themselves when the signal comes back.
    unclear: bool,
    /// Since when something is sent without pictures, and since when nothing is sent.
    without: Option<Instant>,
    /// Nothing was sent for a while. A computer that wakes up most often has the same size as before.
    woke: bool,
    silent: Option<Instant>,
    told: Option<(Size, Instant)>,
    unusable: Option<Option<Size>>,
}

impl Search {
    /// `list`: at most 28 sizes, the most likely first.
    pub fn new(list: Vec<Size>, now: Next, pace: Pace) -> Self {
        assert!(!list.is_empty() && list.len() <= 28);
        Search {
            list,
            step: None,
            pace,
            now,
            unclear: false,
            without: None,
            woke: false,
            silent: None,
            told: None,
            unusable: None,
        }
    }

    /// Tries a size that is not in the list too, when the board says it and can take it. See [`fits`].
    pub fn with_others(mut self, step: u16) -> Self {
        self.step = Some(step);
        self
    }

    pub fn size(&self) -> Size {
        self.now.size
    }

    /// Whether this is one of the usual sizes.
    pub fn expects(&self, size: Size) -> bool {
        self.list.contains(&size)
    }

    /// The computer sends something that the board cannot capture, and its size if that is known.
    pub fn unusable(&self) -> Option<Option<Size>> {
        self.unusable
    }

    /// Call this often. The answer is how to start again. `may`: a new start is welcome now.
    pub fn look(&mut self, seen: Seen, may: bool, now: Instant) -> Option<Next> {
        self.told = match (seen.told, self.told) {
            (Some(new), Some((old, _))) if new == old => self.told,
            (new, _) => new.map(|s| (s, now)),
        };
        if seen.pictures {
            (self.without, self.silent, self.unusable) = (None, None, None);
            (self.now.tried, self.unclear, self.woke) = (0, true, false);
            return None;
        }
        if !seen.starts {
            (self.without, self.unusable) = (None, None);
            // After a gap it can have another size.
            if self.now.tried & ONCE != 0 {
                self.now.tried = 0;
            }
            if now.duration_since(*self.silent.get_or_insert(now)) >= self.pace.quiet {
                (self.now.tried, self.unclear, self.woke) = (0, true, true);
            }
            return None;
        }
        self.silent = None;
        let since = now.duration_since(*self.without.get_or_insert(now));
        let told = self
            .told
            .filter(|t| now.duration_since(t.1) >= self.pace.steady)
            .map(|t| t.0);
        let other = told.filter(|t| !self.expects(*t));
        let never = other.is_some_and(|t| self.step.is_none_or(|step| !fits(t, step)));
        self.unusable = if never || self.now.tried & ONCE != 0 {
            Some(other)
        } else {
            None
        };
        // While the receiver changes its mind, there is no point in trying.
        let waits = self.told.is_some() && told.is_none();
        if since < self.pace.patience || waits || !may || never {
            return None;
        }
        let rests = self.now.tried & TWICE != 0 && since < self.pace.rest;
        // It says a size that was not tried yet.
        if let Some(t) = told.filter(|t| *t != self.size() && self.now.tried & self.bit(*t) == 0) {
            return Some(self.go(t));
        }
        if rests {
            return None;
        }
        // We tell people to choose the first one, so that one comes every other time.
        if self.now.tried & TWICE != 0 && self.size() != self.list[0] {
            return Some(self.go(self.list[0]));
        }
        if self.woke {
            return Some(self.go(self.size()));
        }
        let failed = self.failed();
        let first = self.bit(self.list[0]);
        let few = (failed & (AGAIN - 1)).count_ones() >= FEW;
        if failed & (ONCE | AGAIN) == 0 && failed & first != 0 && few && self.size() != self.list[0]
        {
            return Some(Next {
                size: self.list[0],
                tried: failed | AGAIN,
            });
        }
        let other = |s: &&Size| **s != self.size();
        let left = self.list.iter().filter(|s| failed & self.bit(**s) == 0);
        if let Some(s) = left.copied().find(|s| other(&s)) {
            return Some(self.go(s));
        }
        // Only this one is left, and it may be the right one after all.
        if self.unclear {
            return Some(self.go(self.size()));
        }
        // The size can have changed while we were looking, so once more, and then slowly.
        let rounds = if failed & ONCE == 0 {
            ONCE
        } else {
            ONCE | TWICE
        };
        let first = self.list.iter().find(other).unwrap_or(&self.list[0]);
        Some(Next {
            size: *first,
            tried: rounds,
        })
    }

    fn bit(&self, size: Size) -> u32 {
        self.list
            .iter()
            .position(|s| *s == size)
            .map_or(1 << self.list.len(), |i| 1 << i)
    }

    /// What was tried, with the size of now if that is over.
    fn failed(&self) -> u32 {
        let now = if self.unclear {
            0
        } else {
            self.bit(self.size())
        };
        self.now.tried | now
    }

    fn go(&self, size: Size) -> Next {
        Next {
            size,
            tried: self.failed(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: Duration = Duration::from_millis(100);

    /// A computer and a board that gets pictures only with the right size. Each start of the role is a new `Search`.
    struct Board {
        list: Vec<Size>,
        search: Search,
        now: Instant,
        starts: Vec<Size>,
        pace: Pace,
        step: Option<u16>,
        /// Pictures do not come back by themselves after the signal was away or had another size.
        broken: bool,
    }

    impl Board {
        fn new(list: &[Size], first: Size) -> Self {
            Board {
                list: list.into(),
                search: Search::new(list.into(), first.into(), Pace::BOARD),
                now: Instant::now(),
                starts: Vec::new(),
                pace: Pace::BOARD,
                step: None,
                broken: false,
            }
        }

        /// A board that measures the size and is right at once.
        fn measures(first: Size, step: u16) -> Self {
            let mut b = Board::new(&COMMON, first);
            (b.pace.steady, b.step) = (Duration::ZERO, Some(step));
            b.search = b.searches(first.into());
            b
        }

        fn searches(&self, next: Next) -> Search {
            let search = Search::new(self.list.clone(), next, self.pace);
            match self.step {
                Some(step) => search.with_others(step),
                None => search,
            }
        }

        fn run(&mut self, screen: Option<Size>, told: Option<Size>, time: Duration) {
            let end = self.now + time;
            while self.now < end {
                self.now += STEP;
                self.broken |= screen != Some(self.search.size());
                let seen = Seen {
                    starts: screen.is_some(),
                    pictures: screen.is_some() && !self.broken,
                    told,
                };
                if let Some(next) = self.search.look(seen, true, self.now) {
                    // As it goes from one process to the next.
                    let next: Next = next.to_string().parse().unwrap();
                    self.starts.push(next.size);
                    self.search = self.searches(next);
                    self.broken = false;
                }
            }
        }

        fn works(&self, size: Size) -> bool {
            self.search.size() == size && !self.broken && self.search.unusable().is_none()
        }
    }

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn every_change_between_two_sizes_is_followed() {
        for from in COMMON {
            for to in COMMON {
                let mut b = Board::new(&COMMON, from);
                b.run(Some(from), None, MINUTE);
                assert!(b.starts.is_empty() && b.works(from));
                b.run(Some(to), None, MINUTE);
                assert!(b.works(to), "{from} to {to}: {:?}", b.starts);
                assert!(
                    b.starts.len() <= COMMON.len() + 1,
                    "{from} to {to}: {:?}",
                    b.starts
                );
                // Then it stays.
                let count = b.starts.len();
                b.run(Some(to), None, 10 * MINUTE);
                assert_eq!(b.starts.len(), count);
            }
        }
    }

    #[test]
    fn the_same_size_after_a_pause_comes_back_soon() {
        for size in COMMON {
            for pause in [1, 4, 6, 100] {
                let mut b = Board::new(&COMMON, size);
                b.run(Some(size), None, MINUTE);
                b.run(None, None, Duration::from_secs(pause));
                b.run(Some(size), None, MINUTE);
                assert!(
                    b.works(size) && b.starts.len() <= COMMON.len() + 1,
                    "{size} {pause}"
                );
            }
        }
        let hd = COMMON[0];
        let mut b = Board::new(&COMMON, hd);
        b.run(None, None, MINUTE);
        assert!(b.starts.is_empty(), "nothing is tried without a signal");
        b.run(Some(hd), None, MINUTE);
        assert_eq!(b.starts, [hd]);
    }

    #[test]
    fn a_computer_that_wakes_up_gets_its_size_first() {
        for size in COMMON {
            let mut b = Board::new(&COMMON, size);
            b.run(Some(size), None, MINUTE);
            b.run(None, None, MINUTE);
            b.run(Some(size), None, MINUTE);
            assert!(b.works(size) && b.starts == [size], "{:?}", b.starts);
        }
    }

    /// Seen in card test 15: the right size was used up, and came back only in the second round.
    #[test]
    fn a_change_to_the_first_size_while_it_is_tried_does_not_cost_a_round() {
        let hd = COMMON[0];
        let mut b = Board::new(&COMMON, hd);
        b.run(Some(COMMON[1]), None, STEP);
        b.run(Some(hd), None, MINUTE);
        assert!(b.works(hd));
        assert_eq!(b.starts, [COMMON[1], COMMON[2], COMMON[3], hd]);
        // Only once in a round.
        let mut b = Board::new(&COMMON, hd);
        b.run(Some(COMMON[17]), None, MINUTE);
        assert!(b.works(COMMON[17]));
        assert_eq!(b.starts.iter().filter(|s| **s == hd).count(), 1);
    }

    #[test]
    fn what_the_receiver_says_goes_first_when_it_is_steady() {
        let (hd, late, wrong) = (COMMON[0], COMMON[17], COMMON[3]);
        let mut b = Board::new(&COMMON, hd);
        b.run(Some(hd), Some(hd), MINUTE);
        // At first it says something wrong.
        b.run(Some(late), Some(wrong), Duration::from_secs(1));
        b.run(Some(late), Some(late), MINUTE);
        assert!(b.works(late) && b.starts == [late], "{:?}", b.starts);
        // It is always wrong: then the list helps.
        b.run(Some(hd), Some(wrong), MINUTE);
        assert!(b.works(hd), "{:?}", b.starts);
        assert_eq!(b.starts[1], wrong);
    }

    #[test]
    fn a_measured_size_is_tried_next() {
        for from in COMMON {
            for to in COMMON.into_iter().filter(|s| *s != from) {
                let mut b = Board::measures(from, 8);
                b.run(Some(to), Some(to), 2 * Pace::BOARD.patience);
                assert!(b.works(to) && b.starts == [to], "{:?}", b.starts);
            }
        }
    }

    #[test]
    fn a_measured_size_that_fails_is_tried_once_in_a_round() {
        let (real, extra) = (COMMON[6], Size::new(1280, 768));
        for wrong in [COMMON[17], extra] {
            let mut b = Board::measures(COMMON[0], 8);
            b.run(Some(real), Some(wrong), MINUTE);
            assert!(b.works(real), "{:?}", b.starts);
            // Then the list, as without it.
            assert_eq!(b.starts[..3], [wrong, COMMON[1], COMMON[2]]);
            assert_eq!(b.starts.iter().filter(|s| **s == wrong).count(), 1);
        }
        // Nothing works: the size comes again, but not all the time.
        let mut b = Board::measures(COMMON[0], 8);
        b.run(Some(Size::new(1366, 768)), Some(extra), 10 * MINUTE);
        assert_eq!(b.search.unusable(), Some(Some(extra)));
        assert!(b.starts.len() < 2 * COMMON.len() + 15, "{:?}", b.starts);
        assert!(b.starts.iter().filter(|s| **s == extra).count() <= 3);
    }

    #[test]
    fn a_measured_size_that_changes_all_the_time_does_not_stop_the_search() {
        let mut b = Board::measures(COMMON[0], 8);
        for i in 0..600 {
            b.run(Some(COMMON[4]), Some(COMMON[10 + i % 2]), STEP);
        }
        assert!(b.works(COMMON[4]), "{:?}", b.starts);
    }

    #[test]
    fn a_size_outside_the_list_is_tried_when_the_board_can_take_it() {
        let size = Size::new(1280, 768);
        let mut b = Board::measures(COMMON[0], 8);
        b.run(Some(size), Some(size), MINUTE);
        assert!(b.works(size) && b.starts == [size], "{:?}", b.starts);
        b.run(Some(COMMON[1]), Some(COMMON[1]), MINUTE);
        assert!(b.works(COMMON[1]));

        for (size, step) in [
            (Size::new(1366, 768), 8),
            (Size::new(1360, 768), 32),
            (Size::new(1920, 1200), 8),
            (Size::new(2560, 1080), 8),
            (Size::new(1280, 767), 8),
            (Size::new(320, 240), 8),
            (Size::new(16, 2), 8),
        ] {
            let mut b = Board::measures(COMMON[0], step);
            b.list.retain(|s| *s != size);
            b.search = b.searches(COMMON[0].into());
            b.run(Some(size), Some(size), 10 * MINUTE);
            assert_eq!(b.search.unusable(), Some(Some(size)));
            assert!(b.starts.is_empty(), "{size}: {:?}", b.starts);
        }
    }

    #[test]
    fn unknown_sizes_are_said_and_tried_seldom() {
        let odd = Size::new(1366, 768);
        let mut b = Board::new(&COMMON, COMMON[0]);
        b.run(Some(odd), Some(odd), 10 * MINUTE);
        assert_eq!(b.search.unusable(), Some(Some(odd)));
        assert!(b.starts.is_empty(), "nothing else can work");

        let mut b = Board::new(&COMMON, COMMON[0]);
        b.run(Some(odd), None, MINUTE);
        assert_eq!(b.search.unusable(), Some(None));
        b.run(Some(odd), None, 10 * MINUTE);
        assert!(b.starts.len() < 2 * COMMON.len() + 11, "{}", b.starts.len());
        // The size that we tell people comes soon, and every other one after a short gap.
        b.run(Some(COMMON[0]), None, 2 * MINUTE + 10 * STEP);
        assert!(b.works(COMMON[0]));
        b.run(Some(odd), None, 5 * MINUTE);
        b.run(None, None, 2 * STEP);
        b.run(Some(COMMON[17]), None, MINUTE);
        assert!(b.works(COMMON[17]));
    }

    #[test]
    fn quick_changes_end_well() {
        let mut b = Board::new(&COMMON, COMMON[0]);
        for i in 0..200 {
            let screen = (i % 7 != 0).then(|| COMMON[i * 5 % COMMON.len()]);
            b.run(
                screen,
                None,
                Duration::from_millis(100 + i as u64 * 37 % 4000),
            );
        }
        b.run(Some(COMMON[9]), None, 2 * MINUTE);
        assert!(b.works(COMMON[9]), "{:?}", b.starts);
    }

    #[test]
    fn nothing_starts_when_it_is_not_welcome() {
        let mut s = Search::new(COMMON.into(), COMMON[0].into(), Pace::BOARD);
        let seen = Seen {
            starts: true,
            pictures: false,
            told: None,
        };
        let now = Instant::now();
        for i in 0..100 {
            assert!(s.look(seen, false, now + i * STEP).is_none());
        }
        assert!(s.look(seen, true, now + 101 * STEP).is_some());
    }

    #[test]
    fn a_board_with_one_size_does_not_start_again_and_again() {
        let mut b = Board::new(&COMMON[..1], COMMON[0]);
        b.run(Some(COMMON[1]), None, 10 * MINUTE);
        assert!(b.starts.len() <= 12, "{:?}", b.starts);
        assert_eq!(b.search.unusable(), Some(None));
        b.run(Some(COMMON[0]), None, 2 * MINUTE);
        assert!(b.works(COMMON[0]));
    }

    #[test]
    fn sizes_are_written_and_read() {
        for bad in [
            "",
            "x",
            "1280",
            "1280x",
            "15x720",
            "1281x720",
            "1280x5000",
            "1280x720,",
            "1280x720,g",
        ] {
            assert!(bad.parse::<Next>().is_err(), "{bad}");
        }
        let n = Next {
            size: COMMON[3],
            tried: ONCE | 5,
        };
        assert_eq!(n.to_string().parse(), Ok(n));
        assert_eq!("1280x720".parse(), Ok(Next::from(COMMON[1])));
    }
}
