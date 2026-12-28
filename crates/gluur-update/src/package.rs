//! The file with an update.
//!
//! ```text
//! GLUUR UPDATE 1\n      15 bytes
//! length of the list    4 bytes, the most significant one first
//! signature             96 bytes, ECDSA with P-384 and SHA-384, over the first line and the list: r and s, 48 bytes each
//! list                  TOML: version, boards, each file with its size and SHA-256, and keys that no longer count
//! the files             one after another, in the order of the list
//! ```
//!
//! There are two kinds. One has a server: the file `gluur`, and others if it needs them. The other one has a whole system: the list has the
//! version of the system as `system`, and the files are `kernel` and `system`, both and nothing else. The server is inside of that system, and
//! `version` is still the one of the server.
//!
//! Before the signature is checked, we look at nothing but the length. Everything afterwards comes from whoever has the key.
//!
//! There are two keys, one for daily use and one that is kept offline, and each of them is enough. An update can retire the other key, never
//! the one that signed it, so one is always left. That is written down beside the versions, so it also counts for the older versions that are
//! still on the device.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use gluur_core::stored::Stored;
use ring::signature::{ECDSA_P384_SHA384_FIXED, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Version;
use crate::releases::{Kind, Wanted};

const START: &[u8; 15] = b"GLUUR UPDATE 1\n";
const LIST_MAX: usize = 16 * 1024;
const FILES_MAX: usize = 16;
/// The largest update of the server, with everything.
const SERVER_MAX: u64 = 64 * 1024 * 1024;
/// The largest update of a system. The places on the card are smaller.
pub const SIZE_MAX: u64 = 512 * 1024 * 1024;
/// The files of a whole system, in this order.
pub const SYSTEM: [&str; 2] = ["kernel", "system"];
/// What was written goes to the card after so many bytes, so that it does not fill the memory.
const TOGETHER: u64 = 4 << 20;
const BLOCK: usize = 128 * 1024;

/// The program in each version.
pub const PROGRAM: &str = "gluur";
/// The name under which the list is kept beside the files.
pub const LIST: &str = "list.toml";
/// Where a version is until it is complete. No version has this name.
const UNFINISHED: &str = "unfinished";

/// The fingerprints of the keys that no longer count, one on each line.
const RETIRED: &str = "retired";

/// A point on P-384: 4, then x and y.
pub type PublicKey = [u8; 97];
pub type Signature = [u8; 96];

/// The keys whose signatures count: the one for daily use, and the one that is kept offline. Only the owner has the private ones, see
/// `notes/signing-keys.md`. Each is a line `built_in("04...")`, as `gluur-sign public` prints it. A test compares them with the files in `keys/`.
pub const KEYS: &[PublicKey] = &[
    built_in(
        "04f156e97bcc7fd30690e263aac8dfcaef700038ee8bc97b762c7cffa29d6739bc4a211b96749db09ab47c65e37810952b553bbe3775706788ce50f5a1155480ee86421941edd9c91642e1b790650ce5fb564c38ee9068f79992696e96640f69de",
    ),
    built_in(
        "047db5c953d3ce660cec28c52dea98a7281bb9cc1f5e7f7aacc117e088335b5acacb8a026501a2eac6ad8434611e0dd3c21370037c9c49965179665e70bd3e9a646753de183951ae7ff32f7a2f4e5afe6294185959e2118b6cc5580cb2136e7077",
    ),
];

const _: () = assert!(
    KEYS.is_empty() || KEYS.len() == 2,
    "with only one key nobody could replace it"
);

/// Reads the 194 hexadecimal digits of a key.
pub const fn public_key(text: &str) -> Option<PublicKey> {
    const fn digit(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => 255,
        }
    }
    let text = text.as_bytes();
    let mut key = [0; 97];
    if text.len() != 2 * key.len() {
        return None;
    }
    let mut i = 0;
    while i < key.len() {
        let (a, b) = (digit(text[2 * i]), digit(text[2 * i + 1]));
        if a == 255 || b == 255 {
            return None;
        }
        key[i] = 16 * a + b;
        i += 1;
    }
    if key[0] == 4 { Some(key) } else { None }
}

/// For [`KEYS`]. A mistake stops the build.
const fn built_in(text: &str) -> PublicKey {
    match public_key(text) {
        Some(k) => k,
        None => panic!("a key has 194 hexadecimal digits and begins with 04"),
    }
}

/// The short name of a key.
pub fn fingerprint(key: &PublicKey) -> String {
    hex(&Sha256::digest(key))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct List {
    /// The version of the server.
    pub version: Version,
    /// The version of the whole system, if that is what it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<Version>,
    /// The boards for which it is.
    pub boards: Vec<String>,
    pub files: Vec<Entry>,
    /// The fingerprints of keys that no longer count from now on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retires: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

/// Why an update was not installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Problem {
    /// This is no update for Gluur.
    Form = 1,
    /// Nobody whom we trust signed it.
    Signature,
    /// It is for another board.
    Board,
    /// It is not newer than what runs.
    Old,
    /// It changed after it was signed.
    Damaged,
    /// It ended too early.
    Cut,
    Full,
    Storage,
    /// It has a system, and this device can only get a new server.
    Systems,
    /// The kernel or the system is larger than its place.
    Large,
    /// The system that runs is still on trial, so the other one must stay as it is.
    Trial,
    /// It could not be read back as it was written.
    Written,
    /// It has another version than the one that the person chose.
    Other,
}

impl Problem {
    pub const ALL: [Problem; 13] = [
        Problem::Form,
        Problem::Signature,
        Problem::Board,
        Problem::Old,
        Problem::Damaged,
        Problem::Cut,
        Problem::Full,
        Problem::Storage,
        Problem::Systems,
        Problem::Large,
        Problem::Trial,
        Problem::Written,
        Problem::Other,
    ];

    fn reading(e: io::Error) -> Self {
        let _ = e;
        Problem::Cut
    }

    fn writing(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::StorageFull {
            Problem::Full
        } else {
            gluur_core::log!("update: {e}");
            Problem::Storage
        }
    }
}

impl List {
    /// Names that stay in the folder, one program or one whole system, and a size with an end.
    fn is_sound(&self) -> bool {
        let good = |n: &str| {
            let letters = |c: u8| c.is_ascii_alphanumeric() || b"._-".contains(&c);
            (1..=64).contains(&n.len())
                && !n.starts_with('.')
                && n.bytes().all(letters)
                && n != LIST
        };
        let names: std::collections::BTreeSet<_> = self.files.iter().map(|f| &f.name).collect();
        let size = self
            .files
            .iter()
            .try_fold(0u64, |n, f| n.checked_add(f.size));
        let is_part = |f: &Entry| SYSTEM.contains(&f.name.as_str());
        let complete = match self.system {
            None => {
                self.files.iter().any(|f| f.name == PROGRAM)
                    // Somebody forgot to say that it is a system.
                    && !self.files.iter().any(is_part)
            }
            Some(_) => {
                self.files.iter().map(|f| f.name.as_str()).eq(SYSTEM)
                    && self.files.iter().all(|f| f.size > 0)
            }
        };
        let most = self.system.map_or(SERVER_MAX, |_| SIZE_MAX);
        // What is between two tags is not for others.
        self.version.is_tagged()
            && self.system.is_none_or(|s| s.is_tagged())
            && self.retires.iter().all(|f| is_fingerprint(f))
            && self.retires.len() <= KEYS_MAX
            && self.files.iter().all(|f| good(&f.name))
            && names.len() == self.files.len()
            && self.files.len() <= FILES_MAX
            && complete
            && size.is_some_and(|s| s <= most)
    }
}

const KEYS_MAX: usize = 8;

pub fn is_fingerprint(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// The keys that no longer count on this device, for [`Device::retired`]. Without the file there are none. A line that is damaged retires nothing: otherwise a
/// damaged disk would end all updates.
pub fn retired(versions: &Path) -> Result<Vec<String>, Problem> {
    let text = match fs::read(versions.join(RETIRED)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        t => t.map_err(Problem::writing)?,
    };
    let text = String::from_utf8_lossy(&text);
    let lines = text.lines().filter(|l| is_fingerprint(l));
    Ok(lines.map(str::to_owned).collect())
}

/// Writes down that these keys no longer count, in one step that also survives a power cut.
pub fn retire(versions: &Path, new: &[String]) -> Result<(), Problem> {
    // Each is one line of the file, so nothing else may get in.
    if !new.iter().all(|f| is_fingerprint(f)) {
        return Err(Problem::Form);
    }
    let mut all = retired(versions)?;
    let old = all.len();
    for n in new {
        if !all.contains(n) {
            all.push(n.clone());
        }
    }
    if all.len() == old {
        return Ok(());
    }
    let path = versions.join("retired.new");
    let store = || {
        let mut f = File::create(&path)?;
        f.write_all((all.join("\n") + "\n").as_bytes())?;
        f.sync_all()?;
        fs::rename(&path, versions.join(RETIRED))?;
        File::open(versions)?.sync_all()
    };
    store().map_err(Problem::writing)
}

/// The device that gets an update.
pub struct Device<'a> {
    pub keys: &'a [PublicKey],
    pub board: &'a str,
    /// The version of the server that runs.
    pub server: Version,
    /// The version of the system that runs, if the device has two of them.
    pub system: Option<Version>,
    /// The folder with the versions of the server. With two systems it is the one of the system that runs.
    pub versions: &'a Path,
    /// The fingerprints of keys that no longer count.
    pub retired: &'a [String],
    /// Only this one, if a person chose it from the public list. An older one with a good signature must not come in its place.
    pub wanted: Option<Wanted>,
}

/// What the role that installs an update cannot do itself.
pub trait Helper {
    /// Opens the places for a kernel and a system of these sizes.
    fn open(&mut self, sizes: [u64; 2]) -> Result<[File; 2], Problem>;
    /// Writes down that these keys no longer count, for both systems. See [`retire`].
    fn retire(&mut self, keys: &[String]) -> Result<(), Problem>;
}

/// What was installed. It does not run yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Installed {
    Server(Version),
    System(Version),
}

/// Reads an update and installs it. A new server is not there before all of it is right. A new system replaces the one that does not run, and
/// it is on the card and right when this returns.
pub fn install(
    from: &mut impl Read,
    device: &Device<'_>,
    helper: &mut dyn Helper,
) -> Result<Installed, Problem> {
    let mut keys = device.keys.to_vec();
    keys.retain(|k| !device.retired.contains(&fingerprint(k)));
    let (list, text) = read_list(from, &keys)?;
    if !list.boards.iter().any(|b| b == device.board) {
        return Err(Problem::Board);
    }
    let is = Wanted {
        kind: list.system.map_or(Kind::Server, |_| Kind::System),
        version: list.system.unwrap_or(list.version),
    };
    if device.wanted.is_some_and(|w| w != is) {
        return Err(Problem::Other);
    }
    // An old version with a known hole must not come back this way.
    if let Some(new) = list.system {
        let running = device.system.ok_or(Problem::Systems)?;
        // Perhaps only the system is new, and its server is the same.
        if new <= running || list.version < device.server {
            return Err(Problem::Old);
        }
        write_system(from, &list, helper)?;
        return Ok(Installed::System(new));
    }
    if list.version <= device.server {
        return Err(Problem::Old);
    }
    install_server(from, &list, &text, device, helper)?;
    Ok(Installed::Server(list.version))
}

/// How much of a kernel is held back. No kernel can be loaded without its beginning.
const BEGINNING: usize = 4096;

/// Writes both parts to their places, and reads them back afterwards. The places are opened after everything else was checked.
///
/// The beginning of the kernel is written last, when everything else is right and on the card. So whatever happens before, and whoever marks
/// this system for a start: it cannot start.
fn write_system(from: &mut impl Read, list: &List, helper: &mut dyn Helper) -> Result<(), Problem> {
    let [kernel, system] = &list.files[..] else {
        return Err(Problem::Form);
    };
    let [mut to_kernel, mut to_system] = helper.open([kernel.size, system.size])?;
    // Before anything else of the old kernel goes, or a power cut could leave its beginning with something else behind it.
    erase(&mut to_kernel).map_err(Problem::writing)?;
    let mut beginning = Vec::new();
    let mut kernel_without = Hold {
        to: &mut to_kernel,
        first: &mut beginning,
    };
    copy(from, kernel, &mut kernel_without)?;
    copy(from, system, &mut to_system)?;
    end(from)?;
    read_back(&to_kernel, kernel, &beginning)?;
    read_back(&to_system, system, &[])?;
    helper.retire(&list.retires)?;
    let write = |place: &mut File| {
        place.seek(SeekFrom::Start(0))?;
        place.write_all(&beginning)?;
        place.sync_all()
    };
    let written = write(&mut to_kernel).map_err(Problem::writing);
    let whole = written.and_then(|()| read_back(&to_kernel, kernel, &[]));
    if whole.is_err() {
        // If this fails too, the card is broken, and nothing more can be done.
        let _ = erase(&mut to_kernel);
    }
    whole
}

/// After this, there is no kernel that can be loaded.
fn erase(kernel: &mut File) -> io::Result<()> {
    let place = kernel.seek(SeekFrom::End(0))?;
    kernel.seek(SeekFrom::Start(0))?;
    std::io::copy(&mut io::repeat(0).take(place.min(BEGINNING as u64)), kernel)?;
    kernel.sync_all()?;
    kernel.seek(SeekFrom::Start(0))?;
    Ok(())
}

/// Where a file of an update goes.
trait Target: Write {
    fn store(&mut self) -> io::Result<()>;
}

impl Target for File {
    fn store(&mut self) -> io::Result<()> {
        self.sync_all()
    }
}

/// Writes zeros in place of the beginning, and keeps that.
struct Hold<'a> {
    to: &'a mut File,
    first: &'a mut Vec<u8>,
}

impl Write for Hold<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let left = BEGINNING - self.first.len();
        if left == 0 {
            return self.to.write(data);
        }
        let data = &data[..data.len().min(left)];
        self.to.write_all(&vec![0; data.len()])?;
        self.first.extend(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.to.flush()
    }
}

impl Target for Hold<'_> {
    fn store(&mut self) -> io::Result<()> {
        self.to.store()
    }
}

/// Whether the card has what we wrote to it. What the memory still has of it says nothing about that. The card has zeros where `held` belongs.
fn read_back(place: &File, part: &Entry, held: &[u8]) -> Result<(), Problem> {
    let check = || -> io::Result<bool> {
        let mut card = Stored::new(place, BLOCK)?;
        card.go_to(0)?;
        let (mut left, mut hash, mut held) = (part.size, Sha256::new(), held);
        while left > 0 {
            let data = card.read()?;
            // The place is larger than what is in it.
            let data = &data[..data.len().min(left.try_into().unwrap_or(usize::MAX))];
            if data.is_empty() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            left -= data.len() as u64;
            let (zeros, data) = data.split_at(data.len().min(held.len()));
            if zeros.iter().any(|b| *b != 0) {
                return Ok(false);
            }
            let (now, later) = held.split_at(zeros.len());
            hash.update(now);
            hash.update(data);
            held = later;
        }
        Ok(hex(&hash.finalize()) == part.sha256)
    };
    match check() {
        Ok(true) => Ok(()),
        Ok(false) => Err(Problem::Written),
        Err(e) => {
            gluur_core::log!("update: cannot read back the {}: {e}", part.name);
            Err(Problem::Written)
        }
    }
}

fn install_server(
    from: &mut impl Read,
    list: &List,
    text: &[u8],
    device: &Device<'_>,
    helper: &mut dyn Helper,
) -> Result<(), Problem> {
    let (versions, running) = (device.versions, device.server);
    // Before anything is removed: an update that does not fit must not cost the way back.
    let size = list.files.iter().map(|f| f.size).sum::<u64>();
    if !fits(size, room(versions, running).map_err(Problem::writing)?) {
        return Err(Problem::Full);
    }
    // Make room. The versions before this one are gone then, but what runs stays.
    tidy(versions, running).map_err(Problem::writing)?;
    let folder = versions.join(UNFINISHED);
    let result = fill(from, list, text, &folder).and_then(|()| {
        // Before the new version can run: also if that does not work, the key must not count any more.
        helper.retire(&list.retires)?;
        let place = versions.join(list.version.to_string());
        let done = fs::rename(&folder, place).and_then(|()| File::open(versions)?.sync_all());
        done.map_err(Problem::writing)
    });
    if result.is_err() {
        let _ = fs::remove_dir_all(&folder);
    }
    result
}

fn read_list(from: &mut impl Read, keys: &[PublicKey]) -> Result<(List, Vec<u8>), Problem> {
    let mut start = [0; START.len()];
    let mut length = [0; 4];
    from.read_exact(&mut start).map_err(Problem::reading)?;
    from.read_exact(&mut length).map_err(Problem::reading)?;
    let length = u32::from_be_bytes(length) as usize;
    if start != *START || length > LIST_MAX {
        return Err(Problem::Form);
    }
    let mut signature: Signature = [0; 96];
    from.read_exact(&mut signature).map_err(Problem::reading)?;
    let mut signed = START.to_vec();
    signed.resize(START.len() + length, 0);
    from.read_exact(&mut signed[START.len()..])
        .map_err(Problem::reading)?;
    let good = |k: &PublicKey| {
        let key = UnparsedPublicKey::new(&ECDSA_P384_SHA384_FIXED, k);
        key.verify(&signed, &signature).is_ok()
    };
    let signer = keys.iter().find(|k| good(k)).ok_or(Problem::Signature)?;
    let text = signed.split_off(START.len());
    let list = std::str::from_utf8(&text)
        .ok()
        .and_then(|t| toml::from_str::<List>(t).ok())
        .filter(List::is_sound)
        // Otherwise no key could be left.
        .filter(|l| !l.retires.contains(&fingerprint(signer)))
        .ok_or(Problem::Form)?;
    Ok((list, text))
}

/// Stays free, because the state of the server is on the same partition: passwords and sessions must still be stored.
const RESERVE: u64 = 4 << 20;

fn fits(size: u64, room: u64) -> bool {
    size.saturating_add(RESERVE) <= room
}

/// The bytes that are free, or will be after [`tidy`].
fn room(versions: &Path, keep: Version) -> io::Result<u64> {
    let s = rustix::fs::statvfs(versions)?;
    let mut room = s.f_bavail.saturating_mul(s.f_frsize);
    for folder in old(versions, keep)? {
        for f in fs::read_dir(folder)? {
            room = room.saturating_add(f?.metadata()?.len());
        }
    }
    Ok(room)
}

/// All versions except this one, and what is left of an update that did not end.
fn old(versions: &Path, keep: Version) -> io::Result<Vec<PathBuf>> {
    let mut old = Vec::new();
    for e in fs::read_dir(versions)? {
        let e = e?;
        let name = e.file_name();
        let name = name.to_string_lossy();
        let version = name.parse::<Version>();
        if name == UNFINISHED || version.is_ok_and(|v| v != keep) {
            old.push(e.path());
        }
    }
    Ok(old)
}

fn tidy(versions: &Path, keep: Version) -> io::Result<()> {
    old(versions, keep)?.iter().try_for_each(fs::remove_dir_all)
}

/// Copies one file of an update and checks it. All of it is on the card afterwards.
fn copy(from: &mut impl Read, part: &Entry, to: &mut impl Target) -> Result<(), Problem> {
    let mut data = vec![0; BLOCK];
    let (mut left, mut waiting, mut hash) = (part.size, 0, Sha256::new());
    while left > 0 {
        let block = &mut data[..left.min(BLOCK as u64) as usize];
        from.read_exact(block).map_err(Problem::reading)?;
        hash.update(&*block);
        to.write_all(block).map_err(Problem::writing)?;
        left -= block.len() as u64;
        waiting += block.len() as u64;
        if waiting >= TOGETHER {
            to.store().map_err(Problem::writing)?;
            waiting = 0;
        }
    }
    if hex(&hash.finalize()) != part.sha256 {
        return Err(Problem::Damaged);
    }
    to.store().map_err(Problem::writing)
}

/// Nothing may follow after the last file.
fn end(from: &mut impl Read) -> Result<(), Problem> {
    match from.read(&mut [0]).map_err(Problem::reading)? {
        0 => Ok(()),
        _ => Err(Problem::Damaged),
    }
}

fn fill(from: &mut impl Read, list: &List, text: &[u8], folder: &Path) -> Result<(), Problem> {
    let mut make = fs::DirBuilder::new();
    make.mode(0o755).create(folder).map_err(Problem::writing)?;
    let new = |name: &str, mode| {
        let mut o = OpenOptions::new();
        let o = o.write(true).create_new(true).mode(mode);
        o.open(folder.join(name)).map_err(Problem::writing)
    };
    for f in &list.files {
        let mut to = new(&f.name, if f.name == PROGRAM { 0o755 } else { 0o644 })?;
        copy(from, f, &mut to)?;
    }
    end(from)?;
    let mut to = new(LIST, 0o644)?;
    to.write_all(text).map_err(Problem::writing)?;
    to.sync_all().map_err(Problem::writing)?;
    let folder = File::open(folder).and_then(|f| f.sync_all());
    folder.map_err(Problem::writing)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether the files of an installed version are still as they were. This finds damage of the disk, not an attacker: whoever can write there is
/// root already.
pub fn is_whole(folder: &Path, version: Version) -> bool {
    let whole = || -> io::Result<bool> {
        let list = fs::read_to_string(folder.join(LIST))?;
        let list: List = toml::from_str(&list).map_err(io::Error::other)?;
        let mut data = vec![0; BLOCK];
        for f in &list.files {
            let mut file = File::open(folder.join(&f.name))?;
            let mut hash = Sha256::new();
            loop {
                let n = file.read(&mut data)?;
                if n == 0 {
                    break;
                }
                hash.update(&data[..n]);
            }
            if hex(&hash.finalize()) != f.sha256 {
                return Ok(false);
            }
        }
        Ok(list.version == version && list.system.is_none() && list.is_sound())
    };
    whole().unwrap_or(false)
}

/// What must be signed for an update with these files. Only for the tool that makes releases, and for tests. With the version of a
/// system the files are its two parts.
pub fn to_sign(
    version: Version,
    system: Option<Version>,
    boards: &[String],
    files: &[(String, Vec<u8>)],
    retires: &[PublicKey],
) -> io::Result<Vec<u8>> {
    let entry = |(name, data): &(String, Vec<u8>)| Entry {
        name: name.clone(),
        size: data.len() as u64,
        sha256: hex(&Sha256::digest(data)),
    };
    let list = List {
        version,
        system,
        boards: boards.to_vec(),
        files: files.iter().map(entry).collect(),
        retires: retires.iter().map(fingerprint).collect(),
    };
    if !list.is_sound() || boards.is_empty() {
        return Err(io::Error::other(
            "an update needs a board and versions of tags. One of a server also needs a file `gluur`, plain names and at most 64 MB; one of a system has only `kernel` and `system`, with at most 512 MB",
        ));
    }
    let text = toml::to_string(&list).map_err(io::Error::other)?;
    if text.len() > LIST_MAX {
        return Err(io::Error::other("the list is too long"));
    }
    Ok([START, text.as_bytes()].concat())
}

/// Puts together what was signed, the signature and the files. [`check`] says whether they belong together.
pub fn finish(
    signed: &[u8],
    signature: &Signature,
    files: &[(String, Vec<u8>)],
) -> io::Result<Vec<u8>> {
    let list = signed
        .strip_prefix(START)
        .ok_or_else(|| io::Error::other("this is not what was to be signed"))?;
    let mut out = START.to_vec();
    out.extend_from_slice(&(list.len() as u32).to_be_bytes());
    out.extend_from_slice(signature);
    out.extend_from_slice(list);
    for (_, data) in files {
        out.extend_from_slice(data);
    }
    Ok(out)
}

/// Whether an update is complete and signed with one of these keys. It stores nothing.
pub fn check(update: &[u8], keys: &[PublicKey]) -> Result<List, Problem> {
    let mut rest = update;
    let (list, _) = read_list(&mut rest, keys)?;
    for f in &list.files {
        let size = usize::try_from(f.size).map_err(|_| Problem::Form)?;
        let (data, after) = rest.split_at_checked(size).ok_or(Problem::Cut)?;
        if hex(&Sha256::digest(data)) != f.sha256 {
            return Err(Problem::Damaged);
        }
        rest = after;
    }
    if rest.is_empty() {
        Ok(list)
    } else {
        Err(Problem::Damaged)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P384_SHA384_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
    use std::sync::LazyLock;
    use std::sync::atomic::{AtomicU32, Ordering};

    pub struct Dir(pub PathBuf);
    impl Dir {
        pub fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let d = std::env::temp_dir().join(format!("gluur-update-{}-{n}", std::process::id()));
            fs::create_dir(&d).unwrap();
            Dir(d)
        }
        fn names(&self) -> Vec<String> {
            let all = fs::read_dir(&self.0).unwrap();
            let mut all: Vec<_> = all
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            all.sort();
            all
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Three keys that are made anew for each run, so nothing can ever trust them.
    fn key(n: usize) -> (&'static EcdsaKeyPair, PublicKey) {
        static KEYS: LazyLock<[EcdsaKeyPair; 3]> = LazyLock::new(|| {
            std::array::from_fn(|_| {
                let (kind, random) = (&ECDSA_P384_SHA384_FIXED_SIGNING, SystemRandom::new());
                let k = EcdsaKeyPair::generate_pkcs8(kind, &random).unwrap();
                EcdsaKeyPair::from_pkcs8(kind, k.as_ref(), &random).unwrap()
            })
        });
        let k = &KEYS[n - 1];
        (k, k.public_key().as_ref().try_into().unwrap())
    }

    fn sign(n: usize, signed: &[u8]) -> Signature {
        let s = key(n).0.sign(&SystemRandom::new(), signed).unwrap();
        s.as_ref().try_into().unwrap()
    }

    type Files<'a> = [(&'a str, &'a [u8])];

    /// Does what the starting process does.
    pub struct With<'a, F>(pub F, pub &'a Path);
    impl<F: FnMut([u64; 2]) -> Result<[File; 2], Problem>> Helper for With<'_, F> {
        fn open(&mut self, sizes: [u64; 2]) -> Result<[File; 2], Problem> {
            (self.0)(sizes)
        }
        fn retire(&mut self, keys: &[String]) -> Result<(), Problem> {
            retire(self.1, keys)
        }
    }

    /// On a device with one system.
    fn install(
        from: &mut impl Read,
        keys: &[PublicKey],
        board: &str,
        server: Version,
        versions: &Path,
    ) -> Result<Version, Problem> {
        let device = Device {
            keys,
            board,
            server,
            system: None,
            versions,
            retired: &retired(versions)?,
            wanted: None,
        };
        let open = |_| panic!("it has no systems");
        match super::install(from, &device, &mut With(open, versions))? {
            Installed::Server(v) => Ok(v),
            i => panic!("{i:?}"),
        }
    }

    fn update_by(n: usize, version: &str, files: &Files<'_>, retires: &[usize]) -> Vec<u8> {
        make(n, version, None, files, retires)
    }

    /// An update with a system.
    pub fn system(system: &str, server: &str, kernel: &[u8], image: &[u8]) -> Vec<u8> {
        let files = [("kernel", kernel), ("system", image)];
        make(1, server, Some(v(system)), &files, &[])
    }

    pub fn our_key() -> PublicKey {
        key(1).1
    }

    fn make(
        n: usize,
        version: &str,
        system: Option<Version>,
        files: &Files<'_>,
        retires: &[usize],
    ) -> Vec<u8> {
        let files: Vec<_> = files
            .iter()
            .map(|(n, d)| (n.to_string(), d.to_vec()))
            .collect();
        let retires: Vec<_> = retires.iter().map(|n| key(*n).1).collect();
        let list = to_sign(v(version), system, &["sim".into()], &files, &retires).unwrap();
        finish(&list, &sign(n, &list), &files).unwrap()
    }

    fn v(s: &str) -> Version {
        s.parse().unwrap()
    }

    fn update(version: &str, files: &Files<'_>) -> Vec<u8> {
        update_by(1, version, files, &[])
    }

    pub fn add(dir: &Dir, version: &str) {
        let u = update(version, &[("gluur", version.as_bytes())]);
        let done = install(&mut &u[..], &[key(1).1], "sim", v("0.0.1"), &dir.0);
        assert_eq!(done, Ok(v(version)));
    }

    #[test]
    fn a_good_update_is_installed_completely() {
        use std::os::unix::fs::PermissionsExt;
        let dir = Dir::new();
        let large = vec![7; 300_000];
        let u = update(
            "1.2.3",
            &[("gluur", b"program"), ("large.bin", &large), ("empty", b"")],
        );
        // The second key counts too, so that keys can be changed.
        let done = install(
            &mut &u[..],
            &[key(3).1, key(1).1],
            "sim",
            v("1.2.2"),
            &dir.0,
        );
        assert_eq!(done, Ok(v("1.2.3")));
        let folder = dir.0.join("1.2.3");
        assert_eq!(fs::read(folder.join("large.bin")).unwrap(), large);
        let mode = |n: &str| fs::metadata(folder.join(n)).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode("gluur"), mode("large.bin")), (0o755, 0o644));
        assert!(is_whole(&folder, v("1.2.3")));
        assert!(!is_whole(&folder, v("1.2.4")));
        fs::write(folder.join("large.bin"), "x").unwrap();
        assert!(!is_whole(&folder, v("1.2.3")));
        assert!(!is_whole(&dir.0, v("1.2.3")));
    }

    #[test]
    fn what_runs_stays_and_the_rest_goes() {
        let dir = Dir::new();
        for name in ["1.0.0", "1.1.0", UNFINISHED, "other"] {
            fs::create_dir(dir.0.join(name)).unwrap();
        }
        fs::write(dir.0.join("state.toml"), "").unwrap();
        let u = update("1.2.0", &[("gluur", b"x")]);
        install(&mut &u[..], &[key(1).1], "sim", v("1.1.0"), &dir.0).unwrap();
        assert_eq!(dir.names(), ["1.1.0", "1.2.0", "other", "state.toml"]);
    }

    #[test]
    fn some_room_is_left_for_the_state() {
        assert!(fits(5, RESERVE + 5));
        assert!(!fits(6, RESERVE + 5));
        assert!(!fits(u64::MAX, u64::MAX - 1));
        let dir = Dir::new();
        fs::create_dir(dir.0.join("1.0.0")).unwrap();
        fs::write(dir.0.join("1.0.0/gluur"), vec![1; 50 << 20]).unwrap();
        let with = |keep: &str| room(&dir.0, v(keep)).unwrap();
        // Others use the disk of the build machine too, so only roughly.
        assert!(with("2.0.0") > with("1.0.0") + (30 << 20));
    }

    /// Whoever has the candidate can install the release, the server alone and the whole system.
    #[test]
    fn the_release_is_newer_than_its_candidate() {
        struct Two(Dir);
        impl Helper for Two {
            fn open(&mut self, _: [u64; 2]) -> Result<[File; 2], Problem> {
                let mut o = OpenOptions::new();
                o.read(true).write(true).create(true).truncate(true);
                Ok(SYSTEM.map(|n| o.open(self.0.0.join(n)).unwrap()))
            }
            fn retire(&mut self, _: &[String]) -> Result<(), Problem> {
                Ok(())
            }
        }
        let rc = v("0.1.0-rc.1");
        let (pair, public) = key(1);
        let sim = ["sim".to_owned()];
        for (new, good) in [
            ("0.1.0", true),
            ("0.1.1", true),
            ("1.0.0", true),
            ("0.1.0-rc.2", true),
            ("0.1.0-rc.1", false),
            ("0.1.0-dev.99", false),
        ] {
            let new = v(new);
            for system in [None, Some(new)] {
                let names: &[&str] = if system.is_some() {
                    &SYSTEM
                } else {
                    &[PROGRAM]
                };
                let files: Vec<_> = names
                    .iter()
                    .map(|n| ((*n).to_owned(), vec![7; 9000]))
                    .collect();
                let list = to_sign(new, system, &sim, &files, &[]).unwrap();
                let signature = pair.sign(&SystemRandom::new(), &list).unwrap();
                let u = finish(&list, signature.as_ref().try_into().unwrap(), &files).unwrap();
                let dir = Dir::new();
                let device = Device {
                    keys: &[public],
                    board: "sim",
                    server: rc,
                    system: Some(rc),
                    versions: &dir.0,
                    retired: &[],
                    wanted: None,
                };
                let done = super::install(&mut &u[..], &device, &mut Two(Dir::new()));
                let installed = match system {
                    Some(s) => Installed::System(s),
                    None => Installed::Server(new),
                };
                assert_eq!(
                    done,
                    if good {
                        Ok(installed)
                    } else {
                        Err(Problem::Old)
                    },
                    "{new}"
                );
            }
        }
    }

    /// Each byte matters, and nothing is left behind.
    #[test]
    fn a_changed_or_cut_update_is_refused() {
        let dir = Dir::new();
        let u = update("1.2.3", &[("gluur", b"program"), ("b", b"second")]);
        let keys = [key(1).1];
        let try_it = |data: &[u8]| install(&mut &data[..], &keys, "sim", v("1.0.0"), &dir.0);
        for i in 0..u.len() {
            let mut bad = u.clone();
            bad[i] ^= 1;
            assert!(try_it(&bad).is_err(), "byte {i}");
            assert_eq!(try_it(&u[..i]), Err(Problem::Cut), "cut at {i}");
            assert!(dir.names().is_empty());
        }
        let longer = [&u[..], b"x"].concat();
        assert_eq!(try_it(&longer), Err(Problem::Damaged));
        let mut last = u.clone();
        *last.last_mut().unwrap() ^= 1;
        assert_eq!(try_it(&last), Err(Problem::Damaged));
        assert!(dir.names().is_empty());
        assert!(try_it(&u).is_ok());
    }

    #[test]
    fn only_newer_versions_for_this_board_from_our_key() {
        let dir = Dir::new();
        let u = update("1.2.3", &[("gluur", b"x")]);
        let ask = |keys: &[PublicKey], board: &str, running: &str| {
            install(&mut &u[..], keys, board, v(running), &dir.0)
        };
        assert_eq!(ask(&[], "sim", "1.0.0"), Err(Problem::Signature));
        assert_eq!(ask(&[key(2).1], "sim", "1.0.0"), Err(Problem::Signature));
        assert_eq!(
            ask(&[key(1).1], "nanokvm-cube", "1.0.0"),
            Err(Problem::Board)
        );
        assert_eq!(ask(&[key(1).1], "sim", "1.2.3"), Err(Problem::Old));
        assert_eq!(ask(&[key(1).1], "sim", "2.0.0"), Err(Problem::Old));
        assert!(dir.names().is_empty());
    }

    /// Also with a good signature no file gets out of its folder.
    #[test]
    fn strange_lists_are_refused() {
        let ok = ("gluur".to_owned(), b"x".to_vec());
        let sim = ["sim".to_owned()];
        for name in [
            "", ".", "..", "../x", "/x", "a/b", ".x", LIST, "gluur", "a b", "\u{e9}", "kernel",
            "system",
        ] {
            let files = [ok.clone(), (name.to_owned(), Vec::new())];
            assert!(
                to_sign(v("1.0.0"), None, &sim, &files, &[]).is_err(),
                "{name}"
            );
        }
        assert!(to_sign(v("1.0.0"), None, &sim, &[("x".into(), Vec::new())], &[]).is_err());
        assert!(to_sign(v("1.0.0"), None, &[], &[ok], &[]).is_err());
        // The same for one that was signed by another tool.
        for list in [
            "version = \"1.0.0\"\nboards = [\"sim\"]\nfiles = [{ name = \"../gluur\", size = 0, sha256 = \"\" }]",
            "version = \"1.0.0\"\nboards = [\"sim\"]\nfiles = [{ name = \"gluur\", size = 9999999999, sha256 = \"\" }]",
            "version = \"1.0.0\"\nboards = [\"sim\"]\nretires = [\"x\"]\nfiles = [{ name = \"gluur\", size = 0, sha256 = \"\" }]",
            "version = \"../x\"\nboards = [\"sim\"]\nfiles = []",
            "x",
            "",
        ] {
            let signed = [START, list.as_bytes()].concat();
            let u = finish(&signed, &sign(1, &signed), &[]).unwrap();
            let dir = Dir::new();
            let r = install(&mut &u[..], &[key(1).1], "sim", v("0.1.0"), &dir.0);
            assert_eq!(r, Err(Problem::Form), "{list}");
        }
        let mut long = START.to_vec();
        long.extend_from_slice(&[0xff; 100]);
        let r = install(
            &mut &long[..],
            &[key(1).1],
            "sim",
            v("0.1.0"),
            Path::new("/nowhere"),
        );
        assert_eq!(r, Err(Problem::Form));
    }

    /// What a device with two systems does with this, and what was written to its places of 3000 and 5000 bytes.
    fn into_places(
        u: &[u8],
        server: &str,
        system: Option<&str>,
    ) -> (Result<Installed, Problem>, Option<[Vec<u8>; 2]>) {
        let dir = Dir::new();
        let paths = SYSTEM.map(|n| dir.0.join(n));
        for (p, size) in paths.iter().zip([3000, 5000]) {
            fs::write(p, vec![0xee; size]).unwrap();
        }
        let mut opened = false;
        let open = |sizes: [u64; 2]| {
            if sizes[0] > 3000 || sizes[1] > 5000 {
                return Err(Problem::Large);
            }
            opened = true;
            let open = |p| OpenOptions::new().read(true).write(true).open(p).unwrap();
            Ok([open(&paths[0]), open(&paths[1])])
        };
        let device = Device {
            keys: &[key(1).1],
            board: "sim",
            server: v(server),
            system: system.map(v),
            versions: &dir.0.join("a"),
            retired: &[],
            wanted: None,
        };
        let r = super::install(&mut &u[..], &device, &mut With(open, &dir.0));
        let there = [&paths[0], &paths[1]].map(|p| fs::read(p).unwrap());
        (r, opened.then_some(there))
    }

    #[test]
    fn a_system_goes_to_its_two_places() {
        let (kernel, image) = (vec![1; 3000], vec![2; 4000]);
        let u = system("2.0.0", "1.5.0", &kernel, &image);
        // The same server is fine, an older one is not.
        for server in ["1.4.0", "1.5.0"] {
            let (r, there) = into_places(&u, server, Some("1.9.0"));
            assert_eq!(r, Ok(Installed::System(v("2.0.0"))));
            let [k, i] = there.unwrap();
            assert_eq!(
                (k, &i[..4000], &i[4000..]),
                (kernel.clone(), &image[..], &[0xee; 1000][..])
            );
        }
        // Nothing is opened before everything is right, also the sizes.
        let large = system("2.0.0", "1.5.0", &[1; 3001], &image);
        let larger = system("2.0.0", "1.5.0", &kernel, &[1; 5001]);
        for (u, server, running, problem) in [
            (&u, "1.5.0", Some("2.0.0"), Problem::Old),
            (&u, "1.5.0", Some("2.0.1"), Problem::Old),
            (&u, "1.5.1", Some("1.9.0"), Problem::Old),
            (&u, "1.5.0", None, Problem::Systems),
            (&large, "1.5.0", Some("1.9.0"), Problem::Large),
            (&larger, "1.5.0", Some("1.9.0"), Problem::Large),
        ] {
            assert_eq!(into_places(u, server, running), (Err(problem), None));
        }
    }

    /// Each byte matters here too. After the list is right, damage is noticed only when the places were written.
    #[test]
    fn a_changed_or_cut_system_is_refused() {
        let u = system("2.0.0", "1.5.0", &[1; 50], &[2; 70]);
        let head = u.len() - 120;
        let ask = |u: &[u8]| into_places(u, "1.5.0", Some("1.9.0"));
        for i in 0..u.len() {
            let mut bad = u.clone();
            bad[i] ^= 1;
            let (r, there) = ask(&bad);
            assert!(r.is_err(), "byte {i}");
            assert_eq!(there.is_some(), i >= head, "byte {i}");
            if let Some([kernel, _]) = there {
                assert_eq!(kernel[..50], [0; 50], "it could start, byte {i}");
            }
            let (r, there) = ask(&u[..i]);
            assert_eq!(r, Err(Problem::Cut), "cut at {i}");
            // The old kernel there cannot start any more either, as soon as something is written.
            if let Some([kernel, _]) = there.filter(|_| i > head + 50) {
                assert_eq!(kernel[..50], [0; 50], "cut at {i}");
            }
        }
        assert_eq!(ask(&[&u[..], b"x"].concat()).0, Err(Problem::Damaged));
    }

    /// The card takes everything and gives something else back.
    #[test]
    fn what_the_card_does_not_keep_is_noticed() {
        let dir = Dir::new();
        let path = dir.0.join("place");
        let open = || {
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap()
        };
        fs::write(&path, vec![3; 300_000]).unwrap();
        let part = |size: u64| Entry {
            name: "system".into(),
            size,
            sha256: hex(&Sha256::digest(vec![3; 300_000])),
        };
        assert_eq!(read_back(&open(), &part(300_000), &[]), Ok(()));
        // Something behind it does not count, something missing does.
        assert_eq!(
            read_back(&open(), &part(299_999), &[]),
            Err(Problem::Written)
        );
        assert_eq!(
            read_back(&open(), &part(300_001), &[]),
            Err(Problem::Written)
        );
        use std::os::unix::fs::FileExt;
        open().write_all_at(&[0; 9], 0).unwrap();
        assert_eq!(read_back(&open(), &part(300_000), &[3; 9]), Ok(()));
        for held in [&[4; 9][..], &[3; 8], &[3; 10], &[]] {
            let r = read_back(&open(), &part(300_000), held);
            assert_eq!(r, Err(Problem::Written));
        }
        open().write_all_at(&[3; 9], 0).unwrap();
        open().write_all_at(&[4], 299_999).unwrap();
        assert_eq!(
            read_back(&open(), &part(300_000), &[]),
            Err(Problem::Written)
        );
        // A real write to a device that is full.
        let mut full = OpenOptions::new().write(true).open("/dev/full").unwrap();
        let data = vec![3; 300_000];
        assert_eq!(
            copy(&mut &data[..], &part(300_000), &mut full),
            Err(Problem::Full)
        );
    }

    #[test]
    fn a_system_is_complete_or_nothing() {
        let sim = ["sim".to_owned()];
        let file = |name: &str| (name.to_owned(), b"x".to_vec());
        let ask = |system: Option<&str>, names: &[&str]| {
            let files: Vec<_> = names.iter().map(|n| file(n)).collect();
            to_sign(v("1.0.0"), system.map(v), &sim, &files, &[]).is_ok()
        };
        assert!(ask(Some("2.0.0"), &["kernel", "system"]) && ask(None, &["gluur", "x"]));
        for names in [
            &["kernel"][..],
            &["system"],
            &["system", "kernel"],
            &["kernel", "system", "gluur"],
            &["kernel", "kernel"],
            &["gluur"],
            &[],
        ] {
            assert!(!ask(Some("2.0.0"), names), "{names:?}");
        }
        assert!(!ask(Some("2.0.0+1.gabc"), &["kernel", "system"]));
        let empty = [("kernel".to_owned(), Vec::new()), file("system")];
        assert!(to_sign(v("1.0.0"), Some(v("2.0.0")), &sim, &empty, &[]).is_err());
        // An update of the server has no word about systems, so its form is the one of before.
        let text = to_sign(v("1.0.0"), None, &sim, &[file("gluur")], &[]).unwrap();
        assert!(!String::from_utf8(text).unwrap().contains("system"));
        // The one of a system is no folder with a server.
        let dir = Dir::new();
        let list = to_sign(
            v("1.0.0"),
            Some(v("1.0.0")),
            &sim,
            &[file("kernel"), file("system")],
            &[],
        );
        fs::write(dir.0.join(LIST), &list.unwrap()[START.len()..]).unwrap();
        for n in SYSTEM {
            fs::write(dir.0.join(n), "x").unwrap();
        }
        assert!(!is_whole(&dir.0, v("1.0.0")));
    }

    /// One key is lost or stolen: the other one ends it, on this device for good.
    #[test]
    fn a_key_can_be_retired_by_the_other_one() {
        let dir = Dir::new();
        let program: &Files<'_> = &[("gluur", b"x")];
        let old = [key(1).1, key(2).1];
        let ask = |u: &[u8], keys: &[PublicKey], running: &str| {
            install(&mut &u[..], keys, "sim", v(running), &dir.0)
        };
        // Not itself, and nothing changes when the update is refused for any reason.
        let itself = update_by(2, "1.1.0", program, &[2]);
        assert_eq!(ask(&itself, &old, "1.0.0"), Err(Problem::Form));
        let both = update_by(2, "1.1.0", program, &[1, 2]);
        assert_eq!(ask(&both, &old, "1.0.0"), Err(Problem::Form));
        let good = update_by(2, "1.1.0", program, &[1]);
        assert_eq!(ask(&good, &old, "2.0.0"), Err(Problem::Old));
        assert_eq!(
            ask(&good[..good.len() - 1], &old, "1.0.0"),
            Err(Problem::Cut)
        );
        assert!(!dir.0.join(RETIRED).exists());

        assert_eq!(ask(&good, &old, "1.0.0"), Ok(v("1.1.0")));
        // Also the old version, which has both keys built in, no longer takes it. The other one still counts.
        let later = |n| update_by(n, "1.2.0", program, &[]);
        assert_eq!(ask(&later(1), &old, "1.0.0"), Err(Problem::Signature));
        assert_eq!(ask(&later(2), &old, "1.0.0"), Ok(v("1.2.0")));
        // The new version has a new key instead, and that one can retire the next.
        let new = [key(3).1, key(2).1];
        let next = update_by(3, "1.3.0", program, &[2]);
        assert_eq!(ask(&next, &new, "1.2.0"), Ok(v("1.3.0")));
        let last = |n| update_by(n, "1.4.0", program, &[]);
        assert_eq!(ask(&last(2), &new, "1.3.0"), Err(Problem::Signature));
        assert_eq!(ask(&last(1), &old, "1.3.0"), Err(Problem::Signature));
        assert_eq!(ask(&last(3), &new, "1.3.0"), Ok(v("1.4.0")));

        // Damage in the file brings the good lines no harm.
        let text = fs::read_to_string(dir.0.join(RETIRED)).unwrap();
        fs::write(dir.0.join(RETIRED), format!("junk\n\0\n{text}")).unwrap();
        let fifth = update_by(2, "1.5.0", program, &[]);
        assert_eq!(ask(&fifth, &new, "1.4.0"), Err(Problem::Signature));
    }

    #[test]
    fn a_finished_update_is_checked() {
        let u = update("1.2.3", &[("gluur", b"program"), ("b", b"second")]);
        assert_eq!(check(&u, &[key(1).1]).unwrap().version, v("1.2.3"));
        assert_eq!(check(&u, &[key(2).1]).err(), Some(Problem::Signature));
        assert_eq!(
            check(&u[..u.len() - 1], &[key(1).1]).err(),
            Some(Problem::Cut)
        );
        let longer = [&u[..], b"x"].concat();
        assert_eq!(check(&longer, &[key(1).1]).err(), Some(Problem::Damaged));
    }

    #[test]
    fn keys_are_read_in_one_form() {
        let (_, k) = key(1);
        let text = hex(&k);
        assert_eq!(public_key(&text), Some(k));
        assert_eq!(public_key(&text.to_uppercase()), Some(k));
        for bad in [
            "",
            "04",
            &text[2..],
            &format!("05{}", &text[2..]),
            &format!("0g{}", &text[2..]),
        ] {
            assert_eq!(public_key(bad), None, "{bad}");
        }
        // Whoever fills this in must fill in two different ones.
        assert!(KEYS.is_empty() || KEYS[0] != KEYS[1]);
    }
}
