//! A server that accepts updates, and updates for it. The key is made for the tests and belongs to nobody.

#![allow(dead_code)]

use std::process::Command;
use std::sync::{LazyLock, OnceLock};

use gluur_client::Client;
use gluur_update::package::{PublicKey, finish, to_sign};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P384_SHA384_FIXED_SIGNING, EcdsaKeyPair, KeyPair};

use crate::common::{self, Dir, PROGRAM, Server, eventually};

/// Made anew for each run.
static KEYS: LazyLock<[EcdsaKeyPair; 3]> = LazyLock::new(|| {
    std::array::from_fn(|_| {
        let (kind, random) = (&ECDSA_P384_SHA384_FIXED_SIGNING, SystemRandom::new());
        let k = EcdsaKeyPair::generate_pkcs8(kind, &random).unwrap();
        EcdsaKeyPair::from_pkcs8(kind, k.as_ref(), &random).unwrap()
    })
});

fn public(n: usize) -> PublicKey {
    KEYS[n].public_key().as_ref().try_into().unwrap()
}

/// The device knows the keys 0 and 1, but not 2.
pub fn signed(version: &str, board: &str, program: &[u8], by: usize) -> Vec<u8> {
    retiring(version, board, program, by, &[])
}

pub fn retiring(
    version: &str,
    board: &str,
    program: &[u8],
    by: usize,
    retires: &[usize],
) -> Vec<u8> {
    let files = [("gluur".to_owned(), program.to_vec())];
    let retires: Vec<_> = retires.iter().map(|n| public(*n)).collect();
    let version = version.parse().unwrap();
    let list = to_sign(version, &[board.to_owned()], &files, &retires).unwrap();
    let signature = KEYS[by].sign(&SystemRandom::new(), &list).unwrap();
    finish(&list, signature.as_ref().try_into().unwrap(), &files).unwrap()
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
    signed(version, "sim", program(), 0)
}

pub struct Device {
    pub server: Server,
    pub versions: Dir,
}

impl Device {
    pub fn start(trial: &str) -> Self {
        let versions = Dir::new();
        let public =
            [0, 1].map(|n| -> String { public(n).iter().map(|b| format!("{b:02x}")).collect() });
        let folder = versions.0.to_str().unwrap();
        // A fixed port, because the browser must find the next version too.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let listen = port.local_addr().unwrap().to_string();
        drop(port);
        let server = Server::with(&[
            "--versions",
            folder,
            "--update-key",
            &public[0],
            "--update-key",
            &public[1],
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
