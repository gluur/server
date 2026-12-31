# Erasing all settings

An administrator can make the device like a new one, under **Settings**, **Device**, **Factory reset**. The next visitor of the page makes the administrator again. The system around the server erases the settings at
its next start. The server only writes down the wish: it has no rights for more, and it could not erase the files that it uses.

## What goes and what stays

| Goes | Stays |
|---|---|
| users, passwords, passkeys, login codes, tokens | both systems, and which one runs |
| SSH keys, the password of root, the keys by which SSH knows the device | images for the virtual drive, unless the box for them is ticked |
| network, Wi-Fi, name, time servers, all other settings of the page | the list of update keys that no longer count, so that an old key does not come back |
| all certificates | |
| installed versions of the server. The one in the system runs again | |

Files are deleted and not overwritten. A memory card keeps old data in places that no program can reach, so nobody can promise more. The page says that.

## The files

**`/run/gluur-factory-reset`,** or the file of `--reset-file`, with the line `possible`: the system can do it. The server looks every second. Without it the page shows nothing about this. A second line, `unfinished`: the last reset could not erase old files of the owner on the first partition. The system does not use them and tries again at each start, and the page says so.

**`factory-reset` in the folder of `--system-settings`,** mode 0600, one line: `erase`, or `erase images`. After that the program of `--system-changed` runs. It restarts the device a moment later. If the system does not want to, for example because of
an update, it removes the file and ends with an error, and the page says that nothing was erased.

At the start, before anything reads a setting, the system takes away the whole state folder in one step, and the wish goes with it. A power cut before that step: nothing has happened, and the wish is still there. After it: the settings are gone, and
the next start removes what is left. So there is never half a device.

## Who may do it

Only administrators, with the password. A passkey is not enough, and programs with a token cannot. It is refused while an update is installed or on trial: the restart could bring back a system that does not know the wish. The trial is over when the card has stored that the new one stays, see [system-updates.md](system-updates.md).

As for all changes of the system, the starting process takes the wish from the web role without a password. So somebody who has taken over the web role can erase the settings. Such a person can already lock out everybody.

## Tests

`crates/gluur/tests/reset.rs`, with a script in place of the system. The erasing itself, with a power cut at each step, is in the repository of the system.
