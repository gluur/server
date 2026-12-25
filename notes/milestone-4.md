# Milestone 4: virtual media, in the simulation

Date: 2026-12-25. Everything here was tested with the simulated board only. There is no code yet that shows a disk to a real computer:
`board-sg2002` has no drive, and the page then has no "Disk" button.

**Changed since then:** a role of its own has the drive, and it keeps its image when that role starts again. An `.iso` can also be a disk. See
[host-control.md](host-control.md).

## How it works

- A person uploads an `.iso` (a CD) or `.img` file (a USB disk) in the browser. The computer can only read it.
- The page with control inserts and ejects. Uploading and deleting need the permission `images`, see `users.md`.
- The web role keeps the images in `<state>/web/images`. It gives the input role an **open file, never a path**, so neither the input role nor
  a driver that works for it can be made to read another file, such as the password.
- The input role takes only an ordinary file that is not empty and was opened for reading only.
- An inserted image stays when its page closes or the web role starts again, because the computer may be in the middle of an installation. When
  the input role starts again, the drive is empty.
- An inserted image cannot be deleted.

## Uploads

- The page sends parts of 4 MB; the device takes at most 8 MB in one request. The login is checked for each part, and a part ends when its
  login does.
- After a lost connection the page tries again every 3 s and goes on where it was. After a reload, choose the same file again: name, size and
  time of the last change must be the same.
- The device writes to the disk for sure after every 8 MB. After a power cut an upload goes on from there, and what may be damaged is cut off.
- An image gets its real name only when it is complete. A checksum is not compared; TLS protects the way.
- One upload at a time, at most 100 images, and 64 MB of the disk stays free.
- Names have only letters without accents, digits, spaces and `. _ - + ( )`.

Memory: a request keeps at most 256 kB and what one read brings. Files are written on another thread, so that the video does not wait.

## Tests

- 7 tests of the whole program in `crates/gluur/tests/media.rs`: complete way, broken connection, login that ends in the middle, no login, foreign
  page, bad names and sizes, pages without control, killed web and input roles.
- 3 tests of the folder with leftovers of a power cut (made by hand; no real power was cut), 3 of the messages with 20 000 random ones.
- 1 test in the browser.
- `gluur-watch <address> <code> drive` does the complete way from another computer and measures the upload and the pictures during it. It runs in
  both virtual machines, there with own users and filters.

## Not done

- Upload speed on the card is not known. There the one core does TLS, the disk and the video at once.
- Disks that the computer can write to, and images straight from a web address.
