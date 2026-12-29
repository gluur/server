//! The network of a Linux system, with the programs `ip`, `udhcpc` and `wpa_supplicant`. No shell is involved, and nothing else may
//! change the same connections.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gluur_core::board::Network;
use gluur_core::net::{Address, Link, Settings, Station, Wireless};

use crate::dhcp;
use crate::radio::{self, Control};

const PORTS: &str = "/sys/class/net";
/// The DNS servers, in our folder. `/etc/resolv.conf` of the system must be a link to it, because we may not change files there.
const DNS: &str = "resolv.conf";
/// The time servers that the router gave, one address in each line, for the system. Without one there is no file.
const NTP: &str = "ntp";
const NTP_MAX: usize = 4;
/// Our own program under a name that `udhcpc` can start.
pub const EVENT: &str = "event";
/// A helper that ended is started again after this time.
const AGAIN: Duration = Duration::from_secs(5);
/// The cable is preferred to the radio.
const METRICS: [u32; 2] = [100, 200];

/// The programs of the system are there. Our own surroundings are empty, so nothing else says it; Alpine has all three in /sbin.
const PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";

fn program(name: &str) -> Command {
    let mut c = Command::new(name);
    c.env("PATH", PATH);
    c
}

/// A program that must run all the time.
struct Helper {
    command: Command,
    name: &'static str,
    child: Option<Child>,
    start: Instant,
}

impl Helper {
    fn start(name: &'static str, mut command: Command) -> io::Result<Self> {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = command
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("{name}: {e}")))?;
        Ok(Helper {
            command,
            name,
            child: Some(child),
            start: Instant::now(),
        })
    }

    fn work(&mut self, now: Instant) {
        if let Some(c) = &mut self.child
            && let Ok(Some(status)) = c.try_wait()
        {
            gluur_core::log!("net: {} ended ({status})", self.name);
            self.child = None;
            self.start = now + AGAIN;
        }
        if self.child.is_none() && now >= self.start {
            self.start = now + AGAIN;
            self.child = self.command.spawn().ok();
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

pub struct Linux {
    /// For the helpers. Nothing in it survives a restart of the device.
    folder: PathBuf,
    /// `udhcpc` for the cable and for the radio.
    dhcp: [Option<Helper>; 2],
    supplicant: Option<Helper>,
    country: Option<String>,
    used: Settings,
    /// The cable and the radio were there and got their settings. A driver may be slower than we are.
    done: [bool; 2],
}

impl Linux {
    pub fn new(folder: &Path, country: Option<String>) -> io::Result<Self> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
        let _ = ip(&["link", "set", "dev", "lo", "up"]);
        let l = Linux {
            folder: folder.into(),
            dhcp: [None, None],
            supplicant: None,
            country,
            used: Settings::default(),
            done: [false; 2],
        };
        l.end_old();
        Ok(l)
    }

    /// When we were killed, our helpers are still there.
    fn end_old(&self) {
        let text = fs::read_to_string(self.folder.join("helpers")).unwrap_or_default();
        for line in text.lines() {
            let Some((id, name)) = line.split_once(' ') else {
                continue;
            };
            // The number may belong to another program by now.
            let is = fs::read_to_string(format!("/proc/{id}/comm")).unwrap_or_default();
            let id = id.parse().ok().and_then(rustix::process::Pid::from_raw);
            if let Some(id) = id
                && is.trim() == name
            {
                let _ = rustix::process::kill_process(id, rustix::process::Signal::KILL);
            }
        }
    }

    fn remember(&self) {
        let all = self.dhcp.iter().flatten().chain(&self.supplicant);
        let line = |h: &Helper| Some(format!("{} {}\n", h.child.as_ref()?.id(), h.name));
        let text: String = all.filter_map(line).collect();
        let _ = fs::write(self.folder.join("helpers"), text);
    }

    fn port(wireless: bool) -> Option<String> {
        ports().into_iter().find(|p| p.1 == wireless).map(|p| p.0)
    }

    fn connect(&mut self, wireless: bool, address: &Address) -> io::Result<()> {
        let i = usize::from(wireless);
        self.dhcp[i] = None;
        let Some(port) = Self::port(wireless) else {
            return Ok(());
        };
        clear(&port, &self.folder)?;
        ip(&["link", "set", "dev", &port, "up"])?;
        if *address != Address::Auto {
            return set(&port, METRICS[i], &self.folder, address);
        }
        let mut c = program("udhcpc");
        // Quick at first and for ever: the cable or the radio may come later.
        // Option 42, the time servers, is not asked for without `-O`.
        c.args(["-O", "ntpsrv"]);
        c.args(["-f", "-i", &port, "-t", "3", "-T", "2", "-A", "3", "-s"])
            .arg(self.folder.join(EVENT));
        if let Ok(name) = rustix::system::uname().nodename().to_str()
            && is_host_name(name)
        {
            c.args(["-x", &format!("hostname:{name}")]);
        }
        c.env(dhcp::METRIC, METRICS[i].to_string())
            .env(dhcp::FOLDER, &self.folder);
        self.dhcp[i] = Some(Helper::start("udhcpc", c)?);
        Ok(())
    }

    fn supplicant(&self, port: &str, w: Option<&Wireless>) -> io::Result<Helper> {
        let file = self.folder.join("radio.conf");
        let text = radio::settings(&self.folder.join("radio"), self.country.as_deref(), w);
        write_private(&file, &text)?;
        // What a killed one leaves behind would keep the next one from starting.
        let _ = fs::remove_file(self.folder.join("radio").join(port));
        let mut c = program("wpa_supplicant");
        c.args(["-i", port, "-D", "nl80211,wext", "-c"]).arg(&file);
        Helper::start("wpa_supplicant", c)
    }

    fn radio(&mut self, w: Option<&Wireless>) -> io::Result<()> {
        self.dhcp[1] = None;
        self.supplicant = None;
        let Some(port) = Self::port(true) else {
            return Ok(());
        };
        let Some(w) = w else {
            clear(&port, &self.folder)?;
            return ip(&["link", "set", "dev", &port, "down"]);
        };
        self.supplicant = Some(self.supplicant(&port, Some(w))?);
        self.connect(true, &w.address)
    }

    /// Gives the cable (0) or the radio (1) its settings.
    fn settle(&mut self, i: usize) -> io::Result<()> {
        let there = Self::port(i == 1).is_some();
        let result = if i == 0 {
            self.connect(false, &self.used.wired.clone())
        } else {
            self.radio(self.used.wireless.clone().as_ref())
        };
        self.done[i] = there && result.is_ok();
        result
    }

    /// Waits until a supplicant that was just started listens.
    fn control(&self, port: &str) -> io::Result<Control> {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            match Control::open(&self.folder, port) {
                Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(100)),
                r => return r,
            }
        }
    }
}

impl Network for Linux {
    fn links(&mut self) -> Vec<Link> {
        ports()
            .into_iter()
            .map(|(name, wireless)| {
                let read = |what| {
                    let text = fs::read_to_string(Path::new(PORTS).join(&name).join(what));
                    text.unwrap_or_default()
                };
                let network = self
                    .supplicant
                    .as_ref()
                    .filter(|_| wireless)
                    .and_then(|_| Control::open(&self.folder, &name).ok()?.network());
                Link {
                    wireless,
                    connected: if wireless {
                        network.is_some()
                    } else {
                        read("carrier").trim() == "1"
                    },
                    hardware: hardware(&read("address")).unwrap_or_default(),
                    addresses: addresses(&name),
                    network,
                }
            })
            .collect()
    }

    fn scan(&mut self) -> io::Result<Vec<Station>> {
        let port = Self::port(true).ok_or_else(|| io::Error::other("there is no radio"))?;
        if self.supplicant.is_some() {
            return self.control(&port)?.scan();
        }
        // Only for this look.
        let supplicant = self.supplicant(&port, None)?;
        let found = self.control(&port).and_then(|c| c.scan());
        drop(supplicant);
        let _ = ip(&["link", "set", "dev", &port, "down"]);
        found
    }

    fn apply(&mut self, before: Option<&Settings>, now: &Settings) -> io::Result<()> {
        self.used = now.clone();
        let same = [
            before.is_some_and(|b| b.wired == now.wired),
            before.is_some_and(|b| b.wireless == now.wireless),
        ];
        // Both, also when one of them does not work.
        let mut result = Ok(());
        for (i, same) in same.into_iter().enumerate() {
            if !same {
                result = result.and(self.settle(i));
            }
        }
        self.remember();
        result
    }

    fn work(&mut self, now: Instant) {
        for i in [0, 1] {
            if !self.done[i] && Self::port(i == 1).is_some() {
                let again = self.settle(i);
                let _ = again.map_err(|e| gluur_core::log!("net: {e}"));
            }
        }
        for h in self.dhcp.iter_mut().flatten().chain(&mut self.supplicant) {
            h.work(now);
        }
        self.remember();
    }
}

/// The connections with hardware behind them, and whether they are wireless. What the USB port to the computer makes is not one of them.
fn ports() -> Vec<(String, bool)> {
    let mut all: Vec<(String, bool)> = fs::read_dir(PORTS)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let device = fs::canonicalize(e.path().join("device")).ok()?;
            let kind = fs::read_to_string(e.path().join("type")).ok()?;
            if kind.trim() != "1" || device.to_string_lossy().contains("/gadget") {
                return None;
            }
            let wireless = e.path().join("phy80211").exists() || e.path().join("wireless").exists();
            Some((e.file_name().into_string().ok()?, wireless))
        })
        .collect();
    all.sort();
    all
}

fn hardware(text: &str) -> Option<[u8; 6]> {
    let mut parts = text.trim().split(':');
    let mut out = [0; 6];
    for b in &mut out {
        *b = u8::from_str_radix(parts.next()?, 16).ok()?;
    }
    Some(out)
}

/// RFC 1123, 2.1.
fn is_host_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

fn ip(arguments: &[&str]) -> io::Result<()> {
    let out = program("ip")
        .args(arguments)
        .stdin(Stdio::null())
        .output()?;
    if out.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&out.stderr);
    let why = why.lines().next().unwrap_or_default();
    Err(io::Error::other(format!(
        "ip {}: {why}",
        arguments.join(" ")
    )))
}

fn addresses(port: &str) -> Vec<String> {
    let out = program("ip")
        .args(["-o", "addr", "show", "dev", port])
        .stdin(Stdio::null())
        .output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    listed(&text.unwrap_or_default())
}

fn listed(text: &str) -> Vec<String> {
    let mut words = text.split_whitespace();
    let mut all = Vec::new();
    while let Some(w) = words.next() {
        if w == "inet" || w == "inet6" {
            all.extend(words.next().map(str::to_owned));
        }
    }
    all
}

/// Takes the IPv4 address, the routes with it and the DNS servers away.
pub(crate) fn clear(port: &str, folder: &Path) -> io::Result<()> {
    ip(&["-4", "addr", "flush", "dev", port])?;
    // Usually it is gone with the address.
    let _ = ip(&["-4", "route", "flush", "dev", port]);
    names(port, folder, &[])?;
    times(port, folder, &[])
}

pub(crate) fn set(port: &str, metric: u32, folder: &Path, to: &Address) -> io::Result<()> {
    let Address::Fixed {
        address,
        prefix,
        router,
        dns,
    } = to
    else {
        return Ok(());
    };
    let whole = format!("{address}/{prefix}");
    // When a lease goes on, nothing changes for the connections that are open.
    if !addresses(port).contains(&whole) {
        ip(&["-4", "addr", "flush", "dev", port])?;
        ip(&["addr", "add", &whole, "broadcast", "+", "dev", port])?;
    }
    let metric = metric.to_string();
    let _ = ip(&["route", "del", "default", "dev", port]);
    if let Some(r) = router {
        let r = r.to_string();
        ip(&[
            "route", "add", "default", "via", &r, "dev", port, "metric", &metric,
        ])?;
    }
    names(port, folder, dns)
}

/// Stores the DNS servers of this connection, and gives the system those of all of them.
fn names(port: &str, folder: &Path, dns: &[std::net::Ipv4Addr]) -> io::Result<()> {
    let text: String = dns.iter().map(|d| format!("nameserver {d}\n")).collect();
    fs::write(folder.join(format!("dns-{port}")), text)?;
    let read = |p: String| fs::read_to_string(folder.join(format!("dns-{p}"))).unwrap_or_default();
    let all: String = of_ports().into_iter().map(read).collect();
    fs::write(folder.join(DNS), all)
}

/// Those of the cable first.
fn of_ports() -> Vec<String> {
    let mut ports = ports();
    ports.sort_by_key(|p| p.1);
    ports.into_iter().map(|p| p.0).collect()
}

/// The same for the time servers.
pub(crate) fn times(port: &str, folder: &Path, ntp: &[std::net::Ipv4Addr]) -> io::Result<()> {
    let text: String = ntp.iter().map(|a| format!("{a}\n")).collect();
    fs::write(folder.join(format!("ntp-{port}")), text)?;
    publish_times(folder, &of_ports())
}

/// At most [`NTP_MAX`] in all, each one once. The file is replaced as a whole.
fn publish_times(folder: &Path, ports: &[String]) -> io::Result<()> {
    let mut all: Vec<String> = Vec::new();
    for p in ports {
        let text = fs::read_to_string(folder.join(format!("ntp-{p}"))).unwrap_or_default();
        for line in text.lines() {
            if all.len() < NTP_MAX && !all.iter().any(|a| a == line) {
                all.push(line.to_owned());
            }
        }
    }
    let file = folder.join(NTP);
    if all.is_empty() {
        return match fs::remove_file(file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let new = folder.join("ntp.new");
    fs::write(&new, all.join("\n") + "\n")?;
    fs::rename(new, file)
}

fn write_private(file: &Path, text: &str) -> io::Result<()> {
    let _ = fs::remove_file(file);
    let mut f = fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)?;
    f.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_servers_of_both_connections_are_in_one_file() {
        let dir = std::env::temp_dir().join(format!("gluur-ntp-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let ports = ["eth0".to_owned(), "wlan0".to_owned()];
        let file = || fs::read_to_string(dir.join(NTP)).ok();
        publish_times(&dir, &ports).unwrap();
        assert_eq!(file(), None);
        fs::write(dir.join("ntp-wlan0"), "10.0.0.5\n10.0.0.1\n").unwrap();
        fs::write(dir.join("ntp-eth0"), "10.0.0.1\n10.0.0.2\n10.0.0.3\n").unwrap();
        publish_times(&dir, &ports).unwrap();
        assert_eq!(file().unwrap(), "10.0.0.1\n10.0.0.2\n10.0.0.3\n10.0.0.5\n");
        assert!(!dir.join("ntp.new").exists());
        for p in &ports {
            fs::write(dir.join(format!("ntp-{p}")), "").unwrap();
        }
        publish_times(&dir, &ports).unwrap();
        assert_eq!(file(), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn output_of_the_system_is_read() {
        let text = "2: eth0    inet 10.0.2.15/24 brd 10.0.2.255 scope global eth0\\  valid_lft forever\n\
                    2: eth0    inet6 fe80::1/64 scope link \\  valid_lft forever\n";
        assert_eq!(listed(text), ["10.0.2.15/24", "fe80::1/64"]);
        assert_eq!(hardware("02:00:0a:00:00:ff\n"), Some([2, 0, 10, 0, 0, 255]));
        assert_eq!(hardware("02:00"), None);
        assert!(is_host_name("gluur-1.lan") && !is_host_name("") && !is_host_name("a b"));
    }
}
