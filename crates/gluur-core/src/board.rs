//! What a board provides. A new board implements these traits in its own crate.

use std::io;
use std::time::Duration;

use crate::input::ToInput;
use crate::video::{Picture, Signal};

/// Captures and encodes the screen of the attached computer.
pub trait VideoSource {
    fn signal(&mut self) -> Signal;

    /// The next picture. Waits at most about `timeout` and returns `None` if there was no new one.
    /// With `complete` the picture must not depend on earlier ones.
    fn next_picture(&mut self, complete: bool, timeout: Duration) -> io::Result<Option<Picture>>;

    /// Nobody watches: stop the hardware until the next call of `next_picture`.
    fn pause(&mut self) {}
}

/// The keyboard and mouse that the attached computer sees.
pub trait InputSink {
    /// The values were checked already.
    fn send(&mut self, event: &ToInput) -> io::Result<()>;
}
