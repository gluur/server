# Network settings

The owner can change the network of the device in the browser: the address of the cable connection (automatic or fixed) and one wireless network. IPv6 needs no settings; the kernel does it.

## A mistake must not lock anybody out

New settings are on trial for 5 minutes. They stay only when somebody who is logged in chooses "Keep these settings" while they are in use. Otherwise the old ones come back, also after a power cut, because only confirmed settings are stored. The page says which address is new, and it asks for the confirmation at once when somebody logs in there. A wrong password for a wireless network shows as "not connected", so the owner sees it before keeping it.

The net role refuses the confirmation before the new settings are in use, because until then the request came over the old ones.

## Who does what

- `page/network.js` → web role (`gluur-web/src/network.rs`) → role `net` (`gluur-net`). The web role has no rights to the network settings. It asks for the password of the owner before each change.
- The role `net` (user 8105) checks every field again. It runs `ip`, `udhcpc` and `wpa_supplicant` without a shell. It is no root: it has the rights NET_ADMIN, NET_RAW and NET_BIND_SERVICE, and so have the programs that it starts. Its filter for system calls is weaker than the others, because the programs of the system need many calls: it forbids a list instead of allowing one.
- `udhcpc` starts our own program for its events (`gluur bound` and so on), so nothing that a router sends reaches a shell. Bad addresses are dropped.
- `udhcpc` also asks for the time servers (DHCP option 42). Their addresses, at most four, are in `/run/gluur-net/ntp`, one in each line, for the system. Without one there is no file.
- The wireless password never leaves the role: the page only hears that there is one. It is in `<state>/net/settings` and `/run/gluur-net/radio.conf`, both readable only for the role. It is stored as it is, because WPA3 needs it; who can read the memory card can read it.

## What the image must do

Changing the network is off without `--network on`, so that Gluur never fights with another system over it (as on the cards that we test now). With it, nothing else may manage the connections, and the image needs:

- `ip`, `udhcpc` (both in busybox) and `wpa_supplicant` with the driver nl80211 or wext, and the kernel module and firmware of the radio loaded before the server starts;
- `/etc/resolv.conf` as a link to `/run/gluur-net/resolv.conf`;
- something that sets the network up when the server does not start at all. When the server only ends, the cable keeps its address, but a lease is not renewed and the radio disconnects.

The first connection with hardware behind it is the cable, the first with a radio is Wi-Fi. What the USB port to the computer makes is left out.

## What we know about the devices

None of this is an approved specification (2026-12-25). What the cards have was read from two running test cards. What the image does was read
from its scripts and not tried on a board.

- **Ethernet:** both cards have one port, `eth0`. No model with two is known, but only these two were looked at. `lo`, `usb0` and `ip6tnl0` are there too and must be ignored:
  the server takes only connections with hardware behind them, and not those of the USB port to the computer. That was not tried with a real `usb0`.
- **Hardware address:** the one of the driver is random at each start. The image sets a fixed one, from the serial number of the chip or from the file `eth.mac` on the boot
  partition. The server does not set it, so the image must do that before it starts the server.
- **Wi-Fi:** two families of chips are possible, both on SDIO: AIC8800 (modules `aic8800_bsp` and `aic8800_fdrv`, firmware folder `aic8800_sdio`) and RTL8733BS (module
  `8733bs`, firmware built in, needs `cfg80211`). The image loads the driver and has `wpa_supplicant`. The connection should be called `wlan0`, but neither card has one.
- **No radio is normal,** also when its modules are loaded. The page then shows nothing about Wi-Fi.

Open: whether our use of `wpa_supplicant` works with these two drivers. No hardware for that is there now; it is tried only with the simulated radio of Linux.

## Not possible yet

IPv6 with fixed addresses, VLANs, networks with a user name (802.1X), several known wireless networks, and an own access point. The name of the device has a part of its own, see [hostname.md](hostname.md).

## Tests

`crates/gluur-net` (trial, files, leases, the settings of `wpa_supplicant`), `crates/gluur/tests/network.rs`, `browser.rs`, and `tools/test-net.sh`: a virtual machine with the real programs, a router and a simulated radio.

## Ports

| Port | For |
|---|---|
| the one of `--listen`, TCP | the page, with HTTPS, and the picture when WebRTC does not work |
| `--http-port`, TCP | only the way to the page: every request gets a 307 to the same host and path over HTTPS. Normally 80 if the page is on 443, otherwise there is none. `off` turns it off |
| `--webrtc-port`, UDP | the picture over WebRTC. Normally the number of `--listen`, or 8443 if that is below 1024 |

So with `--listen [::]:443`, a firewall between the browser and the device must let TCP 443 and UDP 8443 through to the device, and the answers back. Without UDP the picture
still comes, over TCP.

**Plain HTTP** (`gluur-web/src/redirect.rs`) has no page, no login, no cookie and no WebSocket. The answer is 307, so the browser remembers nothing: with 301 or 308 a wrong port would stay
in it for good. There is no HSTS, because with the certificate that the device makes itself a browser would then let nobody in. The host comes from the request, if it can be a name or an
address; everything else gets a 400. It has 16 connections of its own, one request for each, and 10 seconds. If the port cannot be opened, because another web server has it, the
log says so once and the server runs without it. That is no fault for an update either. An older server does not know the option and does not start with it.

The UDP port must be 1024 or higher, and the server does not start with a lower one. Measured on a Mac on 2026-12-27: Chrome takes a candidate with a private address and port 443 without
an error, but ignores it and sends nothing. With 3478 or 8443 it connects. A page on port 443 therefore had no WebRTC, and our tests did not see it because they all used high ports.

## IPv6

`--listen [::]:443` takes every address, IPv6 and IPv4, with one socket each for TCP and UDP. The web role still opens them before it gives up its rights, and gets no new ones. A kernel without
IPv6 gets IPv4 only, and the log says so. The normal address stays 127.0.0.1.

- With IPv6 there is often no NAT. Most home routers block connections from outside, but if one does not, the login page can be reached from the internet.
- With several addresses of the same kind the kernel chooses from which one the video goes out. If that is another one than the browser opened, WebRTC does not connect and the page uses its other way. Not tested.
- The programs are looked for in /usr/sbin, /usr/bin, /sbin and /bin, and nowhere else.
