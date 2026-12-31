# The memory card of a device with eMMC

A JetKVM and a Luckfox PicoKVM have the system in storage of their own (eMMC). They work without a memory card. With one, the images for the virtual drive are on the card.
Devices that start from a card do not have this: their images are on the same card, and none of this shows.

## What happens with a card

The system around the server decides at its start where `/data` is, and the server uses the folder that is there. So a change needs a restart of the device.

| Card at the start | Images are |
|---|---|
| none | in the device |
| with only our file system, `GLUUR-DATA` | on the card. Those in the device stay there, and nobody sees them |
| our file system, but damaged | in the device |
| anything else, also the card of a NanoKVM | in the device. The card is not mounted and not changed |

**A card is erased only when an administrator says so in the page,** with the password, and after a question that names what is on it. The request carries the id of the card, and three places compare it with the card
in the slot: the web role, the starting process and the system. So a card that somebody put in after the question is safe.

If the card is taken out while its images are used, the virtual drive stops working and everything else goes on. The page says so.

## The files

**`/run/gluur-data`,** or the file of `--card-says`, written by the system and replaced as a whole. The starting process reads it every second. Each line is `NAME=VALUE`; unknown names are skipped.

| Name | Meaning |
|---|---|
| `on` | where the images are: `card`, `device` or `nothing` |
| `card` | `none`, `used`, `ready` (from the next start on), `damaged`, `other`, `gone` (it was in use and was taken out, also when it is back), `erasing`, `failed` |
| `id` | the number that the maker gave the card (CID), 8 to 64 hexadecimal digits |
| `size` | in MB of 1048576 bytes |
| `contents` | with `other`: file systems and their names. The words of somebody else, so only plain letters, and at most 100 |
| `unseen` | with the images on the card: how many are in the device |

**`card` in the folder of `--system-settings`,** mode 0600, one line, `erase ID` or `restart`. After that the program of `--system-changed` runs. The system removes the file before it begins, so
nothing is erased a second time after a power cut. After erasing, the device restarts.

## Who may do what

Everybody who may use the drive or manage images sees what is in the slot. Only administrators can erase the card or restart the device for it. Programs with a token cannot.

A restart in the first minutes after an update of the system brings the system before back, as any other restart does then.

## Tests

`gluur-core/src/card.rs`, `crates/gluur/tests/card.rs`, and an image in QEMU with an eMMC and a card, in the repository with the images.
