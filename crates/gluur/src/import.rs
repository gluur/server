//! `gluur import-config`: the first settings, from files on a small partition that any computer can write.
//!
//! Everything is checked first. Then each file is stored under another name, and only when all of them are safe they get their real names. After
//! that a note says what was imported, and the files of the owner are removed. So after a power cut the next start either does the same again or
//! finds that it is done.
//!
//! When the settings do not work and there is no user, a mark for the web role closes the setup. Otherwise the first visitor would become the
//! administrator, although the owner wanted to prevent just that.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::Ipv4Addr;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use gluur_core::clock;
use gluur_core::net::{
    Address, Secret, Settings, Wireless, is_country, is_network_name, is_passphrase,
};
use gluur_core::screen::Dark;
use gluur_core::ssh::{self, Why};
use gluur_web::import::{self as web, Closed};
use rustix::fs::OFlags;
use sha2::{Digest, Sha256};
use toml::de::{DeTable, DeValue};

use crate::sandbox::{self, Role};
use crate::system::{self, LOCKED, ROOT};

const CONFIG: &str = "gluur.toml";
const CHAIN: &str = "tls.crt";
const KEY: &str = "tls.key";
const KEYS: &str = "authorized_keys";
const FILES: [&str; 4] = [CONFIG, KEY, CHAIN, KEYS];
const RESULT: &str = "result.txt";
/// The largest file.
const SIZE: u64 = 64 * 1024;
/// What was imported and is not removed yet, in the state folder.
const NOTE: &str = "imported";
/// The end of the name of a file that is about to be removed.
const OLD: &str = ".old";
const SHORT: &str = "at least 10 characters";

/// What the owner did wrong. It never repeats what is in a file, because that can be a password.
#[derive(Debug)]
struct Wrong {
    file: &'static str,
    line: Option<usize>,
    text: String,
}

fn wrong<T>(
    file: &'static str,
    line: impl Into<Option<usize>>,
    text: impl Into<String>,
) -> Result<T, Wrong> {
    Err(Wrong {
        file,
        line: line.into(),
        text: text.into(),
    })
}

impl std::fmt::Display for Wrong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            Some(n) => write!(f, "{}, line {n}: {}", self.file, self.text),
            None => write!(f, "{}: {}", self.file, self.text),
        }
    }
}

// ---- The file with the settings ----

/// A part of the file, such as `[admin]`. What is taken out of it is known; the rest is wrong.
struct Part<'a> {
    line: usize,
    values: BTreeMap<String, (usize, DeValue<'a>)>,
}

impl<'a> Part<'a> {
    fn new(line: usize, table: DeTable<'a>, line_of: &dyn Fn(usize) -> usize) -> Self {
        let values = table.into_iter().map(|(k, v)| {
            let line = line_of(k.span().start);
            (k.into_inner().into_owned(), (line, v.into_inner()))
        });
        let values = values.collect();
        Part { line, values }
    }

    fn take(&mut self, name: &str) -> Option<(usize, DeValue<'a>)> {
        self.values.remove(name)
    }

    fn text(&mut self, name: &str) -> Result<Option<(usize, String)>, Wrong> {
        match self.take(name) {
            None => Ok(None),
            Some((line, DeValue::String(s))) => Ok(Some((line, s.into_owned()))),
            Some((line, _)) => wrong(
                CONFIG,
                line,
                format!("`{name}` needs a text between quotation marks"),
            ),
        }
    }

    fn switch(&mut self, name: &str) -> Result<Option<(usize, bool)>, Wrong> {
        match self.take(name) {
            None => Ok(None),
            Some((line, DeValue::Boolean(b))) => Ok(Some((line, b))),
            Some((line, _)) => wrong(CONFIG, line, format!("`{name}` must be true or false")),
        }
    }

    /// Minutes, or "never".
    fn dark(&mut self, name: &str) -> Result<Option<Dark>, Wrong> {
        let Some((line, value)) = self.take(name) else {
            return Ok(None);
        };
        let dark = match &value {
            DeValue::String(s) if s == "never" => Some(Dark::Never),
            DeValue::Integer(i) => i
                .as_str()
                .parse()
                .ok()
                .filter(|n| *n > 0)
                .and_then(Dark::from_minutes),
            _ => None,
        };
        let text = "`off_after` must be 1, 5, 15 or 60 minutes, or \"never\"";
        dark.map_or_else(|| wrong(CONFIG, line, text), |d| Ok(Some(d)))
    }

    fn list(&mut self, name: &str) -> Result<Option<(usize, Vec<String>)>, Wrong> {
        let Some((line, value)) = self.take(name) else {
            return Ok(None);
        };
        let texts = match value {
            DeValue::Array(a) => a
                .into_iter()
                .map(|v| match v.into_inner() {
                    DeValue::String(s) => Some(s.into_owned()),
                    _ => None,
                })
                .collect(),
            _ => None,
        };
        match texts {
            Some(t) => Ok(Some((line, t))),
            None => wrong(
                CONFIG,
                line,
                format!("`{name}` needs a list of texts, like [\"192.0.2.1\"]"),
            ),
        }
    }

    fn missing<T>(&self, name: &str) -> Result<T, Wrong> {
        wrong(
            CONFIG,
            self.line,
            format!("`{name}` is missing in this part"),
        )
    }

    fn end(self) -> Result<(), Wrong> {
        let first = self.values.values().map(|(line, _)| *line).min();
        first.map_or(Ok(()), |line| {
            wrong(
                CONFIG,
                line,
                "this setting does not exist, or not in this part",
            )
        })
    }

    /// How a connection gets its address.
    fn address(&mut self, mode_needed: bool) -> Result<Address, Wrong> {
        let mode = self.text("mode")?;
        let fixed = match &mode {
            Some((_, m)) if m == "fixed" => true,
            Some((_, m)) if m == "automatic" => false,
            Some((line, _)) => {
                return wrong(CONFIG, *line, "`mode` must be \"automatic\" or \"fixed\"");
            }
            None if mode_needed => return self.missing("mode"),
            None => false,
        };
        let address = self.text("address")?;
        let router = self.text("gateway")?;
        let dns = self.list("dns")?;
        if !fixed {
            let lines = [address.map(|a| a.0), router.map(|r| r.0), dns.map(|d| d.0)];
            return match lines.into_iter().flatten().min() {
                Some(line) => wrong(CONFIG, line, "this only goes with mode = \"fixed\""),
                None => Ok(Address::Auto),
            };
        }
        let Some((line, address)) = address else {
            return self.missing("address");
        };
        let parts = address.split_once('/').and_then(|(a, p)| {
            let digits = !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
            Some((a.parse().ok()?, p.parse().ok().filter(|_| digits)?))
        });
        let Some((address, prefix)) = parts else {
            return wrong(CONFIG, line, "`address` must look like \"192.0.2.10/24\"");
        };
        let ip = |line, s: &str| {
            s.parse::<Ipv4Addr>()
                .or_else(|_| wrong(CONFIG, line, "this must be an address like \"192.0.2.1\""))
        };
        let router = router.map(|(line, r)| ip(line, &r)).transpose()?;
        let (dns_line, dns) = dns.unwrap_or_default();
        let dns: Result<Vec<_>, _> = dns.iter().map(|d| ip(dns_line, d)).collect();
        let a = Address::Fixed {
            address,
            prefix,
            router,
            dns: dns?,
        };
        if !a.is_possible() {
            let text = "these numbers cannot work. The address and the gateway must be different and in the same network, and there can be 3 DNS servers";
            return wrong(CONFIG, line, text);
        }
        Ok(a)
    }
}

/// What the file asks for. What is `None` stays as it is.
#[derive(Default)]
struct Wanted {
    admin: Option<(usize, String, web::Password)>,
    ssh: Option<(usize, bool)>,
    hostname: Option<String>,
    wired: Option<Address>,
    wireless: Option<Wireless>,
    country: Option<String>,
    screen: Option<Dark>,
    screen_keys: Option<bool>,
    automatic: Option<bool>,
    /// The time servers. None in it: the default.
    servers: Option<Vec<String>>,
}

impl Wanted {
    fn is_nothing(&self) -> bool {
        self.admin.is_none()
            && self.ssh.is_none()
            && self.hostname.is_none()
            && self.wired.is_none()
            && self.wireless.is_none()
            && self.country.is_none()
            && self.screen.is_none()
            && self.screen_keys.is_none()
            && self.automatic.is_none()
            && self.servers.is_none()
    }
}

fn read_config(text: &str) -> Result<Wanted, Wrong> {
    let line_of = |at: usize| 1 + text.bytes().take(at).filter(|b| *b == b'\n').count();
    // The words of the parser can contain what is in the file, so they are not for the owner.
    let table = DeTable::parse(text).or_else(|e| {
        let line = e.span().map(|s| line_of(s.start));
        wrong(
            CONFIG,
            line,
            "this is not in the form name = value. Texts need quotation marks, and each name can be there once",
        )
    })?;
    let mut parts = Part::new(1, table.into_inner(), &line_of);
    let mut wanted = Wanted::default();
    let mut part = |name: &str| match parts.take(name) {
        None => Ok(None),
        Some((line, DeValue::Table(t))) => Ok(Some(Part::new(line, t, &line_of))),
        Some((line, _)) => wrong(CONFIG, line, format!("`{name}` must be a part: [{name}]")),
    };
    if let Some(mut p) = part("admin")? {
        let Some((line, name)) = p.text("name")? else {
            return p.missing("name");
        };
        let password = match (p.text("password")?, p.text("password_hash")?) {
            (Some((line, s)), None) => web::Password::new(&s).map_or_else(
                || wrong(CONFIG, line, format!("`password` needs {SHORT}")),
                Ok,
            )?,
            (None, Some((line, s))) => web::Password::from_hash(&s).map_or_else(
                || {
                    wrong(
                        CONFIG,
                        line,
                        "`password_hash` must be what `gluur hash-password` printed",
                    )
                },
                Ok,
            )?,
            (Some(_), Some((line, _))) => {
                return wrong(CONFIG, line, "give `password` or `password_hash`, not both");
            }
            (None, None) => return p.missing("password"),
        };
        p.end()?;
        wanted.admin = Some((line, name, password));
    }
    if let Some(mut p) = part("ssh")? {
        wanted.ssh = p.switch("enabled")?;
        if wanted.ssh.is_none() {
            return p.missing("enabled");
        }
        p.end()?;
    }
    if let Some(mut p) = part("device")? {
        if let Some((line, name)) = p.text("hostname")? {
            if !is_host_name(&name) {
                let text = "`hostname` can have letters, digits and - inside, 63 at most";
                return wrong(CONFIG, line, text);
            }
            wanted.hostname = Some(name);
        }
        p.end()?;
    }
    if let Some(mut p) = part("screen")? {
        wanted.screen = p.dark("off_after")?;
        wanted.screen_keys = p.switch("power_buttons")?.map(|(_, on)| on);
        if wanted.screen.is_none() && wanted.screen_keys.is_none() {
            return p.missing("off_after");
        }
        p.end()?;
    }
    if let Some(mut p) = part("time")? {
        wanted.automatic = p.switch("automatic")?.map(|(_, on)| on);
        if let Some((line, servers)) = p.list("servers")? {
            if clock::Settings::new(true, &servers).is_none() {
                let text = "`servers` can have 4 names or addresses, like \"pool.ntp.org\" or \"192.0.2.1\"";
                return wrong(CONFIG, line, text);
            }
            wanted.servers = Some(servers);
        }
        if wanted.automatic.is_none() && wanted.servers.is_none() {
            return p.missing("automatic");
        }
        p.end()?;
    }
    if let Some(mut p) = part("network")? {
        wanted.wired = Some(p.address(true)?);
        p.end()?;
    }
    if let Some(mut p) = part("wifi")? {
        if let Some((line, c)) = p.text("country")? {
            if !is_country(&c) {
                return wrong(
                    CONFIG,
                    line,
                    "`country` needs two capital letters, like \"NL\"",
                );
            }
            wanted.country = Some(c);
        }
        let Some((line, network)) = p.text("name")? else {
            return p.missing("name");
        };
        if !is_network_name(&network) {
            return wrong(CONFIG, line, "`name` can have 32 bytes at most");
        }
        let secret = match p.text("password")? {
            Some((line, s)) if !is_passphrase(&s) => {
                let text = "`password` of a wireless network needs 8 to 63 letters without accents, digits or signs";
                return wrong(CONFIG, line, text);
            }
            Some((_, s)) => Secret::New(s),
            None => Secret::None,
        };
        wanted.wireless = Some(Wireless {
            network,
            secret,
            hidden: p.switch("hidden")?.is_some_and(|(_, h)| h),
            address: p.address(false)?,
        });
        p.end()?;
    }
    parts.end()?;
    Ok(wanted)
}

/// One name without dots, RFC 1123, 2.1.
fn is_host_name(s: &str) -> bool {
    (1..=63).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

/// Keys for SSH, one per line, see `gluur_core::ssh`.
fn check_keys(text: &str) -> Result<usize, Wrong> {
    ssh::read_new(text).map(|k| k.len()).or_else(|w| {
        let text = match w.why {
            Why::Private => {
                "this is a private key. Keep it to yourself, and use the file that ends in .pub"
            }
            Why::Options => "options in front of a key are not possible here. Use only the key",
            Why::Certificate => "certificates are not possible here. Use the public key",
            Why::Dsa => "DSA keys are too weak, and SSH no longer takes them",
            Why::Kind => "this is no public SSH key like \"ssh-ed25519 AAAA... name\"",
            Why::Damaged => "this key is damaged. Perhaps a part of it is missing",
            Why::Weak => "this RSA key is too short. It needs 2048 bits or more",
            Why::Sign => "there is a sign in this line that nobody can see",
            Why::TooLong => "this file is too large. 32 KiB are possible",
            Why::TooMany => "these are too many keys. 50 are possible",
        };
        wrong(KEYS, w.line, text)
    })
}

// ---- Files ----

/// Everything that changes something goes through this, so that the tests can stop it at each step like a power cut.
#[derive(Default)]
struct Disk {
    #[cfg(test)]
    left: Option<usize>,
}

impl Disk {
    fn step(&mut self) -> io::Result<()> {
        #[cfg(test)]
        if let Some(n) = &mut self.left {
            *n = n.checked_sub(1).ok_or(io::ErrorKind::Interrupted)?;
        }
        Ok(())
    }

    fn sync(folder: &Path) -> io::Result<()> {
        File::open(folder)?.sync_all()
    }

    fn write(&mut self, path: &Path, data: &[u8], mode: u32, owner: Option<u32>) -> io::Result<()> {
        self.step()?;
        self.remove(path)?;
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(path)?;
        // Before anything secret is in it.
        if owner.is_some() {
            std::os::unix::fs::fchown(&f, owner, owner)?;
        }
        self.step()?;
        f.write_all(data)?;
        f.sync_all()
    }

    fn remove(&mut self, path: &Path) -> io::Result<()> {
        self.step()?;
        match fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    }

    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        self.step()?;
        fs::rename(from, to)?;
        Self::sync(to.parent().unwrap_or(Path::new("/")))
    }

    /// Writes zeros over a file and removes it. Flash memory may still keep the old data somewhere.
    fn destroy(&mut self, path: &Path) -> io::Result<()> {
        let mut f = open(path, true)?;
        let size = f.metadata()?.len().min(SIZE);
        self.step()?;
        f.seek(SeekFrom::Start(0))?;
        f.write_all(&vec![0; size as usize])?;
        f.sync_all()?;
        self.remove(path)?;
        Self::sync(path.parent().unwrap_or(Path::new("/")))
    }
}

/// Opens a normal file, and nothing that could make us wait or lead us elsewhere.
fn open(path: &Path, write: bool) -> io::Result<File> {
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let f = OpenOptions::new()
        .read(true)
        .write(write)
        .custom_flags(flags.bits() as i32)
        .open(path)?;
    if f.metadata()?.is_file() {
        Ok(f)
    } else {
        Err(io::Error::other("this is no normal file"))
    }
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    open(path, false)?.take(SIZE + 1).read_to_end(&mut data)?;
    if data.len() as u64 > SIZE {
        return Err(io::Error::other("it is larger than 64 KB"));
    }
    Ok(data)
}

/// The same, and `None` if there is none.
fn read_state(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        r => r.map(Some),
    }
}

/// Whether the owner meant [`CONFIG`]: Windows hides the end of a name, and editors add their own. The name is in small letters.
fn is_misnamed(name: &str) -> bool {
    const ENDS: [&str; 8] = [
        ".toml", ".txt", ".text", ".rtf", ".doc", ".docx", ".conf", ".ini",
    ];
    let mut start = name;
    while let Some(s) = ENDS.iter().find_map(|e| start.strip_suffix(e)) {
        start = s;
    }
    start == "gluur" && name != CONFIG
}

/// The example under a name that an editor can open. Only with settings in it, it is more than an example.
fn is_filled_example(name: &str, path: &Path) -> bool {
    if name != "gluur.toml.example.txt" {
        return false;
    }
    let given = Given::from([(CONFIG, (path.into(), read(path).unwrap_or(vec![0])))]);
    let text = text(&given, CONFIG).map(Option::unwrap_or_default);
    !text
        .and_then(|t| read_config(&t))
        .is_ok_and(|w| w.is_nothing())
}

/// What the owner hears about files that are not used because of their names.
fn unused(names: &[String]) -> String {
    if names.is_empty() {
        return String::new();
    }
    format!(
        "\nNot used, because only gluur.toml counts: {}. Remove it too. When it is alone here, it counts as gluur.toml with a wrong name.\n",
        names.join(", ")
    )
}

/// Files of the owner, by the name that we use for them.
type Given = BTreeMap<&'static str, (PathBuf, Vec<u8>)>;

/// Windows makes marks at the start of a file and other ends of lines.
fn text(given: &Given, name: &'static str) -> Result<Option<String>, Wrong> {
    let Some((_, data)) = given.get(name) else {
        return Ok(None);
    };
    let text = std::str::from_utf8(data).ok().filter(|t| !t.contains('\0'));
    match text {
        Some(t) => Ok(Some(t.trim_start_matches('\u{feff}').replace("\r\n", "\n"))),
        None => wrong(name, None, "this is no plain text. Save it as UTF-8"),
    }
}

fn digest(name: &str, data: &[u8]) -> String {
    let d = Sha256::digest(data);
    let d: String = d.iter().map(|b| format!("{b:02x}")).collect();
    format!("{name} {d}\n")
}

/// Whether the owner may have wanted another administrator than the first visitor, when the import fails for this reason. `None`: it could not be stored.
fn must_close(given: &Given, w: Option<&Wrong>) -> bool {
    if !given.contains_key(CONFIG) {
        return false;
    }
    let read = text(given, CONFIG).and_then(|t| read_config(&t.unwrap_or_default()));
    match read {
        Err(_) => true,
        Ok(wanted) if wanted.admin.is_some() => true,
        // The settings are right, and only another file is wrong. Or they are all still commented out.
        Ok(wanted) => w.is_some_and(|w| w.file == CONFIG && !wanted.is_nothing()),
    }
}

// ---- The import ----

/// Something to store.
struct Item {
    path: PathBuf,
    data: Vec<u8>,
    mode: u32,
    owner: Option<u32>,
}

/// What came of it.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Outcome {
    Nothing,
    Done,
    Refused,
}

struct Import<'a> {
    from: &'a Path,
    state: &'a Path,
    system: &'a Path,
    /// The password of the administrator is for `root` too.
    root: bool,
    disk: Disk,
}

/// Imports what is in the folder `from`. Problems with that folder itself are only noted: it can be damaged, and nothing may stop the start.
pub fn run(from: &Path, state: &Path, system: &Path, root: bool) -> io::Result<Outcome> {
    let mut i = Import {
        from,
        state,
        system,
        root,
        disk: Disk::default(),
    };
    i.run()
}

impl Import<'_> {
    fn run(&mut self) -> io::Result<Outcome> {
        let (mut given, others) = match self.find() {
            Ok(found) => found,
            Err(e) => {
                gluur_core::log!("import: the folder with the settings cannot be read: {e}");
                // Without the folder nobody knows what is on the card, so all stays as it is.
                if e.kind() != io::ErrorKind::NotFound {
                    self.close(Closed::Unreadable)?;
                }
                return Ok(Outcome::Nothing);
            }
        };
        match self.import(&mut given, &others) {
            // It was closed already, if that was needed.
            Ok(Outcome::Refused) => Ok(Outcome::Refused),
            Ok(o) => self.open().map(|()| o),
            Err(e) => {
                if must_close(&given, None)
                    && let Err(e) = self.close(Closed::Mistake)
                {
                    gluur_core::log!("import: the setup cannot be closed: {e}");
                }
                Err(e)
            }
        }
    }

    /// `others`: files with a wrong name.
    fn import(&mut self, given: &mut Given, others: &[String]) -> io::Result<Outcome> {
        // It may be one that was imported already.
        let alone = !given.contains_key(CONFIG);
        self.finish(given)?;
        if alone && !others.is_empty() {
            return self.misnamed(others);
        }
        if given.is_empty() {
            return Ok(Outcome::Nothing);
        }
        let (items, report) = match self.plan(given) {
            Ok(p) => p,
            Err(w) => {
                gluur_core::log!("import: nothing was changed. {w}");
                let mut text = format!(
                    "Nothing was changed, because something is wrong:\n\n{w}\n\nChange the file and start the device again.\n"
                );
                // Before the owner is told, and before the server runs.
                if must_close(given, Some(&w)) {
                    if self.close(Closed::Mistake)? {
                        text += "Until then nobody can set up the device in a browser. If you remove gluur.toml instead, everybody can.\n";
                    }
                } else {
                    self.open()?;
                }
                self.say(&(text + &unused(others)));
                return Ok(Outcome::Refused);
            }
        };
        self.store(&items)?;
        for line in &report {
            gluur_core::log!("import: {line}");
        }
        let mut text = String::from("These settings are in use now:\n\n");
        for line in &report {
            let _ = writeln!(text, "- {line}");
        }
        text += "\nThe files were removed. To change something, put new ones here and start the device again.\n";
        text += &unused(others);
        // Before the note: otherwise a power cut in between would leave the owner without an answer.
        self.say(&text);
        let note: String = given.iter().map(|(n, (_, d))| digest(n, d)).collect();
        let note = Item {
            path: self.state.join(NOTE),
            data: note.into_bytes(),
            mode: 0o600,
            owner: None,
        };
        self.store(&[note])?;
        self.finish(given)?;
        Ok(Outcome::Done)
    }

    /// There is no settings file, but something that was meant as one.
    fn misnamed(&mut self, names: &[String]) -> io::Result<Outcome> {
        let names = names.join(", ");
        gluur_core::log!("import: nothing was changed. {names} must have the name {CONFIG}");
        let mut text = format!(
            "Nothing was changed, because the file with the settings has the wrong name:\n\n{names}\n\nThe name must be gluur.toml. Windows may hide the end of a name, such as .txt. To see it in the Explorer, choose View, Show, File name extensions.\nChange the name and start the device again.\n"
        );
        if self.close(Closed::Name)? {
            text += "Until then nobody can set up the device in a browser. If you remove the file instead, everybody can.\n";
        }
        self.say(&text);
        Ok(Outcome::Refused)
    }

    /// Nobody may do the setup, unless there is a user already. Returns whether that is so now.
    fn close(&mut self, why: Closed) -> io::Result<bool> {
        let web = self.state.join("web");
        if fs::symlink_metadata(web.join(web::AUTH)).is_ok() {
            return Ok(false);
        }
        // The same mistake at each start should not wear out the storage.
        if Closed::load(&web) != Some(why) {
            let mark = Item {
                path: web.join(web::CLOSED),
                data: why.word().into(),
                mode: 0o600,
                owner: sandbox::is_root().then(|| Role::Web.id()),
            };
            self.store(&[mark])?;
            gluur_core::log!("import: nobody can do the setup until the card is right");
        }
        Ok(true)
    }

    fn open(&mut self) -> io::Result<()> {
        let web = self.state.join("web");
        if Closed::load(&web).is_none() {
            return Ok(());
        }
        self.disk.remove(&web.join(web::CLOSED))?;
        Disk::sync(&web)
    }

    /// The files of the owner, in capitals or not, and the names of those that were meant as the settings.
    fn find(&mut self) -> io::Result<(Given, Vec<String>)> {
        let (mut given, mut others) = (Given::new(), Vec::new());
        for entry in fs::read_dir(self.from)? {
            let entry = entry?;
            let path = entry.path();
            let real = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let name = real.to_ascii_lowercase();
            if (is_misnamed(&name) || is_filled_example(&name, &path))
                && !entry.file_type()?.is_dir()
            {
                others.push(real.to_owned());
                continue;
            }
            // An import was cut while it removed this one.
            if FILES.iter().any(|f| name.strip_suffix(OLD) == Some(f)) {
                if let Err(e) = self.disk.destroy(&path) {
                    gluur_core::log!("import: {name} cannot be removed: {e}");
                }
                continue;
            }
            let Some(known) = FILES.into_iter().find(|f| *f == name) else {
                continue;
            };
            // What cannot be read is found again when the text is needed.
            let data = read(&path).unwrap_or_else(|e| {
                gluur_core::log!("import: {name} cannot be read: {e}");
                vec![0]
            });
            given.insert(known, (path, data));
        }
        // The same text at each start, so that it is written once.
        others.sort();
        Ok((given, others))
    }

    /// Removes the files that were imported already, and takes them out of the list.
    fn finish(&mut self, given: &mut Given) -> io::Result<()> {
        let note = self.state.join(NOTE);
        let Some(done) = read_state(&note)? else {
            return Ok(());
        };
        let done = String::from_utf8_lossy(&done).into_owned();
        let mut left = false;
        for name in FILES {
            let Some((path, data)) = given.get(name) else {
                continue;
            };
            if !done.contains(&digest(name, data)) {
                continue;
            }
            let old = path.with_file_name(format!("{name}{OLD}"));
            let removed = self
                .disk
                .rename(path, &old)
                .and_then(|()| self.disk.destroy(&old));
            if let Err(e) = removed {
                #[cfg(test)]
                if e.kind() == io::ErrorKind::Interrupted {
                    return Err(e);
                }
                // It stays in the note, so that the next start does not import it again.
                gluur_core::log!("import: {name} was imported, but it cannot be removed: {e}");
                left = true;
            }
            given.remove(name);
        }
        if !left {
            self.disk.remove(&note)?;
        }
        Ok(())
    }

    /// Checks everything, and says what to store and what to tell the owner.
    fn plan(&self, given: &Given) -> Result<(Vec<Item>, Vec<String>), Wrong> {
        let config = text(given, CONFIG)?;
        let wanted = config.as_deref().map(read_config).transpose()?;
        let wanted = wanted.unwrap_or_default();
        let (mut items, mut report) = (Vec::new(), Vec::new());
        let root = sandbox::is_root();
        let role = |r: Role| root.then(|| r.id());
        let state = |file: &'static str, r: io::Result<Option<Vec<u8>>>| {
            r.or_else(|e| {
                wrong(
                    file,
                    None,
                    format!("the settings of the device cannot be read: {e}"),
                )
            })
        };
        let mut add = |path: PathBuf, data: Vec<u8>, mode: u32, owner: Option<u32>| {
            items.push(Item {
                path,
                data,
                mode,
                owner,
            });
        };

        // Whether somebody can log in as `root` with a password afterwards.
        let mut root_password = self.root && system::root(self.system).is_some();
        if let Some((line, name, password)) = wanted.admin {
            if self.root {
                root_password = password.is_for_root();
            }
            let file = self.state.join("web").join(web::AUTH);
            // One that cannot be read counts as damaged: this is the way back.
            let before = match read(&file) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                r => Some(String::from_utf8(r.unwrap_or_default()).unwrap_or_default()),
            };
            let made = web::administrator(before.as_deref(), &name, password, self.root);
            let Some(made) = made else {
                let text = "`name` can have 32 letters, digits, spaces and . _ - @";
                return wrong(CONFIG, line, text);
            };
            add(file, made.text.into_bytes(), 0o600, role(Role::Web));
            report.push(format!(
                "The user {} is an administrator with the new password. The user's passkeys and login codes were removed.",
                name.trim()
            ));
            if self.root {
                let hash = made.root.map(|h| format!("{}\n", h.text()));
                report.push(match hash {
                    Some(_) => "The same password is the one of root, for SSH.".into(),
                    None => "The password of root, for SSH, is locked until this user logs in with the password once.".into(),
                });
                let hash = hash.unwrap_or_else(|| LOCKED.into());
                add(self.system.join(ROOT), hash.into_bytes(), 0o600, None);
            }
            if made.damaged {
                report.push("The list of users was damaged. All other users are gone.".into());
            }
        }

        match (text(given, CHAIN)?, text(given, KEY)?) {
            (None, None) => {}
            (Some(chain), Some(key)) => {
                let Some(text) = web::certificate(&chain, &key) else {
                    let text = "the certificate and the key in tls.key do not work, or not together. Both must be PEM, and the key without a password";
                    return wrong(CHAIN, None, text);
                };
                let file = self.state.join("web").join(web::CERTIFICATE);
                add(file, text.into_bytes(), 0o600, role(Role::Web));
                report.push("The device uses your certificate.".into());
            }
            (Some(_), None) => return wrong(CHAIN, None, "tls.key is missing"),
            (None, Some(_)) => return wrong(KEY, None, "tls.crt is missing"),
        }

        if let Some(dark) = wanted.screen {
            let file = self.state.join("web").join(web::SCREEN);
            let data = web::dark_text(dark).into_bytes();
            add(file, data, 0o600, role(Role::Web));
            report.push(match dark.minutes() {
                0 => "The screen on the device stays on. A picture that stays for a long time burns into it.".into(),
                1 => "The screen on the device turns off after 1 minute.".into(),
                n => format!("The screen on the device turns off after {n} minutes."),
            });
        }

        if let Some(on) = wanted.screen_keys {
            let file = self.state.join("web").join(web::SCREEN_KEYS);
            let data = web::keys_text(on).as_bytes().to_vec();
            add(file, data, 0o600, role(Role::Web));
            report.push(if on {
                "Anybody at the device can press the buttons of the computer on its touch screen, if it has one.".into()
            } else {
                "The touch screen on the device has no buttons for the computer.".into()
            });
        }

        if wanted.automatic.is_some() || wanted.servers.is_some() {
            let before = system::time(self.system);
            let before_servers = || before.servers().into_iter().map(str::to_owned).collect();
            let servers = wanted.servers.unwrap_or_else(before_servers);
            let automatic = wanted.automatic.unwrap_or(before.automatic);
            let new = clock::Settings::new(automatic, &servers).unwrap_or_default();
            let servers = new.servers().join(", ");
            report.push(match automatic {
                true => format!("The clock is set automatically, with {servers}."),
                false => "Nothing sets the clock automatically.".into(),
            });
            let file = self.system.join(system::TIME);
            add(file, new.text().into_bytes(), 0o600, None);
        }

        let net = self.state.join("net");
        if wanted.wired.is_some() || wanted.wireless.is_some() {
            // Damaged ones are not in use either, see `Keeper::new`.
            let before = state(CONFIG, read_state(&net.join(gluur_net::SETTINGS)))?;
            let before = before.and_then(|d| gluur_net::decode(&d).ok());
            let mut new: Settings = before.unwrap_or_default();
            if let Some(a) = wanted.wired {
                report.push(format!("The cable has {}.", shown(&a)));
                new.wired = a;
            }
            if let Some(w) = wanted.wireless {
                let a = shown(&w.address);
                report.push(format!(
                    "The device uses the wireless network {}, with {a}.",
                    w.network
                ));
                new.wireless = Some(w);
            }
            let data = gluur_net::encode(&new);
            add(net.join(gluur_net::SETTINGS), data, 0o600, role(Role::Net));
        }
        if let Some(c) = wanted.country {
            report.push(format!("The country for wireless networks is {c}."));
            add(
                net.join(gluur_net::COUNTRY),
                c.into_bytes(),
                0o600,
                role(Role::Net),
            );
        }

        let keys = text(given, KEYS)?;
        let count = keys.as_deref().map(check_keys).transpose()?;
        if count == Some(0) {
            return wrong(KEYS, None, "there is no key in it");
        }
        if let Some((line, true)) = wanted.ssh
            && count.is_none()
            && !root_password
            && state(CONFIG, read_state(&self.system.join(KEYS)))?.is_none()
        {
            let text = if self.root {
                "SSH needs the part [admin] with a `password`, or the file authorized_keys with your public key"
            } else {
                "SSH needs the file authorized_keys with your public key"
            };
            return wrong(CONFIG, line, text);
        }
        if let Some(keys) = keys {
            add(self.system.join(KEYS), keys.into_bytes(), 0o600, None);
            report.push(format!(
                "{} can log in with SSH, when SSH is on.",
                match count {
                    Some(1) => "One key".into(),
                    n => format!("{} keys", n.unwrap_or_default()),
                }
            ));
        }
        if let Some((_, on)) = wanted.ssh {
            let word = if on { "on" } else { "off" };
            add(
                self.system.join("ssh"),
                format!("{word}\n").into(),
                0o644,
                None,
            );
            report.push(format!("SSH is {word}."));
        }
        if let Some(name) = wanted.hostname {
            add(
                self.system.join("hostname"),
                format!("{name}\n").into(),
                0o644,
                None,
            );
            report.push(format!("The name of the device is {name}."));
        }
        if report.is_empty() {
            return wrong(CONFIG, None, "all settings are still commented out");
        }
        Ok((items, report))
    }

    /// Stores all or, if there is no room for all, nothing.
    fn store(&mut self, items: &[Item]) -> io::Result<()> {
        let temporary = |i: &Item| i.path.with_extension("import");
        let written = items.iter().try_for_each(|i| {
            let folder = i.path.parent().unwrap_or(self.state);
            if fs::symlink_metadata(folder).is_err() {
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(folder)?;
                if i.owner.is_some() {
                    std::os::unix::fs::lchown(folder, i.owner, i.owner)?;
                }
            }
            if !fs::symlink_metadata(folder)?.is_dir() {
                return Err(io::Error::other(format!(
                    "{} is no folder",
                    folder.display()
                )));
            }
            self.disk.write(&temporary(i), &i.data, i.mode, i.owner)
        });
        if let Err(e) = written {
            for i in items {
                let _ = self.disk.remove(&temporary(i));
            }
            return Err(e);
        }
        for i in items {
            self.disk.rename(&temporary(i), &i.path)?;
        }
        Ok(())
    }

    /// Tells the owner. The device works without it.
    fn say(&mut self, text: &str) {
        let path = self.from.join(RESULT);
        // Lines as every Windows editor shows them.
        let text = text.replace('\n', "\r\n");
        // The same mistake at each start should not wear out the card.
        if read(&path).is_ok_and(|old| old == text.as_bytes()) {
            return;
        }
        if let Err(e) = self.disk.write(&path, text.as_bytes(), 0o644, None) {
            gluur_core::log!("import: {RESULT} cannot be written: {e}");
        }
    }
}

fn shown(a: &Address) -> String {
    match a {
        Address::Auto => "an address from the router".into(),
        Address::Fixed {
            address, prefix, ..
        } => format!("the address {address}/{prefix}"),
    }
}

/// The partition is there, but the system cannot mount it.
fn unreadable_card(state: &Path) -> io::Result<Outcome> {
    let mut i = Import {
        from: Path::new(""),
        state,
        system: Path::new(""),
        root: false,
        disk: Disk::default(),
    };
    i.close(Closed::Unreadable)?;
    Ok(Outcome::Nothing)
}

/// For [`crate::main`]: `gluur import-config --from <folder> --state <folder> --system-out <folder>`, or with `--unreadable --state <folder>`.
pub fn command(args: &[String]) -> Result<io::Result<Outcome>, String> {
    let (mut from, mut state, mut system) = (None, None, None);
    let mut root = true;
    if let [unreadable, name, state] = args
        && (unreadable.as_str(), name.as_str()) == ("--unreadable", "--state")
    {
        return Ok(unreadable_card(Path::new(state)));
    }
    let mut args = args.iter();
    while let Some(name) = args.next() {
        let place = match name.as_str() {
            "--from" => &mut from,
            "--state" => &mut state,
            "--system-out" => &mut system,
            "--root-password" => {
                root = match args.next().map(String::as_str) {
                    Some("on") => true,
                    Some("off") => false,
                    _ => return Err(format!("{name} must be `on` or `off`")),
                };
                continue;
            }
            _ => return Err(format!("unknown option {name}")),
        };
        *place = Some(PathBuf::from(
            args.next().ok_or_else(|| format!("{name} needs a value"))?,
        ));
    }
    let [Some(from), Some(state), Some(system)] = [from, state, system] else {
        return Err("import-config needs --from, --state and --system-out".into());
    };
    Ok(run(&from, &state, &system, root))
}

/// Reads a password from standard input and prints its hash.
pub fn hash_password() -> io::Result<()> {
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let password = web::Password::new(line.trim_end_matches(['\r', '\n']));
    let password = password.ok_or_else(|| io::Error::other(format!("a password needs {SHORT}")))?;
    println!("{}", password.hash());
    Ok(())
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
