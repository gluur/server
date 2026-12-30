//! What `udhcpc` tells about an address. It starts a program for each event and gives the values in the environment. That program is ours, so
//! nothing from the network ever reaches a shell.

use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use gluur_core::net::{Address, DNS_MAX, is_host};

use crate::linux::{clear, set, times};

/// Names in the environment of `udhcpc` that it hands on.
pub(crate) const METRIC: &str = "GLUUR_METRIC";
pub(crate) const FOLDER: &str = "GLUUR_FOLDER";

pub const EVENTS: [&str; 5] = ["deconfig", "bound", "renew", "nak", "leasefail"];

/// Handles the event of this name. `None`: it is no event, or `udhcpc` did not start us.
pub fn event(name: &str) -> Option<io::Result<()>> {
    let get = |name: &str| std::env::var(name).ok();
    let folder = PathBuf::from(get(FOLDER)?);
    if !EVENTS.contains(&name) {
        return None;
    }
    let port = get("interface")?;
    let metric = get(METRIC)?.parse().ok()?;
    Some(match name {
        "deconfig" => clear(&port, &folder),
        "bound" | "renew" => use_lease(&port, metric, &folder, get),
        _ => Ok(()),
    })
}

fn use_lease(
    port: &str,
    metric: u32,
    folder: &Path,
    get: impl Fn(&str) -> Option<String>,
) -> io::Result<()> {
    let lease = lease(&get).ok_or_else(|| io::Error::other("the router gave a bad address"))?;
    set(port, metric, folder, &lease)?;
    times(port, folder, &time_servers(&get))
}

/// The time servers of option 42: only addresses that one device can have. They come from the network.
fn time_servers(get: impl Fn(&str) -> Option<String>) -> Vec<Ipv4Addr> {
    let text = get("ntpsrv").unwrap_or_default();
    let all = text.split_whitespace().filter_map(|a| a.parse().ok());
    all.filter(|a| is_host(*a)).take(4).collect()
}

/// Takes only what is an address. A router that is not in our own network is left out: we could not reach it.
fn lease(get: impl Fn(&str) -> Option<String>) -> Option<Address> {
    let ips = |name: &str| -> Vec<Ipv4Addr> {
        let text = get(name).unwrap_or_default();
        text.split_whitespace()
            .filter_map(|a| a.parse().ok())
            .collect()
    };
    let address = *ips("ip").first()?;
    let prefix = match get("mask").and_then(|m| m.parse().ok()) {
        Some(p) => p,
        None => {
            let mask = ips("subnet").first()?.to_bits();
            (mask.leading_ones() + mask.trailing_zeros() == 32)
                .then(|| mask.leading_ones() as u8)?
        }
    };
    let with = |router, dns| Address::Fixed {
        address,
        prefix,
        router,
        dns,
    };
    let good = |a: &Address| a.is_possible();
    let router = ips("router")
        .into_iter()
        .find(|r| good(&with(Some(*r), Vec::new())));
    let mut dns = ips("dns");
    dns.retain(|d| good(&with(None, vec![*d])));
    dns.truncate(DNS_MAX);
    Some(with(router, dns)).filter(good)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(values: &[(&str, &str)]) -> Option<Address> {
        lease(|name| {
            let v = values.iter().find(|(n, _)| *n == name);
            v.map(|(_, v)| (*v).to_owned())
        })
    }

    #[test]
    fn a_lease_is_read() {
        let a = Address::Fixed {
            address: "10.0.2.15".parse().unwrap(),
            prefix: 24,
            router: "10.0.2.2".parse().ok(),
            dns: vec!["10.0.2.3".parse().unwrap()],
        };
        let rest = [("router", "10.0.2.2"), ("dns", "10.0.2.3")];
        for mask in [("mask", "24"), ("subnet", "255.255.255.0")] {
            let all = [&[("ip", "10.0.2.15"), mask][..], &rest].concat();
            assert_eq!(read(&all), Some(a.clone()));
        }
    }

    #[test]
    fn only_addresses_of_single_devices_are_time_servers() {
        let read = |text: &str| time_servers(|_| Some(text.to_owned()));
        let good = |n: u8| Ipv4Addr::new(10, 0, 2, n);
        assert_eq!(read("10.0.2.1 10.0.2.2"), [good(1), good(2)]);
        let bad =
            "0.0.0.0 0.1.2.3 127.0.0.1 224.0.1.1 240.0.0.1 255.255.255.255 pool.ntp.org $(x) ::1";
        assert_eq!(read(bad), [] as [Ipv4Addr; 0]);
        assert_eq!(read(&format!("{bad} 10.0.2.1")), [good(1)]);
        assert_eq!(
            read("10.0.2.1 10.0.2.2 10.0.2.3 10.0.2.4 10.0.2.5").len(),
            4
        );
        assert!(time_servers(|_| None).is_empty());
    }

    #[test]
    fn a_bad_router_cannot_give_us_anything_else() {
        for bad in [
            &[][..],
            &[("ip", "10.0.2.15")],
            &[("ip", "10.0.2.15"), ("subnet", "255.0.255.0")],
            &[("ip", "10.0.2.15"), ("mask", "33")],
            &[("ip", "127.0.0.1"), ("mask", "8")],
            &[("ip", "$(reboot)"), ("mask", "24")],
        ] {
            assert_eq!(read(bad), None, "{bad:?}");
        }
        let odd = read(&[
            ("ip", "10.0.2.15"),
            ("mask", "24"),
            ("router", "1.2.3.4 ;x"),
            ("dns", "x\nsearch 0.0.0.0 9.9.9.9 1.1.1.1 1.0.0.1 8.8.8.8"),
        ]);
        let Some(Address::Fixed { router, dns, .. }) = odd else {
            panic!("{odd:?}")
        };
        assert_eq!((router, dns.len()), (None, 3));
    }
}
