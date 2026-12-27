# Updates of the whole system

Date: 2026-12-27. **Everything here ran in the simulation only.** No board has the two systems yet: `board-sim` is the only one that implements `TwoSystems`. Other boards offer
updates of the server alone, as before.

The card has two complete systems, A and B. An update overwrites the one that does not run. The device starts it once, on trial. It stays when somebody logs in and the page
connects within 10 minutes. If not, the device restarts into the one before. For updates of the server alone, see `milestone-6.md`.

## The file

The form did not change, and updates of the server look exactly as before. An update of a system has one more line in the signed list, `system = "1.3.0"`, and then it has exactly
two files: `kernel` and `system`. `version` is still the version of the server, which is inside of that system. A program from before this change refuses such a file.

- **System and server have versions of their own**, because the image and the server have tags of their own.
- There is no file with a system and a separate server. The server is part of the system, so it would be there twice.
- A system must be newer than the one that runs, and its server not older than the server that runs. So a new system never brings back an old hole.
- A server has at most 64 MB, a system 512 MB.

```bash
gluur-sign prepare --system 1.3.0 1.2.0 nanokvm-cube update.tosign KERNEL_FILE SYSTEM_FILE
```

## Writing

1. The role `update` reads the list and checks the signature, the board and the versions. Nothing was opened before that.
2. It tells the starting process the two sizes. That one looks whether this system may be overwritten now, and whether both parts fit. Only then it opens the two places and hands
   them over. The role cannot open anything outside of its folder itself.
3. Each part goes straight from the network to its place. Every 4 MB are stored before the next ones come, so the memory does not fill. The first 4 KB of the kernel are held back:
   there are zeros in their place.
4. The role drops what the memory still has of the parts, reads them from the card, and compares the SHA-256.
5. Only then it writes the beginning of the kernel. **So a system that was not checked cannot start**, whatever the mark says.
6. The server ends. When none of its processes is left that could still write to that system, the launcher marks it for one start, and the device restarts.

From step 2 on, the other system does not count as whole, so nobody can go back to it. That is written down before the first byte.

## The mark and the notes

The mark is for the boot loader: which system is **kept**, and whether the other one starts **once**. The boot loader clears `once` before it starts the other one. So the way back
needs nothing from the new system. If it cannot clear `once`, it must start the kept one.

The mark needs two copies, each with a number and a checksum, and only the older one is replaced. Then a power cut never leaves none. That matters most when B is kept: without a mark,
the boot loader takes A, and that is the new one then. If that happens all the same, the server sees from its notes that this is a trial, and marks B again.

`systems.toml`, beside the versions, is only for us: which of the two are whole, which one is on trial and since when, and what went wrong. When it is lost, the mark counts.
The time of a trial is the one since the start of the device, so neither the clock nor a restart of the server makes it longer.

| What happens | Then |
|---|---|
| Power cut while an update is written | the system that runs was not touched |
| Power cut before or while the mark is written | the old system starts |
| The new kernel or system does not start | the old one starts |
| The new server ends, or nobody uses it in time | the device restarts into the old one |
| Power cut during the trial | the old one starts |
| Both copies of the mark are damaged | A starts. The page says so, the mark is put right, and the owner can go to B again. If A is the new one, it is on trial |
| It cannot be stored that somebody used the new system | it is tried again every minute. If the device restarts before, the old one starts, and the page says why |
| The new system has another version than its update said | the device restarts into the old one |
| Going back | the system before is on trial too. If it does not work any more, this one comes back |

A test cuts the power at each step that stores something, with one or both copies of the mark damaged, and checks each time that a whole system runs and that the next update works.

## Both trials together

Each system has its own folder of versions, `a` and `b`. A new system begins with the server inside of it. The one before keeps exactly the server that it had. So a server that was
installed for one system never runs on another one.

- While a system is on trial, no other system can be installed. A server can: it has its own trial, and the visit of one person confirms both.
- An installed server that is not newer than the one in the system does not count any more.
- The file with the ended keys is the same for both systems.

**What a web role can do that was taken over:** it has no password and no key, but it can say that somebody used a new system, or ask to go back to the one before. It cannot install
anything without a signature. It cannot go back while an update is written, because the starting process refuses that.

**A rule for later versions:** after going back, an older server reads the settings. So a version must leave everything in the state folder so that the versions of the system before
can still read it. That can be several versions, not only one.

## The page

It reads the start of the chosen file only to explain what will happen: which version, and whether the server or the whole device restarts. It shows how much was sent, and then that
the device checks. When something did not stay, the settings open once by themselves and say why.

## Looking for updates

There are two ways, and neither installs anything.

- **The button.** The browser reads `https://gluur.github.io/updates.json`. The page says that GitHub sees the address of the browser. The content security policy allows this one
  address and no other.
- **Once a day, by the device.** It is off at first, and somebody with the right `updates` turns it on for the whole device. Then the device reads the same list, also when no page is
  open. While it is off, the server opens no connection to the internet at all. (Other programs of the system, such as one that sets the clock, are not part of this.)

### The role `look`

The web role cannot make connections, and that stays so. It only knows when it is time, and asks the starting process. That one starts a role of its own, with the user 8107. It lives for
at most 60 seconds, and ends at once when somebody turns this off.

1. Before it gives up its rights, it reads `/etc/resolv.conf`. After that it has an empty root folder, no device, and no secret.
2. It asks the resolver for `gluur.github.io` and connects to port 443. Addresses of the own network do not count.
3. **Then a second filter takes away all calls that open or connect a socket**, from all its threads. Only after that it reads anything from the site: the certificate, the answer and the list.
4. TLS 1.3 with the certificates that browsers trust (`webpki-roots`), compiled in. The answer must be `200` with a length of at most 64 KB. It follows no other address.
5. It sends the web role at most one system and one server with their versions, and ends.

The request is always this, without a version, a number or the name of a program:

```text
GET /updates.json HTTP/1.1
Host: gluur.github.io
Connection: close
```

GitHub sees the internet address of the network, and the resolver sees the name. Both learn that there is probably a Gluur device.

The first look comes a few seconds after it was turned on, then every 20 to 28 hours. After a problem it tries again after 1 to 4 hours and writes one line in the log. The page says when
the list was last read. The time also counts across restarts, so a device that restarts often does not ask each time.

The filter of the kernel cannot look at addresses. So until step 3 only our own code limits where the role connects to. A firewall in the system image can do that by user: 8107 only to
UDP 53 and TCP 443. The other roles never open a TCP connection. The web role sends video to viewers over UDP, so that must stay.

**The size:** the program for the NanoKVM boards grew from 7.66 to 8.03 MB, about 0.37 MB or 5 %. That is the client side of TLS, 112 root certificates, the reading of the list, and
the fixes of the same day. Only `webpki-roots` is new. TLS itself was already there for the page. The list of certificates only changes with an update of the server, so one that is
years old may not be able to look any more. Then the file still works.

The form of the list:

```json
{
  "format": 1,
  "releases": [
    { "kind": "system", "version": "1.3.0", "server": "1.2.0", "boards": ["nanokvm-cube"] },
    { "kind": "server", "version": "1.2.1", "boards": ["nanokvm-cube", "nanokvm-pcie"] }
  ]
}
```

- At most 64 KB and 200 releases. More fields are allowed and ignored.
- Nobody signs it, so the page and the device take only versions from it. Links in it are ignored: the page links to `https://gluur.github.io/updates/#1.3.0`, so that page needs a part for each version.
- Only somebody with a version like `1.3.0-dev.1` sees others of that kind.
- Whoever controls the site can hide a new version or show one that does not exist. They cannot install anything, because the signature is checked by the device.

The list does not exist yet. Until then the page says that it cannot be read.

## What a real board needs

- From the boot loader, for this start: which system runs, and whether it is a trial.
- A file in the system with its version.
- The mark in two copies with a number and a checksum, for us and for the boot loader.
- The places of both systems and of both kernels, which cannot be opened while they are in use.
- A way to restart in order, and one that also works when that hangs. `restart` should not return before.
- **Something outside of the server that restarts the device when a system on trial never starts its server.** Otherwise nothing ends that trial, except pulling the plug.
- For the role `look`: the user 8107, a readable `/etc/resolv.conf`, and the right time.

**Not tested:** the real site and the real list; any real card, boot loader or restart; the time that an update needs on a card; a card that lies about what it has stored.
