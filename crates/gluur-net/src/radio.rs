//! The wireless network, with `wpa_supplicant`.

use std::io;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gluur_core::net::{FOUND_MAX, Secret, Station, Wireless, is_network_name};

const ANSWER: Duration = Duration::from_secs(2);
const SCAN: Duration = Duration::from_secs(8);

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The key that WPA2 makes from a password. IEEE 802.11-2020, J.4.1.
fn key(password: &str, network: &str) -> [u8; 32] {
    const TIMES: std::num::NonZeroU32 = std::num::NonZeroU32::new(4096).unwrap();
    let mut key = [0; 32];
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA1,
        TIMES,
        network.as_bytes(),
        password.as_bytes(),
        &mut key,
    );
    key
}

/// The settings for `wpa_supplicant`. `None`: only for a look around.
pub fn settings(control: &Path, country: Option<&str>, w: Option<&Wireless>) -> String {
    let mut text = format!("ctrl_interface={}\n", control.display());
    if let Some(c) = country {
        text += &format!("country={c}\n");
    }
    let Some(w) = w else { return text };
    // Everything as a number, so that no letter can mean anything. Even between quotation marks, `"` and `#` together do.
    let name = hex(w.network.as_bytes());
    text += &format!("network={{\n\tssid={name}\n");
    if w.hidden {
        text += "\tscan_ssid=1\n";
    }
    text += &match &w.secret {
        // WPA2 takes the key, WPA3 the password itself.
        Secret::New(s) => format!(
            "\tkey_mgmt=WPA-PSK WPA-PSK-SHA256 SAE\n\tieee80211w=1\n\tpsk={}\n\tsae_password={}\n",
            hex(&key(s, &w.network)),
            hex(s.as_bytes())
        ),
        _ => "\tkey_mgmt=NONE\n".into(),
    };
    text + "}\n"
}

/// The control socket of a running `wpa_supplicant`.
pub struct Control {
    socket: UnixDatagram,
    own: PathBuf,
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.own);
    }
}

impl Control {
    pub fn open(folder: &Path, port: &str) -> io::Result<Self> {
        let own = folder.join("asks");
        let _ = std::fs::remove_file(&own);
        let socket = UnixDatagram::bind(&own)?;
        let c = Control { socket, own };
        c.socket.connect(folder.join("radio").join(port))?;
        Ok(c)
    }

    fn receive(&self, end: Instant) -> io::Result<String> {
        let left = end.saturating_duration_since(Instant::now());
        self.socket
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
        let mut data = vec![0; 16 * 1024];
        let n = self.socket.recv(&mut data)?;
        Ok(String::from_utf8_lossy(&data[..n]).into_owned())
    }

    fn ask(&self, what: &str) -> io::Result<String> {
        self.socket.send(what.as_bytes())?;
        let end = Instant::now() + ANSWER;
        loop {
            let text = self.receive(end)?;
            // Events begin with their importance, like `<3>`.
            if !text.starts_with('<') {
                return Ok(text);
            }
        }
    }

    pub fn scan(&self) -> io::Result<Vec<Station>> {
        let end = Instant::now() + SCAN;
        self.ask("ATTACH")?;
        // Another scan may be going on, and that one is as good.
        let answer = self.ask("SCAN")?;
        if !answer.starts_with("OK") && !answer.starts_with("FAIL-BUSY") {
            return Err(io::Error::other(format!(
                "no scan: {}",
                answer.trim().escape_debug()
            )));
        }
        while !self.receive(end)?.contains("CTRL-EVENT-SCAN-RESULTS") {}
        let _ = self.ask("DETACH");
        Ok(stations(&self.ask("SCAN_RESULTS")?))
    }

    /// The network to which the radio is connected, and how strong it is.
    pub fn network(&self) -> Option<(String, i8)> {
        let status = self.ask("STATUS").ok()?;
        if value(&status, "wpa_state") != Some("COMPLETED") {
            return None;
        }
        let name = plain(value(&status, "ssid")?)?;
        let signal = self.ask("SIGNAL_POLL").unwrap_or_default();
        Some((name, strength(value(&signal, "RSSI").unwrap_or("0"))))
    }
}

fn value<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
}

fn strength(text: &str) -> i8 {
    text.parse::<i32>().unwrap_or(-100).clamp(-100, 0) as i8
}

/// The lines have an address, a frequency, the strength, the kinds of protection and the name. Of a network with several stations the strongest
/// one counts.
fn stations(text: &str) -> Vec<Station> {
    let mut all: Vec<Station> = Vec::new();
    for line in text.lines().skip(1) {
        let mut parts = line.splitn(5, '\t').skip(2);
        let (Some(s), Some(kinds), Some(name)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        // A hidden network has no name here.
        let Some(network) = plain(name).filter(|n| is_network_name(n)) else {
            continue;
        };
        let protected = ["WPA", "RSN", "WEP", "SAE", "OWE"];
        let open = !protected.iter().any(|p| kinds.contains(p));
        let s = Station {
            network,
            strength: strength(s),
            open,
            usable: open || kinds.contains("PSK") || kinds.contains("SAE"),
        };
        let same = |o: &&mut Station| (&o.network, o.open) == (&s.network, s.open);
        match all.iter_mut().find(same) {
            Some(o) if o.strength >= s.strength => {}
            Some(o) => *o = s,
            None => all.push(s),
        }
    }
    all.sort_by_key(|s| -i32::from(s.strength));
    all.truncate(FOUND_MAX);
    all
}

/// Undoes how `wpa_supplicant` writes a name. `None` if it is no text.
fn plain(name: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut from = name.bytes();
    while let Some(b) = from.next() {
        out.push(match b {
            b'\\' => match from.next()? {
                b'x' => {
                    let digits = [from.next()?, from.next()?];
                    u8::from_str_radix(std::str::from_utf8(&digits).ok()?, 16).ok()?
                }
                b'n' => b'\n',
                b'r' => b'\r',
                b't' => b'\t',
                b'e' => 27,
                b => b,
            },
            b => b,
        });
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gluur_core::net::Address;

    #[test]
    fn a_list_of_networks_is_read() {
        let text = "bssid / frequency / signal level / flags / ssid\n\
            02:00:00:00:01:00\t2412\t-70\t[WPA2-PSK-CCMP][ESS]\tHome\n\
            02:00:00:00:01:01\t5180\t-52\t[WPA2-PSK+SAE-CCMP][ESS]\tHome\n\
            02:00:00:00:02:00\t2412\t-40\t[ESS]\tCaf\\xc3\\xa9 \\\"1\\\"\n\
            02:00:00:00:03:00\t2412\t-80\t[WPA2-EAP-CCMP][ESS]\tOffice\n\
            02:00:00:00:04:00\t2412\t-80\t[WPA2-PSK-CCMP][ESS]\t\n\
            02:00:00:00:05:00\t2412\t-80\t[WEP][ESS]\tOld\n\
            02:00:00:00:06:00\t2412\t-80\t[ESS]\tbad\\nname\n\
            02:00:00:00:07:00\t2412\t-80\t[ESS]\t\\xff\n\
            nonsense\n";
        let got = stations(text);
        let got: Vec<_> = got
            .iter()
            .map(|s| (s.network.as_str(), s.strength, s.open, s.usable))
            .collect();
        assert_eq!(
            got,
            [
                ("Caf\u{e9} \"1\"", -40, true, true),
                ("Home", -52, false, true),
                ("Office", -80, false, false),
                ("Old", -80, false, false),
            ]
        );
    }

    /// The first test vector of IEEE 802.11-2020, J.4.2.
    #[test]
    fn the_key_is_that_of_the_standard() {
        assert_eq!(
            hex(&key("password", "IEEE")),
            "f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e"
        );
    }

    #[test]
    fn a_name_or_password_cannot_add_settings() {
        let w = Wireless {
            network: "a\"\n}".into(),
            secret: Secret::New("pass\"word}{#".into()),
            hidden: true,
            address: Address::Auto,
        };
        let text = settings(Path::new("/run/x"), None, Some(&w));
        assert!(text.contains("\tssid=61220a7d\n"), "{text}");
        assert!(
            text.contains("\tsae_password=7061737322776f72647d7b23\n"),
            "{text}"
        );
        assert_eq!(text.lines().count(), 9);
        assert_eq!(settings(Path::new("/r"), None, None), "ctrl_interface=/r\n");
        let text = settings(Path::new("/r"), Some("NL"), None);
        assert_eq!(text, "ctrl_interface=/r\ncountry=NL\n");
    }
}
