//! A server that accepts updates, and updates for it. The key is made for the tests and belongs to nobody.

#![allow(dead_code)]

use std::process::Command;
use std::sync::OnceLock;

use gluur_client::Client;
use gluur_update::package::pack;
use ring::signature::{Ed25519KeyPair, KeyPair};

use crate::common::{self, Dir, PROGRAM, Server, eventually};

pub fn key(n: u8) -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[n; 32]).unwrap()
}

pub fn signed(version: &str, board: &str, program: &[u8], by: u8) -> Vec<u8> {
    let files = [("gluur".to_owned(), program.to_vec())];
    pack(
        version.parse().unwrap(),
        &[board.to_owned()],
        &files,
        &key(by),
    )
    .unwrap()
}

/// The program under test without its debug information, which alone is larger than an update may be.
pub fn program() -> &'static [u8] {
    static ONCE: OnceLock<Vec<u8>> = OnceLock::new();
    ONCE.get_or_init(|| {
        let dir = Dir::new();
        let small = dir.0.join("gluur");
        let mut strip = Command::new("strip");
        let done = strip.arg("-o").arg(&small).arg(PROGRAM).status();
        assert!(done.unwrap().success());
        std::fs::read(small).unwrap()
    })
}

pub fn update(version: &str) -> Vec<u8> {
    signed(version, "sim", program(), 1)
}

pub struct Device {
    pub server: Server,
    pub versions: Dir,
}

impl Device {
    pub fn start(trial: &str) -> Self {
        let versions = Dir::new();
        let public = key(1).public_key().as_ref().to_vec();
        let public: String = public.iter().map(|b| format!("{b:02x}")).collect();
        let folder = versions.0.to_str().unwrap();
        // A fixed port, because the browser must find the next version too.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let listen = port.local_addr().unwrap().to_string();
        drop(port);
        let server = Server::with(&[
            "--versions",
            folder,
            "--update-key",
            &public,
            "--trial-time",
            trial,
            "--listen",
            &listen,
        ]);
        Device { server, versions }
    }

    /// Waits until this line was printed so often.
    pub fn says(&self, line: &str, times: usize) {
        eventually(&format!("{times} times \"{line}\""), || {
            let n = self
                .server
                .output
                .text()
                .lines()
                .filter(|l| l.contains(line))
                .count();
            (n >= times).then_some(())
        });
    }

    /// Waits for the n-th start of the server.
    pub fn runs(&self, times: usize) {
        self.says("web: listening on https://", times);
    }

    pub async fn login(&self) -> Client {
        common::other(&self.server).await
    }
}
