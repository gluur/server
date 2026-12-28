use super::*;
use gluur_core::net::Secret;

struct Folders(PathBuf);

impl Drop for Folders {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const SECRET: &str = "hunter2 hunter2";
const WIFI: &str = "wifi of the owner";
const KEY_LINE: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f me@home";

impl Folders {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("gluur-import-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        for f in ["from", "state"] {
            fs::create_dir_all(d.join(f)).unwrap();
        }
        Folders(d)
    }

    fn give(&self, name: &str, data: impl AsRef<[u8]>) {
        fs::write(self.0.join("from").join(name), data).unwrap();
    }

    /// `left`: the steps until the power is cut.
    fn run_until(&self, left: Option<usize>) -> io::Result<Outcome> {
        self.run_with(left, true)
    }

    fn run_with(&self, left: Option<usize>, root: bool) -> io::Result<Outcome> {
        let (from, state, system) = (
            self.0.join("from"),
            self.0.join("state"),
            self.0.join("state/system"),
        );
        Import {
            from: &from,
            state: &state,
            system: &system,
            root,
            disk: Disk { left },
        }
        .run()
    }

    fn run(&self) -> Outcome {
        self.run_until(None).unwrap()
    }

    fn read(&self, name: &str) -> Option<String> {
        let data = fs::read(self.0.join(name)).ok()?;
        Some(String::from_utf8_lossy(&data).into_owned())
    }

    fn result(&self) -> String {
        self.read("from/result.txt").unwrap_or_default()
    }

    /// All files below this folder with what is in them.
    fn all(&self, folder: &str) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(folder: &Path, all: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for e in fs::read_dir(folder).unwrap() {
                let path = e.unwrap().path();
                if path.is_dir() {
                    walk(&path, all);
                } else {
                    all.insert(path.clone(), fs::read(&path).unwrap());
                }
            }
        }
        let mut all = BTreeMap::new();
        walk(&self.0.join(folder), &mut all);
        all
    }

    fn network(&self) -> Settings {
        gluur_net::decode(&fs::read(self.0.join("state/net/settings")).unwrap()).unwrap()
    }
}

/// A certificate and its key.
fn pair() -> (String, String) {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let cert = rcgen::CertificateParams::new(vec!["kvm.example.org".into()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    (cert.pem(), key.serialize_pem())
}

fn full() -> String {
    let hash = web::Password::new(SECRET).unwrap().hash();
    format!(
        r#"
[admin]
name = "Anna"
password_hash = "{hash}"
[ssh]
enabled = true
[device]
hostname = "kvm-1"
[network]
mode = "fixed"
address = "192.0.2.10/24"
gateway = "192.0.2.1"
dns = ["192.0.2.1", "192.0.2.2"]
[wifi]
country = "NL"
name = "home"
password = "{WIFI}"
hidden = true
"#
    )
}

fn give_all(f: &Folders, pair: &(String, String), config: &str) {
    f.give("gluur.toml", config);
    f.give("tls.crt", &pair.0);
    f.give("tls.key", &pair.1);
    f.give("authorized_keys", format!("# mine\n\n{KEY_LINE}\n"));
}

fn check_all(f: &Folders, pair: &(String, String)) {
    let s = f.network();
    let Address::Fixed {
        address,
        prefix,
        router,
        dns,
    } = &s.wired
    else {
        panic!("{s:?}");
    };
    assert_eq!((address.to_string(), *prefix), ("192.0.2.10".into(), 24));
    assert_eq!((router.unwrap().octets()[3], dns.len()), (1, 2));
    let w = s.wireless.unwrap();
    assert_eq!((&w.network[..], w.hidden), ("home", true));
    assert!(w.secret == Secret::New(WIFI.into()) && w.address == Address::Auto);
    assert_eq!(f.read("state/net/country").unwrap(), "NL");
    assert_eq!(f.read("state/system/ssh").unwrap(), "on\n");
    assert_eq!(f.read("state/system/hostname").unwrap(), "kvm-1\n");
    assert!(
        f.read("state/system/authorized_keys")
            .unwrap()
            .contains(KEY_LINE)
    );
    // Only the hash of the password was given.
    assert_eq!(f.read("state/system/root-password").unwrap(), "!\n");
    let own = f.read("state/web/own-certificate.pem").unwrap();
    assert!(own.contains(pair.0.trim()) && own.contains(pair.1.trim()));
    let auth = f.read("state/web/auth.toml").unwrap();
    assert_eq!(auth.matches("name = \"Anna\"").count(), 1, "{auth}");
    // Only the note for the owner is left, and nothing half done.
    let left: Vec<_> = f.all("from").into_keys().collect();
    assert_eq!(left, [f.0.join("from/result.txt")]);
    assert_eq!(f.all("state").len(), 8, "{:?}", f.all("state").keys());
}

#[test]
fn everything_is_imported_once() {
    let (f, pair) = (Folders::new(), pair());
    assert_eq!(f.run(), Outcome::Nothing);
    give_all(&f, &pair, &full());
    assert_eq!(f.run(), Outcome::Done);
    check_all(&f, &pair);
    use std::os::unix::fs::PermissionsExt;
    for name in ["web/auth.toml", "web/own-certificate.pem", "net/settings"] {
        let mode = fs::metadata(f.0.join("state").join(name)).unwrap();
        assert_eq!(mode.permissions().mode() & 0o777, 0o600, "{name}");
    }
    let result = f.result();
    for good in ["Anna", "home", "kvm-1", "SSH is on", "192.0.2.10/24"] {
        assert!(result.contains(good), "{result}");
    }
    for secret in [SECRET, WIFI, "argon2id", "PRIVATE"] {
        assert!(!result.contains(secret), "{result}");
    }
    let before = f.all("state");
    assert_eq!(f.run(), Outcome::Nothing);
    assert_eq!(f.all("state"), before);

    // Other settings later leave the rest alone.
    f.give(
        "gluur.toml",
        "[network]\nmode = \"automatic\"\n[ssh]\nenabled = false",
    );
    assert_eq!(f.run(), Outcome::Done);
    let s = f.network();
    assert!(s.wired == Address::Auto && s.wireless.is_some());
    assert_eq!(f.read("state/system/ssh").unwrap(), "off\n");
    // The keys are still there, so none are needed now.
    f.give("gluur.toml", "[ssh]\nenabled = true");
    assert_eq!(f.run(), Outcome::Done);
    // The same file a second time is a new wish, for example after the password was forgotten.
    f.give("gluur.toml", full());
    assert_eq!(f.run(), Outcome::Done);
    f.give("gluur.toml", full());
    assert_eq!(f.run(), Outcome::Done);
    check_all(&f, &pair);
}

const SSH_ON: &str = "[ssh]\nenabled = true\n";

/// The mark in the list of users, and that of the hash for the system.
fn marks(f: &Folders) -> (Option<String>, Option<String>) {
    let auth = f.read("state/web/auth.toml").unwrap_or_default();
    let mark = auth.lines().find_map(|l| l.strip_prefix("mark = \""));
    let mark = mark.map(|m| m.trim_end_matches('"').to_owned());
    let root = system::root(&f.0.join("state/system"));
    (mark, root.map(|m| m.to_string()))
}

#[test]
fn the_administrator_and_root_get_the_same_password() {
    use std::os::unix::fs::PermissionsExt;
    let f = Folders::new();
    // Nobody could log in.
    f.give("gluur.toml", SSH_ON);
    assert_eq!(f.run(), Outcome::Refused);
    assert!(f.result().contains("[admin]"), "{}", f.result());
    let hash = web::Password::new(SECRET).unwrap().hash();
    let only_hash = format!("[admin]\nname = \"Anna\"\npassword_hash = \"{hash}\"\n");
    f.give("gluur.toml", format!("{only_hash}{SSH_ON}"));
    assert_eq!(f.run(), Outcome::Refused);

    f.give("gluur.toml", format!("{ADMIN}{SSH_ON}"));
    assert_eq!(f.run(), Outcome::Done, "{}", f.result());
    let (mark, root) = marks(&f);
    assert!(mark.is_some() && mark == root);
    assert_eq!(f.read("state/system/ssh").unwrap(), "on\n");
    let file = fs::metadata(f.0.join("state/system/root-password")).unwrap();
    assert_eq!(file.permissions().mode() & 0o777, 0o600);
    let text = f.read("state/system/root-password").unwrap();
    assert!(!f.result().contains(text.trim()) && f.result().contains("root"));
    let before = f.read("state/web/auth.toml").unwrap();

    // Now there is a password, so neither a key nor [admin] is needed.
    f.give("gluur.toml", SSH_ON);
    assert_eq!(f.run(), Outcome::Done);
    assert_eq!(marks(&f).1, mark);

    // Another user takes the place, although the first one is still there.
    f.give(
        "gluur.toml",
        ADMIN
            .replace("hunter2 hunter2", "another one of them")
            .replace("Ben", "Carl"),
    );
    assert_eq!(f.run(), Outcome::Done, "{}", f.result());
    let (new, root) = marks(&f);
    assert!(new.is_some() && new == root && new != mark);
    let first = |t: &str| {
        t.lines()
            .find(|l| l.starts_with("user = "))
            .unwrap()
            .to_owned()
    };
    let after = f.read("state/web/auth.toml").unwrap();
    assert_ne!(first(&before), first(&after));

    // Only the hash: the old password must not stay.
    f.give("gluur.toml", only_hash);
    assert_eq!(f.run(), Outcome::Done);
    assert_eq!(marks(&f), (None, None));
    f.give("gluur.toml", SSH_ON);
    assert_eq!(f.run(), Outcome::Refused);
    // With a key it is enough.
    f.give("authorized_keys", KEY_LINE);
    assert_eq!(f.run(), Outcome::Done);
}

#[test]
fn a_system_with_its_own_root_password_is_left_alone() {
    let f = Folders::new();
    f.give("gluur.toml", format!("{ADMIN}{SSH_ON}"));
    assert_eq!(f.run_with(None, false).unwrap(), Outcome::Refused);
    f.give("gluur.toml", ADMIN);
    assert_eq!(f.run_with(None, false).unwrap(), Outcome::Done);
    assert_eq!(f.read("state/system/root-password"), None);
    assert!(!f.result().contains("root"));
    assert!(!f.read("state/web/auth.toml").unwrap().contains("[root]"));
}

#[test]
fn the_clock_changes_only_in_what_is_there() {
    let f = Folders::new();
    for (given, stored, told) in [
        (
            "servers = [\"a.example\", \"192.0.2.1\"]",
            "ntp on\nserver a.example\nserver 192.0.2.1\n",
            "with a.example, 192.0.2.1.",
        ),
        (
            "automatic = false",
            "ntp off\nserver a.example\nserver 192.0.2.1\n",
            "Nothing sets the clock automatically.",
        ),
        ("servers = []", "ntp off\n", "Nothing sets the clock"),
        ("automatic = true", "ntp on\n", "with pool.ntp.org."),
    ] {
        f.give("gluur.toml", format!("[time]\n{given}\n"));
        assert_eq!(f.run(), Outcome::Done, "{}", f.result());
        assert_eq!(f.read("state/system/time").as_deref(), Some(stored));
        assert!(f.result().contains(told), "{}", f.result());
    }
}

/// Both files belong together, whenever the power goes.
#[test]
fn a_power_cut_leaves_root_with_the_same_password_or_none() {
    for left in 0..200 {
        let f = Folders::new();
        f.give("gluur.toml", ADMIN);
        f.run();
        let old = marks(&f);
        let new = ADMIN.replace("hunter2 hunter2", "another one of them");
        f.give("gluur.toml", new);
        let done = f.run_until(Some(left));
        f.run();
        let (mark, root) = marks(&f);
        assert!(mark.is_some() && mark == root && mark != old.0, "{left}");
        if matches!(done, Ok(Outcome::Done)) && f.all("from").len() == 1 {
            assert!(left > 10);
            return;
        }
    }
    panic!("it never comes to the end");
}

/// The power is cut before each step, and also a second time during the start after that.
#[test]
fn after_a_power_cut_the_next_start_completes_it() {
    let (pair, config) = (pair(), full());
    let f = Folders::new();
    give_all(&f, &pair, &config);
    let mut steps = 0;
    for left in 0.. {
        let f = Folders::new();
        give_all(&f, &pair, &config);
        // Problems with the note for the owner do not count, so look whether it came to the end.
        let done = f.run_until(Some(left));
        if matches!(done, Ok(Outcome::Done)) && f.all("from").len() == 1 {
            steps = left;
            check_all(&f, &pair);
            break;
        }
        let _ = f.run_until(Some(left / 2));
        f.run();
        // Old files that were only renamed go at the start after that at the latest.
        f.run();
        check_all(&f, &pair);
        assert!(!f.result().contains("Nothing was changed"), "{left}");
    }
    assert!((30..200).contains(&steps), "{steps}");
}

#[test]
fn what_windows_makes_of_it_works_too() {
    let (f, pair) = (Folders::new(), pair());
    let crlf = |s: &str| format!("\u{feff}{}", s.replace('\n', "\r\n"));
    f.give("GLUUR.TOML", crlf(&full()));
    f.give("TLS.CRT", crlf(&pair.0));
    f.give("Tls.Key", crlf(&pair.1));
    f.give("AUTHORIZED_KEYS", crlf(&format!("{KEY_LINE}\n")));
    assert_eq!(f.run(), Outcome::Done, "{}", f.result());
    let keys = f.read("state/system/authorized_keys").unwrap();
    assert_eq!(keys, format!("{KEY_LINE}\n"));
    assert_eq!(f.all("from").len(), 1);
    // As the editor of Windows stores "Unicode".
    let wide: Vec<u8> = "[ssh]".encode_utf16().flat_map(u16::to_le_bytes).collect();
    f.give("gluur.toml", wide);
    assert_eq!(f.run(), Outcome::Refused);
    assert!(f.result().contains("Save it as UTF-8"));
}

#[test]
fn the_example_has_every_setting_and_changes_nothing() {
    let example = include_str!("../../../gluur.toml.example");
    let f = Folders::new();
    f.give("gluur.toml.example", example);
    assert_eq!(f.run(), Outcome::Nothing);
    f.give("gluur.toml", example);
    assert_eq!(f.run(), Outcome::Refused);
    assert!(f.result().contains("commented out"));
    // With the first of the two ways everywhere, and then with the second one.
    let lines = example.lines().filter_map(|l| {
        let l = l.strip_prefix('#')?;
        let setting =
            l.starts_with('[') || l.split_once(" = ").is_some_and(|(n, _)| !n.contains(' '));
        setting.then_some(l)
    });
    let lines: Vec<_> = lines.collect();
    let without = |all: &[&str]| {
        let kept = lines.iter().filter(|l| !all.contains(l));
        kept.copied().collect::<Vec<_>>().join("\n")
    };
    f.give("authorized_keys", KEY_LINE);
    let fixed: Vec<_> = lines
        .iter()
        .filter(|l| {
            ["mode = \"f", "address", "gateway", "dns"]
                .iter()
                .any(|n| l.starts_with(n))
        })
        .copied()
        .collect();
    assert_eq!(fixed.len(), 4);
    let hash = "password_hash = \"$argon2id$...\"";
    let first = without(&[&fixed[..], &[hash]].concat());
    f.give("gluur.toml", &first);
    assert_eq!(f.run(), Outcome::Done, "{}\n{first}", f.result());
    f.give("gluur.toml", without(&[hash, "mode = \"automatic\""]));
    assert_eq!(f.run(), Outcome::Done, "{}", f.result());
}

#[test]
fn a_mistake_changes_nothing_and_is_explained_without_secrets() {
    let pair = pair();
    let f = Folders::new();
    f.give(
        "gluur.toml",
        "[admin]\nname = \"Ben\"\npassword = \"the first password\"",
    );
    assert_eq!(f.run(), Outcome::Done);
    let before = f.all("state");
    // What is wrong, and in which line of the file the owner finds it.
    let good = "[admin]\nname = \"Anna\"\npassword = \"hunter2 hunter2\"\n";
    for (more, line) in [
        ("x = 1", 4),
        ("[other]\nx = 1", 4),
        ("[admin]\n", 4),
        ("[ssh]\nenabled = \"hunter2 hunter2\"", 5),
        ("[ssh]\nenabled = hunter2 hunter2", 5),
        ("[ssh]\n", 4),
        ("ssh = \"hunter2 hunter2\"", 4),
        ("\"hunter2 hunter2\" = 1", 4),
        ("password_hash = \"hunter2 hunter2\"", 4),
        ("[device]\nhostname = \"hunter2 hunter2\"", 5),
        ("[device]\nhostname = \"-a\"", 5),
        ("[network]\naddress = \"192.0.2.1/24\"", 4),
        ("[network]\nmode = \"hunter2 hunter2\"", 5),
        (
            "[network]\nmode = \"automatic\"\naddress = \"192.0.2.1/24\"",
            6,
        ),
        ("[network]\nmode = \"fixed\"", 4),
        ("[network]\nmode = \"fixed\"\naddress = \"192.0.2.1\"", 6),
        ("[network]\nmode = \"fixed\"\naddress = \"192.0.2.1/+4\"", 6),
        (
            "[network]\nmode = \"fixed\"\naddress = \"192.0.2.255/24\"",
            6,
        ),
        (
            "[network]\nmode = \"fixed\"\naddress = \"192.0.2.9/24\"\ngateway = \"10.0.0.1\"",
            6,
        ),
        (
            "[network]\nmode = \"fixed\"\naddress = \"192.0.2.9/24\"\ndns = \"192.0.2.1\"",
            7,
        ),
        (
            "[network]\nmode = \"fixed\"\naddress = \"192.0.2.9/24\"\ndns = [\"x\"]",
            7,
        ),
        ("[screen]", 4),
        ("[screen]\noff_after = 2", 5),
        ("[screen]\noff_after = 0", 5),
        ("[screen]\noff_after = \"hunter2 hunter2\"", 5),
        ("[time]", 4),
        ("[time]\nautomatic = \"hunter2 hunter2\"", 5),
        ("[time]\nservers = \"a\"", 5),
        ("[time]\nservers = [\"a\", \"keyno:1:x\"]", 5),
        ("[time]\nservers = [\"hunter2 hunter2\"]", 5),
        ("[time]\nservers = [\"a\", \"b\", \"c\", \"d\", \"e\"]", 5),
        ("[wifi]\npassword = \"hunter2 hunter2\"", 4),
        ("[wifi]\nname = \"a\"\npassword = \"short\"", 6),
        ("[wifi]\nname = \"a\"\ncountry = \"nl\"", 6),
        ("[wifi]\nname = \"a\"\nhidden = 1", 6),
        ("[wifi]\nname = \"a\\nb\"", 5),
        ("hunter2 hunter2", 4),
        ("name = \"twice\"", 4),
    ] {
        f.give("gluur.toml", format!("{good}{more}\n"));
        assert_eq!(f.run(), Outcome::Refused, "{more}");
        let result = f.result();
        assert!(
            result.contains(&format!("gluur.toml, line {line}: ")),
            "{more}: {result}"
        );
        assert!(!result.contains("hunter2"), "{more}: {result}");
        assert!(f.read("from/gluur.toml").unwrap().contains(more));
        assert_eq!(f.all("state"), before, "{more}");
    }
    f.give(
        "gluur.toml",
        "[admin]\nname = \"a\"\npassword = \"hunter2\"",
    );
    assert_eq!(f.run(), Outcome::Refused);
    f.give(
        "gluur.toml",
        "[admin]\nname = \"a/b\"\npassword = \"hunter2 hunter2\"",
    );
    assert_eq!(f.run(), Outcome::Refused);

    // Also when only another file is wrong.
    f.give("gluur.toml", good);
    let other = self::pair();
    let long = "x".repeat(70_000);
    let broken = pair.0.replace("MII", "AAA");
    for (chain, key, text) in [
        (Some(&pair.0), Some(&other.1), "not together"),
        (Some(&pair.0), None, "tls.key is missing"),
        (None, Some(&pair.1), "tls.crt is missing"),
        (Some(&broken), Some(&pair.1), "do not work"),
        (Some(&long), Some(&pair.1), "tls.crt: "),
    ] {
        for (name, data) in [("tls.crt", chain), ("tls.key", key)] {
            let _ = fs::remove_file(f.0.join("from").join(name));
            if let Some(d) = data {
                f.give(name, d);
            }
        }
        assert_eq!(f.run(), Outcome::Refused, "{text}");
        assert!(f.result().contains(text), "{text}: {}", f.result());
        assert!(!f.result().contains("BEGIN"));
        assert_eq!(f.all("state"), before, "{text}");
    }
    for name in ["tls.crt", "tls.key"] {
        let _ = fs::remove_file(f.0.join("from").join(name));
    }
    for bad in [
        "",
        "# nothing",
        "ssh-ed25519",
        "ssh-ed25519 AAAA",
        "command=\"x\" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f",
        "ssh-rsa AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f",
    ] {
        f.give("authorized_keys", bad);
        assert_eq!(f.run(), Outcome::Refused, "{bad}");
        assert!(f.result().contains("authorized_keys"), "{}", f.result());
        assert_eq!(f.all("state"), before, "{bad}");
    }
    // Repaired, and all is well. It does not matter which of the two files has the certificate and which the key.
    f.give("authorized_keys", KEY_LINE);
    f.give("tls.crt", &pair.1);
    f.give("tls.key", &pair.0);
    assert_eq!(f.run(), Outcome::Done);
}

#[test]
fn damaged_folders_do_not_stop_the_start() {
    let f = Folders::new();
    let missing = f.0.join("missing");
    let state = f.0.join("state");
    assert_eq!(
        run(&missing, &state, &state, true).unwrap(),
        Outcome::Nothing
    );
    // Neither a file, a folder nor something that never ends.
    fs::create_dir(f.0.join("from/gluur.toml")).unwrap();
    assert_eq!(f.run(), Outcome::Refused);
    fs::remove_dir(f.0.join("from/gluur.toml")).unwrap();
    std::os::unix::fs::symlink("/dev/zero", f.0.join("from/gluur.toml")).unwrap();
    assert_eq!(f.run(), Outcome::Refused);
    fs::remove_file(f.0.join("from/gluur.toml")).unwrap();

    // A damaged list of users: that is what this is for.
    fs::create_dir_all(state.join("web")).unwrap();
    fs::write(state.join("web/auth.toml"), "x").unwrap();
    f.give(
        "gluur.toml",
        "[admin]\nname = \"Ben\"\npassword = \"a new password\"",
    );
    assert_eq!(f.run(), Outcome::Done);
    assert!(f.result().contains("was damaged"));
}

/// On a card that cannot be written, the same file must not set the old password again at each start.
#[test]
fn what_cannot_be_removed_is_not_imported_again() {
    use std::os::unix::fs::PermissionsExt;
    let f = Folders::new();
    let config = "[admin]\nname = \"Ben\"\npassword = \"a new password\"";
    f.give("gluur.toml", config);
    let from = f.0.join("from");
    let writable = |yes: bool| {
        let mode = if yes { 0o755 } else { 0o555 };
        fs::set_permissions(&from, fs::Permissions::from_mode(mode)).unwrap();
    };
    writable(false);
    if fs::write(from.join("x"), "").is_ok() {
        // Root can write everywhere. The test in the virtual machine has a real partition for this.
        writable(true);
        return;
    }
    assert_eq!(f.run(), Outcome::Done);
    let before = f.all("state");
    for _ in 0..3 {
        assert_eq!(f.run(), Outcome::Nothing);
        assert_eq!(f.all("state"), before);
    }
    writable(true);
    assert_eq!(f.run(), Outcome::Nothing);
    assert!(f.all("from").is_empty() && !f.0.join("state/imported").exists());
}

const ADMIN: &str = "[admin]\nname = \"Ben\"\npassword = \"hunter2 hunter2\"\n";
const WRONG_NAME: &str = "wrong name";
const NO_ADMIN: &str = "[device]\nhostname = \"kvm-1\"\n";
const MISTAKE: &str = "[admin]\nname = \"Ben\"\npasword = \"hunter2 hunter2\"\n";

impl Folders {
    fn closed(&self) -> Option<Closed> {
        Closed::load(&self.0.join("state/web"))
    }

    /// Only this is on the card.
    fn only(&self, files: &[(&str, &str)]) {
        fs::remove_dir_all(self.0.join("from")).unwrap();
        fs::create_dir(self.0.join("from")).unwrap();
        for (name, data) in files {
            self.give(name, data);
        }
    }
}

/// Whoever wanted an administrator from the card must not get the first visitor instead.
#[test]
fn without_a_user_a_mistake_closes_the_setup() {
    let example = include_str!("../../../gluur.toml.example");
    let bad_admin = format!("{ADMIN}[ssh]\nenabled = 1\n");
    let bad_other = "[ssh]\nenabled = 1\n";
    let bad_part = MISTAKE
        .replace("pasword", "password")
        .replace("admin", "admn");
    let no_keys = "[ssh]\nenabled = true\n";
    let chain = ("tls.crt", "x");
    let mistake = Some(Closed::Mistake);
    let config = |c| vec![("gluur.toml", c)];
    for (files, outcome, closed) in [
        (config(MISTAKE), Outcome::Refused, mistake),
        (config(&bad_admin), Outcome::Refused, mistake),
        (config(&bad_part), Outcome::Refused, mistake),
        (config(bad_other), Outcome::Refused, mistake),
        (config(no_keys), Outcome::Refused, mistake),
        (config("admin"), Outcome::Refused, mistake),
        (config("a\0"), Outcome::Refused, mistake),
        // The settings are right, but nothing was imported, so there is no administrator.
        (
            vec![("gluur.toml", ADMIN), chain],
            Outcome::Refused,
            mistake,
        ),
        // These owners get what they expect: the first visitor.
        (vec![], Outcome::Nothing, None),
        (vec![chain], Outcome::Refused, None),
        (
            vec![("gluur.toml", NO_ADMIN), chain],
            Outcome::Refused,
            None,
        ),
        (config(example), Outcome::Refused, None),
        (config(""), Outcome::Refused, None),
        (config(NO_ADMIN), Outcome::Done, None),
        (vec![("authorized_keys", KEY_LINE)], Outcome::Done, None),
        (vec![("gluur.toml.example", "x")], Outcome::Nothing, None),
    ] {
        // On a new device, and also after an earlier mistake.
        for before in [false, true] {
            let f = Folders::new();
            if before {
                f.only(&[("gluur.toml", MISTAKE)]);
                f.run();
                assert_eq!(f.closed(), mistake);
            }
            f.only(&files);
            assert_eq!(f.run(), outcome, "{files:?}");
            assert_eq!(f.closed(), closed, "{files:?} {before}");
            let said = f.result().contains("nobody can set up");
            assert_eq!(said, closed.is_some(), "{files:?}");
            assert!(!f.result().contains("hunter2"));
            // The next start with the same file changes nothing, and nothing half done is left.
            let all = f.all("state");
            f.run();
            assert_eq!((f.closed(), f.all("state")), (closed, all), "{files:?}");
        }
    }

    // Corrected: the administrator is there and no mark is left.
    let f = Folders::new();
    f.give("gluur.toml", MISTAKE);
    f.run();
    f.give("gluur.toml", ADMIN);
    assert_eq!((f.run(), f.closed()), (Outcome::Done, None));
    // From now on there is a user, so a mistake closes nothing.
    f.give("gluur.toml", MISTAKE);
    assert_eq!((f.run(), f.closed()), (Outcome::Refused, None));
    assert!(!f.result().contains("nobody can set up"));
}

#[test]
fn a_card_that_cannot_be_read_closes_the_setup() {
    let f = Folders::new();
    let state = f.0.join("state");
    // No folder: nothing is known, so nothing changes.
    let missing = f.0.join("missing");
    run(&missing, &state, &state, true).unwrap();
    assert_eq!(f.closed(), None);
    f.give("gluur.toml", MISTAKE);
    f.run();
    run(&missing, &state, &state, true).unwrap();
    assert_eq!(f.closed(), Some(Closed::Mistake));
    // Something else than a folder.
    run(&f.0.join("from/gluur.toml"), &state, &state, true).unwrap();
    assert_eq!(f.closed(), Some(Closed::Unreadable));
    f.only(&[]);
    assert_eq!((f.run(), f.closed()), (Outcome::Nothing, None));
    fs::create_dir(f.0.join("from/gluur.toml")).unwrap();
    assert_eq!(
        (f.run(), f.closed()),
        (Outcome::Refused, Some(Closed::Mistake))
    );
    f.only(&[]);
    f.run();

    let state = state.to_str().unwrap().to_owned();
    let words = |w: &[&str]| w.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    let unreadable = words(&["--unreadable", "--state", &state]);
    assert_eq!(command(&unreadable).unwrap().unwrap(), Outcome::Nothing);
    assert_eq!(f.closed(), Some(Closed::Unreadable));
    assert!(command(&words(&["--unreadable"])).is_err());
    f.give("gluur.toml", ADMIN);
    assert_eq!((f.run(), f.closed()), (Outcome::Done, None));
    // There is a user now.
    command(&unreadable).unwrap().unwrap();
    assert_eq!(f.closed(), None);
}

/// Nothing is wrong with the file, but the device cannot store what it asks for.
#[test]
fn what_cannot_be_stored_closes_the_setup_too() {
    let f = Folders::new();
    fs::write(f.0.join("state/system"), "").unwrap();
    f.give("gluur.toml", format!("{ADMIN}{NO_ADMIN}"));
    assert!(f.run_until(None).is_err());
    assert_eq!(f.closed(), Some(Closed::Mistake));
    // The next one has no [admin], but it was not imported either.
    f.give("gluur.toml", NO_ADMIN);
    assert!(f.run_until(None).is_err());
    assert_eq!(f.closed(), Some(Closed::Mistake));
    fs::remove_file(f.0.join("state/system")).unwrap();
    assert_eq!((f.run(), f.closed()), (Outcome::Done, None));
}

/// Power cuts at each step: closed stays closed until the card is right, and a complete start always decides the same.
#[test]
fn a_power_cut_does_not_open_the_setup() {
    let user = |f: &Folders| f.read("state/web/auth.toml").is_some();
    for (before, card, open) in [
        (None, Some(MISTAKE), false),
        (Some(MISTAKE), Some(MISTAKE), false),
        (Some(MISTAKE), Some(ADMIN), false),
        (Some(MISTAKE), Some(NO_ADMIN), true),
        (Some(MISTAKE), None, true),
        (None, Some(WRONG_NAME), false),
        (Some(MISTAKE), Some(WRONG_NAME), false),
    ] {
        for left in 0.. {
            let f = Folders::new();
            if let Some(b) = before {
                f.give("gluur.toml", b);
                f.run();
            }
            f.only(&[]);
            if card == Some(WRONG_NAME) {
                f.give("gluur.toml.txt", ADMIN);
            } else if let Some(c) = card {
                f.give("gluur.toml", c);
            }
            // The server does not run before an import that came to its end.
            let end = f.run_until(Some(left)).is_ok();
            if before.is_some() && !open {
                assert!(user(&f) || f.closed().is_some(), "{card:?} {left}");
            }
            f.run();
            f.run();
            let is_open = !user(&f) && f.closed().is_none();
            assert_eq!(is_open, open, "{card:?} {left}");
            if end && left > 40 {
                break;
            }
            assert!(left < 200);
        }
    }
}

#[test]
fn a_wrong_name_is_a_mistake() {
    let example = include_str!("../../../gluur.toml.example");
    let filled = format!("{example}\n{ADMIN}");
    let broken = format!("{example}\n{MISTAKE}");
    for (name, data, counts) in [
        ("gluur.toml.txt", ADMIN, true),
        ("gluur.txt", ADMIN, true),
        ("gluur.toml.toml", ADMIN, true),
        ("Gluur.TOML.Txt", ADMIN, true),
        ("GLUUR.TXT", NO_ADMIN, true),
        ("gluur.toml.rtf", "{", true),
        ("gluur", "", true),
        ("gluur.toml.example.txt", &filled, true),
        ("Gluur.toml.example.txt", &broken, true),
        ("gluur.toml.example.txt", example, false),
        ("gluur.toml.example", example, false),
        ("gluur.toml.example", &filled, false),
        ("._gluur.toml", "x", false),
        ("._gluur.toml.txt", "x", false),
        (".gluur.toml.swp", "x", false),
        ("~$gluur.toml.docx", "x", false),
        ("gluur.toml.bak", ADMIN, false),
        ("notes.txt", ADMIN, false),
        ("my gluur.txt", ADMIN, false),
        ("result.txt", "x", false),
    ] {
        let f = Folders::new();
        f.only(&[(name, data)]);
        let (outcome, closed) = match counts {
            true => (Outcome::Refused, Some(Closed::Name)),
            false => (Outcome::Nothing, None),
        };
        for _ in 0..2 {
            assert_eq!((f.run(), f.closed()), (outcome, closed), "{name}");
        }
        // The file of the owner is as it was.
        assert_eq!(f.read(&format!("from/{name}")).unwrap(), data);
        if counts {
            let said = f.result();
            for part in [
                name,
                "must be gluur.toml",
                "Windows may hide",
                "nobody can set up",
            ] {
                assert!(said.contains(part), "{said}");
            }
            assert!(!said.contains("hunter2"));
            // The right name.
            f.only(&[("gluur.toml", ADMIN)]);
            assert_eq!((f.run(), f.closed()), (Outcome::Done, None));
            // With a user it is only said.
            f.only(&[(name, data)]);
            assert_eq!((f.run(), f.closed()), (Outcome::Refused, None));
            assert!(!f.result().contains("nobody can set up"));
            // Gone.
            f.only(&[]);
            assert_eq!(f.run(), Outcome::Nothing);
        }
    }
    let f = Folders::new();
    fs::create_dir(f.0.join("from/gluur")).unwrap();
    assert_eq!((f.run(), f.closed()), (Outcome::Nothing, None));
}

/// Then only gluur.toml counts, and the owner hears about the other one.
#[test]
fn the_right_name_goes_before_a_wrong_one() {
    let other = ("gluur.toml.txt", ADMIN);
    let example = include_str!("../../../gluur.toml.example");
    for (config, outcome, closed) in [
        (ADMIN, Outcome::Done, None),
        (NO_ADMIN, Outcome::Done, None),
        (example, Outcome::Refused, None),
        (MISTAKE, Outcome::Refused, Some(Closed::Mistake)),
    ] {
        let f = Folders::new();
        f.only(&[other]);
        f.run();
        assert_eq!(f.closed(), Some(Closed::Name));
        f.only(&[("gluur.toml", config), other]);
        assert_eq!((f.run(), f.closed()), (outcome, closed));
        assert!(
            f.result()
                .contains("Not used, because only gluur.toml counts: gluur.toml.txt")
        );
        assert_eq!(f.read("from/gluur.toml.txt").unwrap(), ADMIN);
        let ben = f
            .read("state/web/auth.toml")
            .is_some_and(|a| a.contains("Ben"));
        assert_eq!(ben, config == ADMIN);
    }
}
