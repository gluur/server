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
3. Each part goes straight from the network to its place. Every 4 MB are stored before the next ones come, so the memory does not fill.
4. The role drops what the memory still has of the parts, reads them from the card, and compares the SHA-256.
5. Only then the starting process tells the launcher to try that system.

From step 2 on, the other system does not count as whole, so nobody can go back to it. That is written down before the first byte.

## The mark and the notes

The mark is for the boot loader: which system is **kept**, and whether the other one starts **once**. The boot loader clears `once` before it starts the other one. So the way back
needs nothing from the new system.

`systems.toml`, beside the versions, is only for us: which of the two are whole, which one is on trial and since when, and what went wrong. When it is lost, the mark counts.
The time of a trial is the one since the start of the device, so neither the clock nor a restart of the server makes it longer.

| What happens | Then |
|---|---|
| Power cut while an update is written | the system that runs was not touched |
| Power cut before or while the mark is written | the old system starts. With a damaged mark that is A |
| The new kernel or system does not start | the old one starts |
| The new server ends, or nobody uses it in time | the device restarts into the old one |
| Power cut during the trial | the old one starts |
| The mark is damaged later | A starts. The page says so, the mark is put right, and the owner can go to B again |
| Going back | the system before is on trial too. If it does not work any more, this one comes back |

A test cuts the power at each step that stores something, with and without a damaged mark, and checks each time that a whole system runs and that the next update works.

## Both trials together

Each system has its own folder of versions, `a` and `b`. A new system begins with the server inside of it. The one before keeps exactly the server that it had. So a server that was
installed for one system never runs on another one.

- While a system is on trial, no other system can be installed. A server can: it has its own trial, and the visit of one person confirms both.
- An installed server that is not newer than the one in the system does not count any more.
- The file with the ended keys is the same for both systems.

**A rule for later versions:** after going back, an older server reads the settings. So a version must leave everything in the state folder so that the versions of the system before
can still read it. That can be several versions, not only one.

## The page

It reads the start of the chosen file only to explain what will happen: which version, and whether the server or the whole device restarts. It shows how much was sent, and then that
the device checks. When something did not stay, the settings open once by themselves and say why.

## Looking for updates

**The device makes no connection.** The browser reads `https://gluur.github.io/updates.json`, when somebody presses the button. A setting does it once a day while the page is open.
It is off at first, counts for one browser, and says that GitHub sees the address of the browser. The content security policy allows this one address and no other.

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
- Nobody signs it, so the page takes only versions from it. Links in it are ignored: the page links to `https://gluur.github.io/updates/#1.3.0`, so that page needs a part for each version.
- Only somebody with a version like `1.3.0-dev.1` sees others of that kind.
- Whoever controls the site can hide a new version or show one that does not exist. They cannot install anything, because the signature is checked by the device.

The list does not exist yet. Until then the page says that it cannot be read.

## What a real board needs

- From the boot loader, for this start: which system runs, and whether it is a trial.
- A file in the system with its version.
- The mark in a form that is replaced in one step and has a checksum.
- The places of both systems and of both kernels, which cannot be opened while they are in use.
- A way to restart in order, and one that also works when that hangs. `restart` should not return before.
- **Something outside of the server that restarts the device when a system on trial never starts its server.** Otherwise nothing ends that trial, except pulling the plug.

**Not tested:** any real card, boot loader or restart; the time that an update needs on a card; a card that lies about what it has stored.
