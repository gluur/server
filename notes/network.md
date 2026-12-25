# Network settings

The owner can change the network of the device in the browser: the address of the cable connection (automatic or fixed) and one wireless network. IPv6 needs no settings; the kernel does it.

## A mistake must not lock anybody out

New settings are on trial for 5 minutes. They stay only when somebody who is logged in chooses "Keep these settings" while they are in use. Otherwise the old ones come back, also after a power cut, because only confirmed settings are stored. The page says which address is new, and it asks for the confirmation at once when somebody logs in there. A wrong password for a wireless network shows as "not connected", so the owner sees it before keeping it.

The net role refuses the confirmation before the new settings are in use, because until then the request came over the old ones.

## Who does what

- `page/network.js` → web role (`gluur-web/src/network.rs`) → role `net` (`gluur-net`). The web role has no rights to the network settings. It asks for the password of the owner before each change.
- The role `net` (user 8105) checks every field again. It runs `ip`, `udhcpc` and `wpa_supplicant` without a shell. It is no root: it has the rights NET_ADMIN, NET_RAW and NET_BIND_SERVICE, and so have the programs that it starts. Its filter for system calls is weaker than the others, because the programs of the system need many calls: it forbids a list instead of allowing one.
- `udhcpc` starts our own program for its events (`gluur bound` and so on), so nothing that a router sends reaches a shell. Bad addresses are dropped.
- The wireless password never leaves the role: the page only hears that there is one. It is in `<state>/net/settings` and `/run/gluur-net/radio.conf`, both readable only for the role. It is stored as it is, because WPA3 needs it; who can read the memory card can read it.

## What the image must do

Changing the network is off without `--network on`, so that Gluur never fights with another system over it (as on the cards that we test now). With it, nothing else may manage the connections, and the image needs:

- `ip`, `udhcpc` (both in busybox) and `wpa_supplicant` with the driver nl80211 or wext, and the kernel module and firmware of the radio loaded before the server starts;
- `/etc/resolv.conf` as a link to `/run/gluur-net/resolv.conf`;
- something that sets the network up when the server does not start at all. When the server only ends, the cable keeps its address, but a lease is not renewed and the radio disconnects.

The first connection with hardware behind it is the cable, the first with a radio is Wi-Fi. What the USB port to the computer makes is left out.

## Open questions about the devices

1. Which wireless chip do the models have, and which driver, module and firmware? Does it know nl80211?
2. Does the Ethernet port keep its hardware address over a restart, and where does it come from?
3. Are there models with more than one Ethernet port?

## Not possible yet

IPv6 with fixed addresses, VLANs, networks with a user name (802.1X), several known wireless networks, an own access point, and changing the host name.

## Tests

`crates/gluur-net` (trial, files, leases, the settings of `wpa_supplicant`), `crates/gluur/tests/network.rs`, `browser.rs`, and `tools/test-net.sh`: a virtual machine with the real programs, a router and a simulated radio.
