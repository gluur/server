# First settings from the card

A small FAT partition can hold files for the first settings: administrator, SSH, certificate, network and Wi-Fi. The image makes the partition and runs
`gluur import-config` at each start, before the server. The format for the owner is in `gluur.toml.example`.

It is also the way back when all administrators lost access: `[admin]` makes that user an enabled administrator with a new password and without passkeys. Other users stay.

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
- Keys for SSH may have no options, because these can start programs.

## The setup code

Without `[admin]` the first user is made in the browser with the setup code, and that was only in the system log. With `--setup-code-file <file>` the starting process (root) also writes it to
that file, mode 600, in one step. The image copies it into `result.txt` on the FAT partition, so only who holds the card, or is root on the device, can read it.

- Each start of the server and of the web role makes a new code and replaces the file, so the image has to watch the file and not only copy it once.
- After the setup the file goes away, and an old one goes at each start. The code in `result.txt` is worthless then, but the image should remove it so that nobody tries it.
- A server that is killed leaves the file. So it belongs in `/run`.
- The code is 8 characters, and wrong ones are slowed down like wrong passwords.

## Tests

`crates/gluur/src/import_tests.rs`: a power cut before each single step and a second one at the start after it, 29 mistakes in the settings with the right line and without secrets, wrong
pairs of certificate and key, files as Windows makes them, damaged folders, a partition that can only be read, and that every setting in the example works.

`tools/test-import.sh`: as root in a virtual machine with the program for the card and a real FAT partition. Owners and modes of the files, the server with the imported settings, a forgotten
password, a partition that can only be read, a full partition, a full disk in the device and a damaged partition.

Not tested: a real power cut with a real card, and the image.
