//! The name of the device: who may change it, what that ends, and the certificate that follows it. See notes/hostname.md.

use std::sync::Arc;
use std::time::Duration;

use gluur_core::hostname::{Hostname, Naming};
use gluur_core::system::Change;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::App;
use crate::cert::Wanted;
use crate::system::Failed;

/// So long a name must stay until the certificate follows it by itself. After a start another device may seem to have ours for a moment.
const STAYS: Duration = Duration::from_secs(10);
/// When the certificate could not be stored.
const AGAIN: Duration = Duration::from_secs(60);
/// So long a person waits for the name that the system really got. It asks the network first whether somebody else has it.
const ANNOUNCED: Duration = Duration::from_secs(15);

fn naming(app: &App) -> Naming {
    app.system.state().map(|s| s.naming).unwrap_or_default()
}

/// What the certificate should be for.
fn wanted<'a>(n: &'a Naming, used: &'a str) -> Wanted<'a> {
    Wanted {
        host: n.wanted().map_or("", Hostname::name),
        used,
        default: n.default.as_ref().map_or("", Hostname::name),
    }
}

/// The system takes a name from us, and says so.
pub fn is_possible(app: &App) -> bool {
    naming(app).default.is_some()
}

/// The first parts of all names under which the network can know the device now, in small letters.
fn labels(n: &Naming) -> Vec<String> {
    let used = n.used.split('.').next().unwrap_or_default();
    let mut all: Vec<String> = [n.wanted().map_or("", Hostname::name), used]
        .iter()
        .filter(|l| !l.is_empty())
        .map(|l| l.to_ascii_lowercase())
        .collect();
    all.dedup();
    all
}

/// What the page shows. `user` sees the titles of the own passkeys, and of others only whose they are.
pub fn show(app: &App, user: &str) -> Value {
    let n = naming(app);
    let Some(default) = &n.default else {
        return json!({ "possible": false });
    };
    json!({
        "possible": true,
        "name": n.chosen.as_ref().map_or("", Hostname::name),
        "default": default.name(),
        "used": n.used,
        "settled": n.is_settled(),
        "ownCertificate": app.certificate.info().1,
        "passkeys": app.auth.passkeys_of(&labels(&n), user),
    })
}

/// Gives the device another name, or none. When this is over, the certificate has it too.
pub async fn change(app: &App, name: Option<Hostname>) -> Result<(), Failed> {
    let mut turn = app.system.turn().await;
    turn.ask(Change::Name(name)).await?;
    drop(turn);
    let mut state = app.system.follow();
    let settled = state.wait_for(|s| s.as_ref().is_some_and(|s| s.naming.is_settled()));
    let _ = timeout(ANNOUNCED, settled).await;
    let n = naming(app);
    let used = if n.is_settled() { &n.used[..] } else { "" };
    if n.wanted().is_some() {
        // The name is there, so this is no failure. `keep` tries it again.
        let _ = app.certificate.follow(wanted(&n, used), true);
    }
    Ok(())
}

/// For ever: our own certificate gets the name that the device really has, also when another device had it first.
pub async fn keep(app: Arc<App>) {
    let mut state = app.system.follow();
    let mut since = (String::new(), Instant::now());
    loop {
        let n = state.borrow_and_update().as_ref().map(|s| s.naming.clone());
        let n = n.unwrap_or_default();
        if n.used != since.0 {
            since = (n.used.clone(), Instant::now() + STAYS);
        }
        let wanted = wanted(&n, &n.used);
        let changed = async {
            if state.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        if n.used.is_empty() || !app.certificate.needs(wanted) {
            changed.await;
            continue;
        }
        tokio::select! {
            () = changed => continue,
            () = sleep_until(since.1) => {}
        }
        if app.certificate.follow(wanted, false).is_err() {
            sleep(AGAIN).await;
        }
    }
}
