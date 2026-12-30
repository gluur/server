//! The speed of our USB device. The starting process changes it, because the input role must let go of the device for that.

use std::sync::Arc;
use std::time::Duration;

use gluur_core::handoff::{self, FromWeb};
use gluur_core::usb_speed::{Speed, State};
use tokio::net::UnixStream;
use tokio::sync::{Mutex, watch};
use tokio::time::timeout;

/// Longer than the input role may take to end.
const ANSWER: Duration = Duration::from_secs(15);

pub struct UsbSpeed {
    control: Arc<UnixStream>,
    /// `None` until the starting process has said it.
    state: watch::Sender<Option<State>>,
    /// How many changes were asked for. Only one asks at a time.
    turn: Mutex<u8>,
}

/// It did not work, and why is in the log.
#[derive(Debug)]
pub struct Failed;

impl UsbSpeed {
    pub fn new(control: Arc<UnixStream>) -> Self {
        UsbSpeed {
            control,
            state: watch::Sender::new(None),
            turn: Mutex::new(0),
        }
    }

    /// `None`: nobody can choose on this device.
    pub fn state(&self) -> Option<State> {
        self.state.borrow().filter(|s| s.possible)
    }

    pub fn told(&self, state: State) {
        self.state.send_replace(Some(state));
    }

    pub async fn choose(&self, speed: Speed) -> Result<(), Failed> {
        let mut asked = self.turn.lock().await;
        let mut state = self.state.subscribe();
        handoff::send_from_web(&*self.control, &FromWeb::UsbSpeed(speed)).map_err(|_| Failed)?;
        *asked = asked.wrapping_add(1);
        let mine = *asked;
        let answer = state.wait_for(|s| s.is_some_and(|s| s.done == mine));
        let answer = timeout(ANSWER, answer).await.map_err(|_| Failed)?;
        let answer = answer.map_err(|_| Failed)?.ok_or(Failed)?;
        (answer.works && answer.chosen == speed)
            .then_some(())
            .ok_or(Failed)
    }
}
