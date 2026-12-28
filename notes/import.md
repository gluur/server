# First settings from the card

A small FAT partition can hold files for the first settings: administrator, SSH, certificate, network and Wi-Fi. The image makes the partition and runs
`gluur import-config` at each start, before the server. The format for the owner is in `gluur.toml.example`.

It is also the way back when all administrators lost access: `[admin]` makes that user an enabled administrator with a new password and without passkeys, codes and tokens for programs. Other users stay.

That user also becomes the first administrator, whose password `root` has, see `ssh.md`. With `password`, the import writes the hash for root. With `password_hash` it cannot make one, so root is
locked until that user logs in once. `--root-password off` leaves root alone, for systems with their own users.

## How it works

1. Everything is read and checked. After any mistake nothing is changed. `result.txt` names the file, the line and what is wrong, and never what is in the file: the messages of the TOML
   parser can contain a password, so they are not used.
2. All new files are written under other names. Only when all of them are safe do they get their real names. So a full disk changes nothing either.
3. `result.txt` is written. Then `STATE/imported` gets the SHA-256 of each file of the owner. From now on these files count as imported.
4. The owner's files are renamed, overwritten with zeros and removed. Then `STATE/imported` is removed too.

A power cut before step 3 means that the next start does everything again, with the same result. After step 3 the next start only removes the files. If they cannot be removed, for example
because the card is worn out, `STATE/imported` stays. Without it, an old password would come back at each start.

The same file once more is a new wish when the first one was removed: the owner may have forgotten the password again.

## Other choices

- What the system does itself (SSH, host name, keys) is in a folder that survives a restart. In `/run` a power cut could lose it.
- The country for the radio is a file of its own, `net/country`. The version before does not know it, and must still be able to read the network settings after an update that failed.
- A password hash must have the cost of our own. Another one would take another time to check, which would tell a stranger that the user exists.
- `[ssh] enabled = true` needs a way to log in: a key, now or from before, or a password of root. That is `[admin]` with `password`, or one from before if there is no `[admin]`.
- Keys for SSH follow the same rules as in the page, see `ssh.md`. They may have no options, because these can start programs.

## Without `[admin]`

The first visitor of the page makes the administrator, unless the settings on the card had a mistake; see below. There is no code for that. So until then everybody who can reach the device can take it over. A
person who did not want that uses `[admin]`. Who comes too late sees that somebody else was faster, the log has the address of the first one, and `[admin]` is also the way back.

## When the settings do not work and there is no user

Whoever fills in `[admin]` wants that nobody else becomes the administrator. So a mistake must not open the page to the first visitor. The import then writes
`STATE/web/setup-closed`, and without a user the web role refuses the setup and says that the file on the card must be corrected or removed. It never says what is in the file. The mark counts
only while there is no user, and it is not written when there is one.

| On the card | The setup without a user |
|---|---|
| gluur.toml with any mistake, or it cannot be read | closed |
| no gluur.toml, but one with a wrong name, see below | closed |
| gluur.toml with a good `[admin]`, but another file is wrong or the device cannot store it | closed |
| no gluur.toml, only another file is wrong | open |
| gluur.toml without `[admin]` and without mistakes, or all is commented out | open |
| a folder that cannot be read, or `import-config --unreadable --state STATE` | closed |
| no folder with this name | as it was |

A mistake in any part closes it, because the mistake can be in the word `[admin]` itself. The next start with a good file or without one opens it again.

An empty folder means that the file is gone. So the image must never run the import on the empty mount point when the partition could not be mounted: that would open the setup. It uses
`--unreadable` instead, or leaves the import out, and then all stays as it was.

**Without the import** the setup is closed too when `auth.toml` is there but cannot be read or understood, or when there is no user and the folder of `--versions` cannot be used. Then the
storage for the data is probably missing, and nobody can say that the device is new. The page says "The settings of this device cannot be read". The server does not touch the file, and the password of `root` stays as it is, so that somebody can repair it over SSH. It cannot
notice an empty folder that somebody mounted or left in place of that storage. So an image that does this must run `import-config --unreadable --state STATE` in that folder first.
When the power goes during the first setup, the file is not there or it is whole, and without it the device is still new.

The mark is written before `result.txt`, and removed only after everything was stored. It must be on the disk before the server starts, so the image waits for the import.

## A wrong name

Windows hides the end of a name, so `gluur.toml.txt` looks right to its owner. Without a `gluur.toml`, a file that was clearly meant as one counts as a mistake and closes the setup, whatever
is in it: `gluur` with any of the usual ends of settings and texts behind it, once or more, in any capitals. The example does not count, and neither do hidden files,
folders and copies such as `gluur.toml.bak`. `gluur.toml.example.txt` counts only when something is filled in.

With a `gluur.toml` only that one counts, and `result.txt` names the other one. After the import `gluur.toml` is gone. If there is still no user at the next start, the other file is alone and
closes the setup, so `result.txt` asks to remove it.

## Tests

`crates/gluur/src/import_tests.rs`: a power cut before each single step and a second one at the start after it, 28 mistakes in the settings with the right line and without secrets, wrong
pairs of certificate and key, files as Windows makes them, damaged folders, a partition that can only be read, and that every setting in the example works. The table above, and that no power cut opens a closed setup.

`tools/test-import.sh`: as root in a virtual machine with the program for the card and a real FAT partition. Owners and modes of the files, the server with the imported settings, a forgotten
password, a partition that can only be read, a full partition, a full disk in the device and a damaged partition.

Not tested: a real power cut with a real card, and the image.
