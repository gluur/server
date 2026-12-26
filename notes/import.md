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

- With this option the starting process makes the code and keeps it in `STATE/setup-code` (root, 600). The web role gets it over their link at each start, because it has to compare it, but cannot
  read the file. So the code stays the same until there is a user: the owner takes the card out to read it, and that is a restart. Without the option each start of the web role has a new code.
- The order: the web role says that it waits for this code; it is stored; then it appears in the file. When there is a user, also one from `import-config`, the web role says so and both files go. A
  power cut in between is made good at the next start, because the web role says it at each start. A user that is stored makes the code worthless in any case.
- It has 12 characters, about 59 bits, instead of 8 (40 bits). The limit on wrong tries is for each address and in memory only, so a restart or many addresses give more guesses. With 59 bits
  that does not matter: a thousand guesses per second for ten years have a chance of 1 to 2 million.
- The file goes at the end and at each start until the web role is ready. A server that is killed leaves it, with the right code. It still belongs in `/run`.
- When the file is gone, the image should remove the code from `result.txt`, so that nobody tries it.

## Tests

`crates/gluur/src/import_tests.rs`: a power cut before each single step and a second one at the start after it, 29 mistakes in the settings with the right line and without secrets, wrong
pairs of certificate and key, files as Windows makes them, damaged folders, a partition that can only be read, and that every setting in the example works.

`tools/test-import.sh`: as root in a virtual machine with the program for the card and a real FAT partition. Owners and modes of the files, the server with the imported settings, a forgotten
password, a partition that can only be read, a full partition, a full disk in the device and a damaged partition.

Not tested: a real power cut with a real card, and the image.
