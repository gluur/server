# Updates of the whole system

**On devices, until 2026-12-29:** updates of the system started and stayed on a NanoKVM, also one that the button got from GitHub (0.1.0-rc.4 to rc.5). The watchdog restarted a
system that hung. Not tried there: a new system that fails and goes back, and an update of the server alone.

`board-sim` and `board-sg2002` implement `TwoSystems`. Other boards, and cards with another layout, offer updates of the server alone, as before.

The card has two complete systems, A and B. An update overwrites the one that does not run. The device starts it once. When its server has started cleanly,
it stays, and nobody has to log in. If not, the device restarts into the one before. For updates of the server alone, see [milestone-6.md](milestone-6.md).

## When it stays

**A clean start:** the server has read its settings and users, its HTTPS port is open, and it begins to serve the page. The web role says so at that moment (`Updates::started`), and the launcher stores
that this version or system stays. The same counts for a system and for a server alone. Normally that is some seconds after the start of the server.

- Until that is stored, a factory reset and opening the card as a USB drive are refused, because a restart would bring the one before. The launcher does not say when it has stored it, and an
  older one never will. So the starting process looks at the card once a second and then tells the web role, which has no right to look itself.
- Nothing else counts: no login, no network, no picture, no computer. A device without a network cable keeps its update too.
- It goes back when the server ends during its start, when it is not ready within 3 minutes (`--trial-time`), or when the kernel or the system does not start. The guard outside of the
  server restarts the device after about 15 minutes, as the last resort.
- A new version that finds no administrator, or cannot read the file with them, has not started cleanly. An update always comes from an administrator who is logged in, so that file was
  there. **So do the first setup before an update by hand that starts the new system as a trial,** for example over SSH. Without an administrator the device goes back after 3 minutes, and
  during that time there is no page and no setup. A new card or a new package has nothing on trial, and there the first setup comes as usual.
- What this rule does not see: a fault that comes later, or a new kernel without a driver for the network. Then a person has to go back.
- The version that is new decides, and tells the launcher. The launcher in the system image can be older, and understands the same word. So this counts for a server alone too.

Until 2026-12-28 somebody had to log in within 10 minutes. **Going back to a system from before that still has the old rule**, because the server in that system decides.

## The file

The form did not change, and updates of the server look exactly as before. An update of a system has one more line in the signed list, `system = "1.3.0"`, and then it has exactly
two files: `kernel` and `system`. `version` is still the version of the server, which is inside of that system. A program from before this change refuses such a file.

- The signed list names the boards. A device takes nothing that does not name its own. A system for the NanoKVM Lite names only `nanokvm-lite`, and the one for the Cube and the PCIe card only
  those two. An update of the server alone can name all three: `nanokvm-cube,nanokvm-pcie,nanokvm-lite`.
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
3. Each part goes straight from the network to its place. Every 4 MB are stored before the next ones come, so the memory does not fill.
   Before all that, zeros are stored in place of the first 4 KB of the old kernel, and those of the new one are held back.
4. The role reads the parts from the card itself, past the memory of the kernel (`O_DIRECT`, `crates/gluur-core/src/stored.rs`), and compares the SHA-256. If a device cannot be read that way, the update fails.
5. Only then it writes the beginning of the kernel, and checks it again. If that is wrong, there are zeros again. **So a system that was not checked cannot start**, whatever the mark says.
6. The server ends. When none of its processes is left that could still write to that system, the launcher marks it for one start, and the device restarts.

From step 2 on, the other system does not count as whole, so nobody can go back to it. That is written down before the first byte.

## The mark and the notes

The mark is for the boot loader: which system is **kept**, and whether the other one starts **once**. The boot loader clears `once` before it starts the other one. So the way back
needs nothing from the new system. If it cannot clear `once`, it must start the kept one.

The mark needs two copies, each with a number and a checksum, and only the older one is replaced. Then a power cut never leaves none. That matters most when B is kept: without a mark,
the boot loader takes A, and that is the new one then. If that happens all the same, the server sees from its notes that this is a trial, and marks B again.

### When nobody chose the system that runs

If the kernel of the kept system cannot be loaded, the boot loader starts the other one and does not change the mark. Then:

- The page says it. Nothing is stored about which system starts, so the kept one runs again if it was only a bad moment.
- No system can be installed, so neither of the two is overwritten.
- When somebody logs in and the page connects, the system that runs becomes the kept one. From then on an update can overwrite the broken one.
- If nobody does, nothing happens. There is no time limit and no restart, because there is nothing better to start.

### When the trial comes later

If the boot loader cannot store that the trial is over, it starts the kept system, and tries again at the next start. The page says that the new system is installed and waits. Until then
no other one can be installed.

### The form

`gluur-core/src/mark.rs` has it, for the simulation and for the SG2002. Each copy has 512 bytes: a CRC-32 (as in zlib, the lowest byte first) of the rest, then `gluur_mark=1`,
`gluur_n=0x1c`, `gluur_keep=a` and `gluur_once=no`, each with a zero byte at its end, and zeros. The higher number counts, and with the same number the first copy.

A new mark gets the next number. From 0xffff0000 on, the numbers begin again: first 1 in the copy that does not count, and then 2 in the other one. After each step the old or the new
mark counts. The limit is far below the largest number, so that the boot loader always finds a next one. Nobody will see that in practice.

`systems.toml`, beside the versions, is only for us: which of the two are whole, which one is on trial and since when, and what went wrong. When it is lost, the mark counts.
The time of a trial is the one since the start of the device, so neither the clock nor a restart of the server makes it longer.

| What happens | Then |
|---|---|
| Power cut while an update is written | the system that runs was not touched |
| Power cut before or while the mark is written | the old system starts |
| The new kernel or system does not start | the old one starts |
| The new server ends during its start, or is not ready in time | the device restarts into the old one |
| Power cut before the new server is ready | the old one starts |
| Power cut after that | the new one starts |
| Both copies of the mark are damaged | A starts. The page says so, the mark is put right, and the owner can go to B again. If A is the new one, it is on trial |
| It cannot be stored that the new system works | it is tried again every minute. If the device restarts before, the old one starts, and the page says why |
| The new system has another version than its update said | the device restarts into the old one |
| The kernel of the kept system cannot be loaded | the other one runs and stays when somebody uses it, see above |
| The boot loader cannot store that the trial is over | the kept one starts, and the new one at a later start |
| The new system is wrong, but the card does not store that | it runs on, and that is tried again every minute. It does not stay, also when it works |
| Going back | the system before is on trial too. If it does not work any more, this one comes back |

A test cuts the power at each step that stores something, with one or both copies of the mark damaged, and checks each time that a whole system runs and that the next update works.

## Both trials together

Each system has its own folder of versions, `a` and `b`. A new system begins with the server inside of it. The one before keeps exactly the server that it had. So a server that was
installed for one system never runs on another one.

- While a system is on trial, no other system can be installed. A server can: it has its own trial, and one clean start confirms both.
- An installed server that is not newer than the one in the system does not count any more.
- The file with the ended keys is the same for both systems.

**What a web role can do that was taken over:** it has no password and no key, but it can say that somebody used a new system, or ask to go back to the one before. It cannot install
anything without a signature. It cannot go back while an update is written, because the starting process refuses that.

**A rule for later versions:** after going back, an older server reads the settings. So a version must leave everything in the state folder so that the versions of the system before
can still read it. That can be several versions, not only one.

## The page

It reads the start of the chosen file only to explain what will happen: which version, and whether the server or the whole device restarts. It shows how much was sent, and then that
the device checks. When something did not stay, the settings open once by themselves and say why. How people hear of a new version is in [settings-page.md](settings-page.md).

## Looking for updates

There are two ways, and neither installs anything. What the button for a new version does comes after this, in [One button](#one-button).

- **The button.** The browser reads `https://gluur.github.io/updates.json`. The page says that GitHub sees the address of the browser. The content security policy allows this one
  address and no other.
- **Once a day, by the device.** The setup asks for it, and otherwise it is off. Somebody with the right `updates` turns it on or off for the whole device. Then the device reads the same list, also when no page is
  open. While it is off, the server connects to the internet only when somebody installs a new version with the button. (Other programs of the system, such as one that sets the clock, are not part of this.)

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

A release can also have `"file": { "name": "gluur-nanokvm-1.3.0.update", "size": 28004676, "sha256": "..." }`. Without it the button says that the list does not say where the file is.

## One button

When there is a newer version, the page has one button, for example "Install 1.3.0". After that the device does everything itself: it gets the file from GitHub, checks it, stores it and
restarts. The person chooses no file and types no password. `POST /api/update/fetch` starts it, and `GET /api/update/fetch` says how far it is.

**Why no password:** this way only takes a version that is newer than the one that runs, that is in the public list, and that has our signature. The permission `updates` and the usual
check against requests from other sites are enough for that. A file, and going back, still need the password.

**What somebody could do with a login that was stolen:** install the newest version of Gluur, and with it cause one restart. Not an older version, and nothing that is not ours.

### Three processes

Each one has the user 8107 and the same filters as the daily look. It opens one connection, loses the right to open another one, and only then reads what the site says. So no answer
can lead the process that reads it to another place.

| Step | Where | What it gives to the starting process |
|---|---|---|
| 1 | `https://gluur.github.io/updates.json` | name, size and SHA-256 of the file. The version must be in the list, for this board, and newer |
| 2 | `https://github.com/gluur/gluur/releases/download/vVERSION/NAME` | the address in the answer |
| 3 | that address | nothing |

- The web role only says which version. The path in step 2 is made from that version and the name in the list. Both have only letters, digits and `.`, `_`, `-`; the version also has no `+`.
- The address from step 2 must begin with `https://`, one name directly below `.githubusercontent.com`, and `/`. No port, no user, no other site. It is followed once.
- Addresses of the own network do not count, in all three steps.
- The starting process checks what each step found before it starts the next one.
- The requests have no version of the device, no number, and no name of a program. GitHub sees which file is taken, and so the version that the device gets.
- At most 8 tries in 15 minutes, so that a web role that was taken over cannot make the device ask again and again.
- There is no post-quantum key exchange here. Nothing in these connections is secret: everybody can get the same files. What is installed depends on the signature.

### The file

It goes from step 3 through the web role to the role `update`, piece by piece. No process keeps more than 64 KB of it, and when the card is slow, GitHub has to wait. Step 3 runs behind the
other processes (`nice` 10), so the picture goes first.

1. The length that GitHub says must be the size in the list.
2. The web role holds the last piece back until the SHA-256 of the whole file is that of the list. Without the last piece nothing is installed.
3. The role `update` checks the signature, the board, the version and each part, as with a file from the browser. It also refuses a version other than the one that the person chose. So
   nobody can put an older file with a good signature under a new name.

### When something goes wrong

The page says what it was, and the button becomes "Try again". The words of the API:

| Word | What happened |
|---|---|
| `network`, `name` | no way to the internet; the name is not known or leads into the own network |
| `clock` | the certificate does not count at the time that the device has |
| `site` | another certificate, or an answer that we do not accept, such as an address at another site |
| `gone`, `unlisted`, `no-file` | GitHub does not have the file; the list does not have this version; the list has no file for it |
| `size`, `sum`, `other-version` | the file is not the one of the list |
| `cut` | the connection ended too early, or nothing came for 30 seconds |
| `stopped` | the session of the person ended, for example because of a log out |
| `restart` | the server or the device was started again in between |
| `stays` | the update is stored, but nothing restarted within 4 minutes |
| `busy`, `wait` | another update is going on; too many tries |
| others | as with a file: `signature`, `board`, `old`, `damaged`, `no-room`, `too-large`, `trial`, `storage`, `written` |

- It goes on when the page is closed. Everybody with the permission sees how far it is, and a second click on the same version changes nothing.
- From the moment that the first part is written, the system before is gone. If it stops then, nobody can go back to that one, and the system that runs is not touched.

## On the SG2002

`board-sg2002/src/systems.rs`. The boot loader says in `/proc/cmdline` what runs: `gluur.system=a` or `b`, and `gluur.start=kept`, `trial` or `other`. Without `gluur.system` it is an older
image, and only the server can be updated. If the words are there but not clear, there are no updates at all.

| Part | Partition | First sector | Sectors |
|---|---|---|---|
| Mark, first and second copy | none | 0x18000 and 0x18400 | 1 each |
| Kernel of A and of B | 5 and 6 | 0x99000 and 0xa1000 | 0x8000 |
| System A and B | 2 and 7 | 0x18800 and 0xa9000 | 0x80000 |

- At the start and before each write, the number, start and size of these partitions are compared with this table. None of them may overlap another partition, and the mark must be outside of all.
  If anything differs, only the server can be updated, and the log says why.
- Each opened file must be the device that the kernel names for that partition.
- The system that runs is never opened for writing. The other one is opened with `O_EXCL`, which fails while it is mounted. Its kernel is opened only after that.
- The mark is always read from the card itself, in the same way, also after it is written. Until rc.1 this used `fadvise`, which the kernel of the NanoKVM does not have (`CONFIG_ADVISE_SYSCALLS`), so no update of the system was possible there. The tests in virtual machines now run without the calls that this kernel lacks (`gluur-peep old-kernel`).

| Option | Normally | What it is |
|---|---|---|
| `--card` | `/dev/mmcblk0` | the card |
| `--system-version` | `/etc/gluur-system-version` | one line with the version of the system, such as `1.3.0`, the same as in its update |
| `--system-stays` | `/run/gluur-system-stays` | the server makes this file when a system on trial stays |
| `--restart-with` | `/sbin/reboot` | a program without arguments that restarts the device in order, and by force if that takes too long |

**The guard** outside of the server is needed only when `gluur.start=trial`. If the file of `--system-stays` is not there about 15 minutes after the start, it restarts the device, by
force if needed. The folder must be empty after each start, as `/run` is. With `kept` and `other` the guard must do nothing, or the device would restart again and again.

**The restart:** the server waits up to 3 minutes for it. If the device still runs then, or the program ends with an error, the server ends with an error, and the system must start it again.

## What a real board needs

- From the boot loader, for this start: which system runs, and whether it is kept, a trial, or only there because the kept one cannot be loaded.
- A file in the system with its version.
- The mark in two copies with a number and a checksum, for us and for the boot loader.
- The places of both systems and of both kernels, which cannot be opened while they are in use.
- A way to restart in order, and one that also works when that hangs. `restart` should not return before.
- **Something outside of the server that restarts the device when a system on trial never starts its server.** Otherwise nothing ends that trial, except pulling the plug.
- For the role `look`: the user 8107, a readable `/etc/resolv.conf`, and the right time.

`tools/test-systems.sh` tests the part for the SG2002 with the program and the chip of the card, on an SD card that QEMU simulates. The driver, the partitions and the mounts are those of
Linux. The boot loader is `tools/card.py`, written from the description of the mark alone.

**One button, tested:** with a simulated GitHub, each kind of failure in the table of "One button" that a site can cause, a browser that loads the page again in the middle, two people, a log out, and an end of
the power. In a VM with two systems, four of these failures and then an update up to the trial. In another VM, on 2026-12-28, the public file of 0.1.0-rc.3 from the real GitHub:
the 28 MB took 15 seconds with the checks and the writing, and what was written is what the file has. `tools/test-systems.sh github VERSION` does that again.

**Not tested:** the daily look at the real site; on a device, a new system that fails; a card that lies about what it has stored.
