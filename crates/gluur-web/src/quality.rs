//! Remembers the chosen quality of the video over a restart.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gluur_core::video::Quality;
use tokio::sync::watch;

use crate::files;
use crate::hub::Desk;

/// A choice is stored when it is this old, so that quick changes do not wear out the memory card.
const AFTER: Duration = Duration::from_secs(2);

fn file(folder: &Path) -> PathBuf {
    folder.join("quality")
}

/// What was chosen last. Anything that we do not know counts as no choice.
pub fn load(folder: &Path) -> Quality {
    let text = std::fs::read_to_string(file(folder)).unwrap_or_default();
    Quality::from_name(text.trim()).unwrap_or_default()
}

/// Stores each new choice, until the hub ends.
pub async fn keep(folder: PathBuf, mut stored: Quality, mut desk: watch::Receiver<Desk>) {
    while desk.changed().await.is_ok() {
        if desk.borrow_and_update().quality.is_none_or(|q| q == stored) {
            continue;
        }
        tokio::time::sleep(AFTER).await;
        let Some(now) = desk.borrow().quality.filter(|q| *q != stored) else {
            continue;
        };
        let path = file(&folder);
        let save = move || files::save(&path, format!("{}\n", now.name()).as_bytes());
        match tokio::task::spawn_blocking(save).await {
            Ok(Ok(())) => stored = now,
            Ok(Err(e)) => crate::log(&format!("the quality of the video cannot be stored: {e}")),
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junk_is_no_choice() {
        let folder = std::env::temp_dir().join(files::hex(&files::random::<8>()));
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(load(&folder), Quality::Sharp);
        for (text, q) in [
            ("smooth\n", Quality::Smooth),
            ("slow", Quality::Slow),
            ("fast", Quality::Sharp),
        ] {
            files::save(&file(&folder), text.as_bytes()).unwrap();
            assert_eq!(load(&folder), q);
        }
        std::fs::write(file(&folder), [0xff, 0]).unwrap();
        assert_eq!(load(&folder), Quality::Sharp);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
