//! The file with an update.
//!
//! ```text
//! GLUUR UPDATE 1\n      15 bytes
//! length of the list    4 bytes, the most significant one first
//! signature             64 bytes, Ed25519, over the first line and the list
//! list                  TOML: version, boards, and each file with its size and SHA-256
//! the files             one after another, in the order of the list
//! ```
//!
//! Before the signature is checked, we look at nothing but the length. Everything afterwards comes from whoever has the key.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

use ring::signature::{ED25519, Ed25519KeyPair, UnparsedPublicKey};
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

pub type PublicKey = [u8; 32];

/// The keys whose signatures count. **There is none yet:** the owner makes it, and decides who has it and where. Until then this program
/// installs nothing.
pub const KEYS: &[PublicKey] = &[];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct List {
    pub version: Version,
    /// The boards for which it is.
    pub boards: Vec<String>,
    pub files: Vec<Entry>,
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
        self.files.iter().all(|f| good(&f.name))
            && names.len() == self.files.len()
            && self.files.len() <= FILES_MAX
            && self.files.iter().any(|f| f.name == PROGRAM)
            && size.is_some_and(|s| s <= SIZE_MAX)
    }
}

/// Reads an update and puts it into its folder in `versions`. Nothing of it is there before all of it is right.
pub fn install(
    from: &mut impl Read,
    keys: &[PublicKey],
    board: &str,
    running: Version,
    versions: &Path,
) -> Result<Version, Problem> {
    let (list, text) = read_list(from, keys)?;
    if !list.boards.iter().any(|b| b == board) {
        return Err(Problem::Board);
    }
    // An old version with a known hole must not come back this way.
    if list.version <= running {
        return Err(Problem::Old);
    }
    // Make room. The versions before this one are gone then, but what runs stays.
    tidy(versions, running).map_err(Problem::writing)?;
    let folder = versions.join(UNFINISHED);
    let result = fill(from, &list, &text, &folder).and_then(|()| {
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
    let mut signature = [0; 64];
    from.read_exact(&mut signature).map_err(Problem::reading)?;
    let mut signed = START.to_vec();
    signed.resize(START.len() + length, 0);
    from.read_exact(&mut signed[START.len()..])
        .map_err(Problem::reading)?;
    let good = |k: &PublicKey| {
        let key = UnparsedPublicKey::new(&ED25519, k);
        key.verify(&signed, &signature).is_ok()
    };
    if !keys.iter().any(good) {
        return Err(Problem::Signature);
    }
    let text = signed.split_off(START.len());
    let list = std::str::from_utf8(&text)
        .ok()
        .and_then(|t| toml::from_str::<List>(t).ok())
        .filter(List::is_sound)
        .ok_or(Problem::Form)?;
    Ok((list, text))
}

/// Removes all versions except this one, and what is left of an update that did not end.
fn tidy(versions: &Path, keep: Version) -> io::Result<()> {
    for e in fs::read_dir(versions)? {
        let e = e?;
        let name = e.file_name();
        let name = name.to_string_lossy();
        let version = name.parse::<Version>();
        if name == UNFINISHED || version.is_ok_and(|v| v != keep) {
            fs::remove_dir_all(e.path())?;
        }
    }
    Ok(())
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

/// Makes an update. Only for the tool that signs releases, and for tests.
pub fn pack(
    version: Version,
    boards: &[String],
    files: &[(String, Vec<u8>)],
    key: &Ed25519KeyPair,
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
    let signature = key.sign(&[START, text.as_bytes()].concat());
    let mut out = START.to_vec();
    out.extend_from_slice(&(text.len() as u32).to_be_bytes());
    out.extend_from_slice(signature.as_ref());
    out.extend_from_slice(text.as_bytes());
    for (_, data) in files {
        out.extend_from_slice(data);
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ring::signature::KeyPair;
    use std::path::PathBuf;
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

    fn key(n: u8) -> (Ed25519KeyPair, PublicKey) {
        let k = Ed25519KeyPair::from_seed_unchecked(&[n; 32]).unwrap();
        let public = k.public_key().as_ref().try_into().unwrap();
        (k, public)
    }

    fn v(s: &str) -> Version {
        s.parse().unwrap()
    }

    fn update(version: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
        let files: Vec<_> = files
            .iter()
            .map(|(n, d)| (n.to_string(), d.to_vec()))
            .collect();
        pack(v(version), &["sim".into()], &files, &key(1).0).unwrap()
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
            &[key(9).1, key(1).1],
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
        // The released program accepts nothing yet.
        assert!(KEYS.is_empty());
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
            assert!(pack(v("1.0.0"), &sim, &files, &key(1).0).is_err(), "{name}");
        }
        assert!(pack(v("1.0.0"), &sim, &[("x".into(), Vec::new())], &key(1).0).is_err());
        assert!(pack(v("1.0.0"), &[], &[ok], &key(1).0).is_err());
        // The same for one that was signed by another tool.
        for list in [
            "version = \"1.0.0\"\nboards = [\"sim\"]\nfiles = [{ name = \"../gluur\", size = 0, sha256 = \"\" }]",
            "version = \"1.0.0\"\nboards = [\"sim\"]\nfiles = [{ name = \"gluur\", size = 9999999999, sha256 = \"\" }]",
            "version = \"../x\"\nboards = [\"sim\"]\nfiles = []",
            "x",
            "",
        ] {
            let mut u = START.to_vec();
            u.extend_from_slice(&(list.len() as u32).to_be_bytes());
            u.extend_from_slice(key(1).0.sign(&[START, list.as_bytes()].concat()).as_ref());
            u.extend_from_slice(list.as_bytes());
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
}
