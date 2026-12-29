//! Presses keys one after the other: for programs, and for a text that somebody pastes into the page.
//!
//! A pasted text can be a password. It is never stored and never in the log, and neither is its length.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use gluur_core::input::ToInput;
use gluur_core::power::Usb;
use serde::Serialize;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

use crate::App;
use crate::hub::{PageId, ToHub};
use crate::keys::Key;
use crate::layouts::{self, Strokes};

/// The time for one key report, as in the input role.
const PACE: Duration = Duration::from_millis(5);
/// The longest text that a page can send at once. The page knows this number too. That takes 100 seconds, or more with letters that
/// need two keys.
pub const PASTE_MAX: usize = 10_000;
/// So many letters are sent at once, so not more than these come after somebody else took control.
const TOGETHER: usize = 4;
/// A keyboard that the computer let sleep to save power is back by then. When it takes longer, the whole computer was asleep, and nobody knows what
/// is on its screen now.
const WAKE: Duration = Duration::from_secs(1);
/// So long it can take until the input role knows that the computer is gone.
const LOOK: Duration = Duration::from_millis(150);
const SHIFT: Key = Key {
    modifiers: 2,
    key: 0,
};

/// The server is ending.
pub struct Ending;

impl From<Ending> for String {
    fn from(_: Ending) -> String {
        "The server is ending.".into()
    }
}

/// Presses the keys, and holds each for this long. `together` of them are sent at once, and never only a half of what gives one character. Before that, `still` says whether it may go on; `done` hears
/// how many there were.
pub async fn press<E: From<Ending>>(
    hub: &mpsc::Sender<ToHub>,
    page: PageId,
    keys: &[impl Copy + Into<Strokes>],
    hold: Duration,
    together: usize,
    still: impl Fn() -> Result<(), E>,
    done: impl Fn(usize),
) -> Result<(), E> {
    let send = async |event| {
        let sent = hub.send(ToHub::Input { page, event }).await;
        sent.map_err(|_| E::from(Ending))
    };
    let mut count = 0;
    for some in keys.chunks(together) {
        still()?;
        let mut pressed = 0;
        for &one in some {
            let Strokes { first, then } = one.into();
            for k in [Some(first), then].into_iter().flatten() {
                send(k.down()).await?;
                sleep(hold).await;
                send(Key::UP).await?;
                pressed += 1;
            }
        }
        sleep(PACE * 2 * pressed).await;
        count += some.len();
        done(count);
    }
    still()
}

/// How a pasted text ended.
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum End {
    Done,
    /// The person wanted that.
    Stopped,
    /// The person pressed a key of the keyboard meanwhile. Both together could mean anything.
    Keys,
    /// Somebody else has control.
    Control,
    /// The input role does not work.
    Lost,
    /// The computer does not see the keyboard.
    Usb,
    /// The computer slept.
    Asleep,
}

impl From<Ending> for End {
    fn from(_: Ending) -> End {
        End::Lost
    }
}

/// The keys for a text from a page, on a computer with this keyboard layout. `None`: our page does not send this.
pub fn keys(layout: &str, text: &str) -> Option<Vec<Strokes>> {
    let layout = layouts::find(layout)?;
    let keys = text.chars().map(|c| layout.get(&c).copied());
    let keys: Vec<Strokes> = keys.collect::<Option<_>>()?;
    (1..=PASTE_MAX).contains(&keys.len()).then_some(keys)
}

/// Types a pasted text. `typed` is how many letters are done. When this is dropped, it stops, and then everything must be released.
pub async fn paste(app: &App, page: PageId, keys: &[Strokes], typed: &AtomicUsize) -> End {
    let still = || {
        let desk = app.desk.borrow();
        if desk.controller != Some(page) {
            return Err(End::Control);
        }
        if !desk.works() {
            return Err(End::Lost);
        }
        match desk.usb {
            Some(Usb::Ready) => Ok(()),
            Some(Usb::Asleep) => Err(End::Asleep),
            Some(Usb::Unplugged) | None => Err(End::Usb),
        }
    };
    let work = async {
        if still() == Err(End::Asleep) {
            // The key that wakes it does not arrive, and what comes at once does not either. So it is not one of the text.
            for event in [SHIFT.down(), Key::UP] {
                let _ = app.hub.send(ToHub::Input { page, event }).await;
            }
            let mut desk = app.desk.clone();
            let _ = timeout(WAKE, desk.wait_for(|d| d.usb != Some(Usb::Asleep))).await;
        }
        let done = |n| typed.store(n, Ordering::Relaxed);
        press(&app.hub, page, keys, Duration::ZERO, TOGETHER, still, done).await?;
        sleep(LOOK).await;
        still()
    };
    work.await.err().unwrap_or(End::Done)
}

/// Whether this belongs to the keys that somebody presses themself.
pub fn is_by_hand(event: &ToInput) -> bool {
    matches!(event, ToInput::Keyboard { .. } | ToInput::Release)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_typed_completely_or_not_at_all() {
        assert_eq!(keys("us", "aB\n\t").map(|k| k.len()), Some(4));
        for bad in [
            "", "a\u{e9}", "\r\n", "\u{20ac}", "\u{201c}", "a\u{a0}b", "\0",
        ] {
            assert_eq!(keys("us", bad), None, "{bad:?}");
        }
        assert_eq!(keys("de", "\u{e9}\u{20ac}").map(|k| k.len()), Some(2));
        assert_eq!(keys("", "a"), None);
        assert_eq!(keys("US", "a"), None);
        assert!(keys("us", &"a".repeat(PASTE_MAX)).is_some());
        assert!(keys("us", &"a".repeat(PASTE_MAX + 1)).is_none());
        // The longest one fits into one message, also when each letter is a euro sign with its three bytes.
        const { assert!(3 * PASTE_MAX + 100 < crate::live::MESSAGE_MAX) };
    }
}
