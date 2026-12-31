# The settings in the page

A window over the picture, with a menu on the left and one page for each part:

| Page | Address | What is in it | Who sees it |
|---|---|---|---|
| Video | `#settings/video` | sharp, smooth or slow network | `settings` |
| Your account | `#settings/account` | password, passkeys, two-factor authentication, your logins | everybody |
| Users | `#settings/users` | users and their permissions | `users` |
| AI agents | `#settings/agents` | the switch, tokens for programs | everybody; only `settings` turns it on |
| Network | `#settings/network` | cable and Wi-Fi | `settings` |
| Time | `#settings/time` | the clock of the device, and the time servers | `settings` |
| Device | `#settings/device` | name, speed of the USB port, USB drive, screen on the device, keeping the screen of the computer on, SSH and its keys, certificate, factory reset | `settings`; the name, the USB drive, SSH, another certificate and the factory reset only administrators |
| Updates | `#settings/updates` | version, installing, looking for updates, going back | `updates` |

"Log out" is below the menu.

- A page is in the menu when at least one of its parts is there for this user on this device. Nothing keeps a second list of that: `page/settings.js` looks at the parts.
- The menu has normal links. So the way back in the browser works, and so do keys and screen readers. The current page has `aria-current`.
- Below 44 rem the menu is a list of its own, and each page has a button "All settings".
- After closing, the address is empty again and the keys go to the computer.

## News of an update

The device or the browser finds a new version as in [system-updates.md](system-updates.md). Then people with the permission `updates` see:

- a yellow dot at "Settings" and at "Updates", until the version runs;
- one line between the bar and the picture: "Version X is available.", "See what is new" and "Later". It covers nothing and does not take the focus, so what somebody types still goes to the computer.

"Later" hides the line for this version, for this user in this browser. It is kept in the browser and not on the device. The next version brings the line back.

The setup asks whether the device should look for updates every day. No answer is chosen in advance, and it does not go on without one. A device that was set up before is not
asked. There the page Updates says that the daily look is off. A program that sets up the device without an answer gets "no".

## Tests

`crates/gluur/tests/browser.rs`: the menu with mouse, keys and a small screen, the dots and the line, "Later", the question of the setup, and every function in its new place.

## The certificate

How it is made, and what happens to an older one: [HTTPS: certificate and key exchange](tls.md). One from an ACME server: [acme.md](acme.md).

The page shows the common name, the names and addresses that browsers compare with the address bar, the days when it is valid, and the SHA-256 fingerprint. The names matter: browsers
ignore the common name, and many newer certificates have none. The page warns in the last 21 days, and says when a certificate is not valid yet or no longer. For that it uses the clock of
the browser, because the browser decides.

`x509-cert` reads it, which was in the program already for WebRTC. What it finds is only shown. If it cannot read a certificate that works, the page shows the fingerprint alone.
