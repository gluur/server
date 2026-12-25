//! The connection of an open page: keys and mouse in, screen out.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use gluur_core::input::ToInput;
use gluur_core::video::Signal;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, interval, timeout};

use crate::App;
use crate::auth::SignedIn;
use crate::hub::{PICTURES_WAITING, ToHub};

/// The largest message from a page. An offer is a few kilobytes.
pub const MESSAGE_MAX: usize = 32 * 1024;
const PING: Duration = Duration::from_secs(10);
const SILENCE: Duration = Duration::from_secs(35);
/// A page that does not take a message for this long is gone.
const SEND: Duration = Duration::from_secs(10);

/// Close codes that the page knows.
const CLOSE_SESSION: u16 = 4001;
const CLOSE_FULL: u16 = 4002;
const CLOSE_BAD: u16 = 4003;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum FromPage {
    Offer { sdp: String },
    Direct,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ToPage {
    Answer {
        sdp: String,
    },
    /// The offer was no good; the page should ask for a direct connection.
    Refused,
    Signal {
        width: u16,
        height: u16,
        fps: u16,
    },
}

fn text(m: &ToPage) -> Message {
    Message::Text(serde_json::to_string(m).unwrap_or_default().into())
}

fn signal(s: Signal) -> Message {
    let (width, height, fps) = match s {
        Signal::None => (0, 0, 0),
        Signal::Active { width, height, fps } => (width, height, fps),
    };
    text(&ToPage::Signal { width, height, fps })
}

/// The same layout as between the roles.
fn event(data: &[u8]) -> Option<ToInput> {
    use gluur_core::link::Message;
    let mut fields = gluur_core::wire::Fields(data);
    let event = ToInput::read(&mut fields).ok()?;
    fields.end().ok()?;
    Some(event)
}

pub async fn run(app: Arc<App>, who: SignedIn, local: SocketAddr, socket: WebSocket) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let page = NEXT.fetch_add(1, Ordering::Relaxed);
    let (mut out, mut incoming) = socket.split();
    let (pictures_in, mut pictures) = mpsc::channel::<Bytes>(PICTURES_WAITING);
    let (replies_in, mut replies) = mpsc::channel::<Message>(4);
    let (accepted_in, accepted) = oneshot::channel();
    let join = ToHub::Join {
        page,
        pictures: pictures_in,
        accepted: accepted_in,
    };
    if app.hub.send(join).await.is_err() {
        return;
    }
    let mut code = CLOSE_FULL;
    if accepted.await == Ok(true) {
        let mut alive = who.alive.clone();
        let mut signals = app.signal.clone();
        signals.mark_changed();

        let send = async {
            let mut ping = interval(PING);
            loop {
                let m = tokio::select! {
                    biased;
                    Some(m) = replies.recv() => m,
                    Ok(()) = signals.changed() => {
                        let s = *signals.borrow_and_update();
                        signal(s)
                    }
                    _ = ping.tick() => Message::Ping(Bytes::new()),
                    Some(p) = pictures.recv() => Message::Binary(p),
                    else => return,
                };
                if !matches!(timeout(SEND, out.send(m)).await, Ok(Ok(()))) {
                    return;
                }
            }
        };
        let receive = async {
            let mut touched = Instant::now();
            // Pings are answered by the browser itself, so silence means that it is gone.
            while let Ok(Some(Ok(m))) = timeout(SILENCE, incoming.next()).await {
                if touched.elapsed() > Duration::from_secs(60) {
                    touched = Instant::now();
                    if !app.auth.touch(&who.id) {
                        return CLOSE_SESSION;
                    }
                }
                let command = match m {
                    Message::Binary(b) => match event(&b) {
                        Some(event) => ToHub::Input { page, event },
                        None => return CLOSE_BAD,
                    },
                    Message::Text(t) => match serde_json::from_str(&t) {
                        Ok(FromPage::Direct) => ToHub::Direct { page },
                        Ok(FromPage::Offer { sdp }) => {
                            let (answer_in, answer) = oneshot::channel();
                            let reached = local.ip().to_canonical();
                            let offer = ToHub::Offer {
                                page,
                                sdp,
                                reached,
                                answer: answer_in,
                            };
                            if app.hub.send(offer).await.is_err() {
                                return CLOSE_BAD;
                            }
                            let reply = match answer.await {
                                Ok(Some(sdp)) => ToPage::Answer { sdp },
                                _ => ToPage::Refused,
                            };
                            if replies_in.send(text(&reply)).await.is_err() {
                                return CLOSE_BAD;
                            }
                            continue;
                        }
                        Err(_) => return CLOSE_BAD,
                    },
                    Message::Close(_) => return CLOSE_BAD,
                    Message::Ping(_) | Message::Pong(_) => continue,
                };
                if app.hub.send(command).await.is_err() {
                    return CLOSE_BAD;
                }
            }
            CLOSE_BAD
        };
        code = tokio::select! {
            () = send => CLOSE_BAD,
            c = receive => c,
            _ = async { while alive.changed().await.is_ok() {} } => CLOSE_SESSION,
        };
        let _ = app.hub.send(ToHub::Leave { page }).await;
    }
    let close = Message::Close(Some(CloseFrame {
        code,
        reason: "".into(),
    }));
    let _ = timeout(Duration::from_secs(1), out.send(close)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_messages_are_accepted() {
        assert!(serde_json::from_str::<FromPage>(r#"{"type":"direct"}"#).is_ok());
        assert!(serde_json::from_str::<FromPage>(r#"{"type":"offer","sdp":"v=0"}"#).is_ok());
        for bad in [
            "",
            "1",
            "{}",
            r#"{"type":"x"}"#,
            r#"{"type":"offer"}"#,
            r#"{"type":"offer","sdp":"","x":1}"#,
        ] {
            assert!(serde_json::from_str::<FromPage>(bad).is_err(), "{bad}");
        }
        assert_eq!(event(&[3]), Some(ToInput::Release));
        for bad in [&[][..], &[3, 3], &[2, 0xff, 0, 0, 0, 0, 0], &[1; 9]] {
            assert_eq!(event(bad), None);
        }
    }
}
