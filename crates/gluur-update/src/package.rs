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
//! Before the signature is checked, we look at nothing but the length. Everything afterwards comes from whoever has the key.
//!
//! There are two keys, one for daily use and one that is kept offline, and each of them is enough. An update can retire the other key, never
//! the one that signed it, so one is always left. That is written down beside the versions, so it also counts for the older versions that are
//! still on the device.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use ring::signature::{ECDSA_P384_SHA384_FIXED, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Version;

const START: &[u8; 15] = b"GLUUR UPDATE 1\n";
const LIST_MAX: usize = 16 * 1024;
const FILES_MAX: usize = 16;
/// The largest update, with everything.
pub const SIZE_MAX: u64 = 64 * 1024 * 1024;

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

/// The keys whose signatures count: the one for daily use, and the one that is kept offline. **There are none yet:** the owner makes them, see
/// `notes/signing-keys.md`. Until then this program installs nothing. Each is a line `built_in("04...")`, as `gluur-sign public` prints it.
pub const KEYS: &[PublicKey] = &[];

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
#[allow(dead_code)]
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
    pub version: Version,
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
}

impl Problem {
    pub const ALL: [Problem; 8] = [
        Problem::Form,
        Problem::Signature,
        Problem::Board,
        Problem::Old,
        Problem::Damaged,
        Problem::Cut,
        Problem::Full,
        Problem::Storage,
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
    /// Names that stay in the folder, one program, and a size with an end.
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
        // What is between two tags is not for others.
        self.version.is_tagged()
            && self.retires.iter().all(|f| is_fingerprint(f))
            && self.retires.len() <= KEYS_MAX
            && self.files.iter().all(|f| good(&f.name))
            && names.len() == self.files.len()
            && self.files.len() <= FILES_MAX
            && self.files.iter().any(|f| f.name == PROGRAM)
            && size.is_some_and(|s| s <= SIZE_MAX)
    }
}

const KEYS_MAX: usize = 8;

fn is_fingerprint(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// The keys that no longer count on this device. Without the file there are none. A line that is damaged retires nothing: otherwise a
/// damaged disk would end all updates.
fn retired(versions: &Path) -> Result<Vec<String>, Problem> {
    let text = match fs::read(versions.join(RETIRED)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        t => t.map_err(Problem::writing)?,
    };
    let text = String::from_utf8_lossy(&text);
    let lines = text.lines().filter(|l| is_fingerprint(l));
    Ok(lines.map(str::to_owned).collect())
}

/// Writes down that these keys no longer count, in one step that also survives a power cut.
fn retire(versions: &Path, new: &[String]) -> Result<(), Problem> {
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

/// Reads an update and puts it into its folder in `versions`. Nothing of it is there before all of it is right.
pub fn install(
    from: &mut impl Read,
    keys: &[PublicKey],
    board: &str,
    running: Version,
    versions: &Path,
) -> Result<Version, Problem> {
    let gone = retired(versions)?;
    let mut keys = keys.to_vec();
    keys.retain(|k| !gone.contains(&fingerprint(k)));
    let (list, text) = read_list(from, &keys)?;
    if !list.boards.iter().any(|b| b == board) {
        return Err(Problem::Board);
    }
    // An old version with a known hole must not come back this way.
    if list.version <= running {
        return Err(Problem::Old);
    }
    // Before anything is removed: an update that does not fit must not cost the way back.
    let size = list.files.iter().map(|f| f.size).sum::<u64>();
    if !fits(size, room(versions, running).map_err(Problem::writing)?) {
        return Err(Problem::Full);
    }
    // Make room. The versions before this one are gone then, but what runs stays.
    tidy(versions, running).map_err(Problem::writing)?;
    let folder = versions.join(UNFINISHED);
    let result = fill(from, &list, &text, &folder).and_then(|()| {
        // Before the new version can run: also if that does not work, the key must not count any more.
        retire(versions, &list.retires)?;
        let place = versions.join(list.version.to_string());
        let done = fs::rename(&folder, place).and_then(|()| File::open(versions)?.sync_all());
        done.map_err(Problem::writing)
    });
    if result.is_err() {
        let _ = fs::remove_dir_all(&folder);
    }
    result.map(|()| list.version)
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

fn fill(from: &mut impl Read, list: &List, text: &[u8], folder: &Path) -> Result<(), Problem> {
    let mut make = fs::DirBuilder::new();
    make.mode(0o755).create(folder).map_err(Problem::writing)?;
    let new = |name: &str, mode| {
        let mut o = OpenOptions::new();
        let o = o.write(true).create_new(true).mode(mode);
        o.open(folder.join(name)).map_err(Problem::writing)
    };
    let mut data = vec![0; 128 * 1024];
    for f in &list.files {
        let mut to = new(&f.name, if f.name == PROGRAM { 0o755 } else { 0o644 })?;
        let (mut left, mut hash) = (f.size, Sha256::new());
        while left > 0 {
            let part = &mut data[..left.min(128 * 1024) as usize];
            from.read_exact(part).map_err(Problem::reading)?;
            hash.update(&*part);
            to.write_all(part).map_err(Problem::writing)?;
            left -= part.len() as u64;
        }
        if hex(&hash.finalize()) != f.sha256 {
            return Err(Problem::Damaged);
        }
        to.sync_all().map_err(Problem::writing)?;
    }
    if from.read(&mut [0]).map_err(Problem::reading)? != 0 {
        return Err(Problem::Damaged);
    }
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
        let mut data = vec![0; 128 * 1024];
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
        Ok(list.version == version && list.is_sound())
    };
    whole().unwrap_or(false)
}

/// What must be signed for an update with these files. Only for the tool that makes releases, and for tests.
pub fn to_sign(
    version: Version,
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
        boards: boards.to_vec(),
        files: files.iter().map(entry).collect(),
        retires: retires.iter().map(fingerprint).collect(),
    };
    if !list.is_sound() || boards.is_empty() {
        return Err(io::Error::other(
            "an update needs a board, a file `gluur`, plain names and at most 64 MB",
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

    fn update_by(n: usize, version: &str, files: &Files<'_>, retires: &[usize]) -> Vec<u8> {
        let files: Vec<_> = files
            .iter()
            .map(|(n, d)| (n.to_string(), d.to_vec()))
            .collect();
        let retires: Vec<_> = retires.iter().map(|n| key(*n).1).collect();
        let list = to_sign(v(version), &["sim".into()], &files, &retires).unwrap();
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
            "", ".", "..", "../x", "/x", "a/b", ".x", LIST, "gluur", "a b", "\u{e9}",
        ] {
            let files = [ok.clone(), (name.to_owned(), Vec::new())];
            assert!(to_sign(v("1.0.0"), &sim, &files, &[]).is_err(), "{name}");
        }
        assert!(to_sign(v("1.0.0"), &sim, &[("x".into(), Vec::new())], &[]).is_err());
        assert!(to_sign(v("1.0.0"), &[], &[ok], &[]).is_err());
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
