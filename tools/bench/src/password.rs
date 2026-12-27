//! Argon2id for a few settings, and the hash that the system needs for `root`.

use std::time::Instant;

use argon2::{Algorithm, Argon2, Params, Version};
use sha_crypt::{PasswordHasher, ShaCrypt};

use crate::Result;

/// Memory in MiB and passes.
const SETTINGS: &[(u32, u32)] = &[
    (8, 1),
    (8, 4),
    (12, 3),
    (19, 2),
    (32, 1),
    (32, 3),
    (46, 1),
    (64, 1),
    (64, 3),
];
/// Stop when one setting takes longer than this, because the next takes longer still.
const LONGEST: f64 = 6.0;

fn available_mib() -> Option<u32> {
    let s = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = s.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?;
    let kib: u32 = line.split_whitespace().next()?.parse().ok()?;
    Some(kib / 1024)
}

pub fn run() -> Result<()> {
    let available = available_mib().unwrap_or(0);
    println!("password memory available: {available} MB");
    for &(mib, passes) in SETTINGS {
        if available < mib + 20 {
            println!("password Argon2id {mib} MB, {passes} passes: skipped, too little memory");
            continue;
        }
        let params = Params::new(mib * 1024, passes, 1, Some(32)).map_err(|e| e.to_string())?;
        let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let mut out = [0; 32];
        let start = Instant::now();
        argon
            .hash_password_into(
                b"correct horse battery staple",
                b"0123456789abcdef",
                &mut out,
            )
            .map_err(|e| e.to_string())?;
        let t = start.elapsed().as_secs_f64();
        println!("password Argon2id {mib} MB, {passes} passes: {t:.2} s");
        if t > LONGEST {
            break;
        }
    }
    let rounds = 100_000;
    let how = sha_crypt::Params::new(rounds).map_err(|e| e.to_string())?;
    let how = ShaCrypt::new(sha_crypt::Algorithm::Sha512Crypt, how);
    let start = Instant::now();
    how.hash_password_with_salt(b"correct horse battery staple", b"0123456789ab")
        .map_err(|e| e.to_string())?;
    let t = start.elapsed().as_secs_f64();
    println!("password SHA-512-crypt, {rounds} rounds: {t:.2} s");
    Ok(())
}
