//! Handing video from one process to another. The sender waits for an answer after each picture, so the time covers both sides
//! and two switches between the processes.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::Duration;

use memmap2::{Mmap, MmapMut};
use rustix::fs::MemfdFlags;

use crate::{Result, mb_per_s, repeat};

const TIME: Duration = Duration::from_millis(1000);
const SHARED: usize = 1 << 20;

/// Reads something out of each cache line, as a receiver that uses the data must.
fn touch(data: &[u8]) -> u8 {
    data.iter().step_by(64).fold(0, |a, b| a ^ b)
}

#[allow(unsafe_code)]
fn map(file: &File) -> Result<Mmap> {
    // SAFETY: the file is private to this test and keeps its size; the processes take turns.
    Ok(unsafe { Mmap::map(file)? })
}

#[allow(unsafe_code)]
fn map_mut(file: &File) -> Result<MmapMut> {
    // SAFETY: as in `map`.
    Ok(unsafe { MmapMut::map_mut(file)? })
}

/// Messages: a 4-byte length, then the data (only for "socket"). The answer is one byte.
pub fn child(mode: &str) -> Result<()> {
    let mut sock = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    let shared = File::from(std::io::stdout().as_fd().try_clone_to_owned()?);
    let mapped = if mode == "mapped" {
        Some(map(&shared)?)
    } else {
        None
    };
    let mut buf = vec![0; SHARED];
    let mut head = [0; 4];
    while sock.read_exact(&mut head).is_ok() {
        let len = u32::from_le_bytes(head) as usize;
        if len > SHARED {
            return Err("message too long".into());
        }
        let x = match (mode, &mapped) {
            ("socket", _) => {
                sock.read_exact(&mut buf[..len])?;
                touch(&buf[..len])
            }
            ("file", _) => {
                shared.read_exact_at(&mut buf[..len], 0)?;
                touch(&buf[..len])
            }
            (_, Some(m)) => {
                // Copy once, so that a sender cannot change data that was already checked.
                buf[..len].copy_from_slice(&m[..len]);
                touch(&buf[..len])
            }
            _ => return Err("unknown mode".into()),
        };
        sock.write_all(&[x])?;
    }
    Ok(())
}

fn case(mode: &str, label: &str, sizes: &[usize]) -> Result<()> {
    let (mut sock, theirs) = UnixStream::pair()?;
    let shared = File::from(rustix::fs::memfd_create(
        "gluur-bench",
        MemfdFlags::CLOEXEC,
    )?);
    shared.set_len(SHARED as u64)?;
    let mut mapped = map_mut(&shared)?;
    let mut child = Command::new(std::env::current_exe()?)
        .args(["--ipc-child", mode])
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .stdout(Stdio::from(OwnedFd::from(shared.try_clone()?)))
        .spawn()?;
    for &size in sizes {
        let data = vec![0x5a; size];
        let mut answer = [0];
        let (n, t) = repeat(TIME, || {
            match mode {
                "socket" => {}
                "file" => shared.write_all_at(&data, 0)?,
                _ => mapped[..size].copy_from_slice(&data),
            }
            sock.write_all(&(size as u32).to_le_bytes())?;
            if mode == "socket" {
                sock.write_all(&data)?;
            }
            sock.read_exact(&mut answer)?;
            Ok(())
        })?;
        println!(
            "ipc {label}, {size} bytes: {:.3} ms per message, {:.1} MB/s",
            t.as_secs_f64() * 1e3 / f64::from(n),
            mb_per_s(n as usize * size, t)
        );
    }
    drop(sock);
    child.wait()?;
    Ok(())
}

pub fn run() -> Result<()> {
    case("socket", "Unix socket", &[16, 40_000, 200_000])?;
    case("mapped", "shared memory, mapped", &[40_000, 200_000])?;
    case(
        "file",
        "shared memory, read and write calls",
        &[40_000, 200_000],
    )
}
