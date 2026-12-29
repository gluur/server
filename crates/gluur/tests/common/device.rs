//! A server with a program that stands for the system around it, for SSH and the password of `root`.

#![allow(dead_code)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::common::{Dir, Server, eventually, lines};

/// Writes down each run with what it found, and then does what the test wants.
const SYSTEM: &str = r#"#!/bin/sh
d=${0%/*}
{ echo "run $# $(cat "$d/system/ssh" 2>/dev/null) $(cat "$d/system/root-password" 2>/dev/null)"; } >>"$d/runs"
env | sort >"$d/env"
case $(cat "$d/mode" 2>/dev/null) in
fail) exit 3 ;;
no-reset) [ ! -e "$d/system/factory-reset" ] || { rm "$d/system/factory-reset"; exit 7; } ;;
hang) sleep 300 & echo $! >"$d/hangs"; wait ;;
esac
# Like the one of the image.
r=$(cat "$d/system/root-password" 2>/dev/null)
case $r in '' | '!' | '$6$rounds='*) ;; *) exit 4 ;; esac
if [ "$(cat "$d/system/ssh" 2>/dev/null)" = on ] && [ ! -s "$d/system/authorized_keys" ] && [ ! -s "$d/built-in-keys" ]; then
    case $r in '' | '!') exit 5 ;; esac
fi
# It announces the name, if the test wants that. With `taken`, another device has it, and then it counts on as avahi does. With `announce`, it is
# what stands there, or nothing.
if [ -e "$d/gluur-hostname" ]; then
    n=$(grep -x '[A-Za-z0-9-]*' "$d/system/hostname" 2>/dev/null) || n=$(sed -n 's/^default //p' "$d/gluur-hostname")
    if [ -e "$d/taken" ]; then
        number=${n##*-}
        case $number in "$n" | '' | 0* | *[!0-9]*) n=$n-2 ;; *) n=${n%-*}-$((number + 1)) ;; esac
    fi
    if [ -e "$d/announce" ]; then cat "$d/announce"; else echo "$n.local"; fi >"$d/gluur-name.new" && mv "$d/gluur-name.new" "$d/gluur-name"
fi
# The USB drive and the time of a browser, like the one of the image. Both are wishes that it removes.
if [ -e "$d/gluur-usb-drive" ] && [ -e "$d/system/usb-drive-minutes" ]; then
    echo "minutes $(cat "$d/system/usb-drive-minutes")" >"$d/gluur-usb-drive"
fi
if [ -e "$d/system/usb-drive-now" ]; then
    cp "$d/system/usb-drive-now" "$d/opened"
    rm "$d/system/usb-drive-now"
fi
if [ -e "$d/system/clock" ]; then
    cp "$d/system/clock" "$d/clock-taken"
    rm "$d/system/clock"
    printf 'state off\nchecked %s\nserver browser\n' "$(cat "$d/clock-taken")" >"$d/gluur-time"
fi
exit 0
"#;

pub struct Device {
    pub server: Server,
    options: Vec<String>,
}

impl Device {
    pub fn new() -> Self {
        Self::prepared(|_| {})
    }

    /// `before` puts something into the folder first.
    pub fn prepared(before: impl FnOnce(&Path)) -> Self {
        let dir = Dir::new();
        let program = dir.0.join("apply");
        fs::write(&program, SYSTEM).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        before(&dir.0);
        let text = |p: &str| dir.0.join(p).to_str().unwrap().to_owned();
        let options = vec![
            "--system-settings".into(),
            text("system"),
            "--system-changed".into(),
            text("apply"),
            // Most of the time it is not there.
            "--system-keys".into(),
            text("built-in-keys"),
            // The same.
            "--time-file".into(),
            text("gluur-time"),
            "--usb-drive-file".into(),
            text("gluur-usb-drive"),
            "--card-says".into(),
            text("gluur-data"),
            "--hostname-file".into(),
            text("gluur-hostname"),
            "--name-file".into(),
            text("gluur-name"),
            "--reset-file".into(),
            text("gluur-factory-reset"),
        ];
        let words: Vec<_> = options.iter().map(String::as_str).collect();
        let server = Server::in_folder(dir, &words);
        Device { server, options }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.server.dir.0.join(name)
    }

    pub fn read(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.path(name)).ok()
    }

    pub fn root(&self) -> Option<String> {
        self.read("system/root-password")
    }

    pub fn mode(&self, mode: &str) {
        fs::write(self.path("mode"), mode).unwrap();
    }

    pub fn runs(&self) -> Vec<String> {
        lines(&self.path("runs"))
    }

    pub fn restart(&mut self) {
        let options = self.options.clone();
        let words: Vec<_> = options.iter().map(String::as_str).collect();
        self.server.restart(&words);
    }

    /// Waits until `root` has this password, or `None`: no password.
    pub fn root_is(&self, password: Option<&str>) {
        eventually(&format!("root has {password:?}"), || {
            let text = self.root().unwrap_or_else(|| "!\n".into());
            match password {
                None => (text == "!\n").then_some(()),
                Some(p) => (is_hash(&text) && openssl(p, &text) == text).then_some(()),
            }
        });
    }
}

/// The same hash, made by another program.
pub fn openssl(password: &str, like: &str) -> String {
    let salt = like.trim_end().strip_prefix("$6$").unwrap();
    let salt = salt.rsplit_once('$').unwrap().0;
    let mut c = Command::new("openssl")
        .args(["passwd", "-6", "-stdin", "-salt", salt])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut to = c.stdin.take().unwrap();
    writeln!(to, "{password}").unwrap();
    drop(to);
    String::from_utf8(c.wait_with_output().unwrap().stdout).unwrap()
}

/// `$6$rounds=N$SALT$HASH` and a line end.
fn is_hash(text: &str) -> bool {
    text.starts_with("$6$rounds=") && text.ends_with('\n') && text.matches('$').count() == 4
}
