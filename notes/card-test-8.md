# Card test 8: live viewing with the wait of s9

For the PCIe card. Put `gluur` and `card-live.sh` in one folder on the card's ext4 partition; `gluur-watch` runs on another computer (`pc/gluur-watch`, x86-64). As root,
with the other server stopped.

**No USB device is made.** The script never passes `--usb-id`, and without that the server defines none. It also gets no lines for the power buttons (`--buttons-at` with a
folder that is not there), so nothing touches lines 503 and 505. Do not use `card-hands.sh` here.

What is new in the server:

- It waits 100 ms after each start of the encoder before the first request for a picture, and before a stop. s9 asks for at least 50. The video role still has no
  `CAP_SYS_NICE`, so on a busy processor it can still get stuck: that is what steps 3 and 5 look for.
- A driver request that takes more than 2 s is reported once by the start process (`start: a video driver does not answer. The device must restart`), and the page says so.
- When another process has the video hardware, the server says it once and tries again after 1, 2, 4 and so on up to 60 s.
- Before the first measurement, about 3 s after the start, the page says "Looking for a signal", not "No signal".

| Step | On the card | On the other computer | About |
|---|---|---|---|
| 1 | `sh card-live.sh 90` | `./gluur-watch <card>:8443 <code> 30 10` | 2 min |
| 2 | `sh card-live.sh load60` | `./gluur-watch <card>:8443 <code> 60 8 load 2 1` | 3 min |
| 3 | `sh card-live.sh starts` | `./gluur-watch <card>:8443 <code> 30 5 load 10 1` | 5 min |
| 4 | `sh card-live.sh viewers` | `./gluur-watch <card>:8443 <code> viewers 10`, then once more with a new server and `viewers 50` | 1 and 3 min |
| 5 | `sh card-live.sh viewers` | `./gluur-watch <card>:8443 <code> viewers 10 busy` | 2 min |

- `<code>` is the setup code that the card prints. For steps 2 and 3 use the first one; the servers after it know the password already.
- Step 3 is ten fresh servers, each with one viewer about 2 s after its start (s9, 4, first row). Step 4 is one server with one viewer after another (s9, 4, second row): the
  encoder starts anew for each. Step 5 is the same while four connections at a time keep the web role busy with TLS (s9, 4, third row, with the wait only).
- The script ends a server of `viewers` after 5 minutes. Ctrl-C ends it earlier, in order.

**If something gets stuck**, the script says `a role hangs in a driver. Restart the device; no more tests until then` and stops. Then please keep, before the restart: the output,
`live-server.log`, `dmesg`, and the state of the worker in the kernel if you can see it. One fresh boot before step 1 is enough while all goes well. After a hang, one before
each next step.

How to read it:

- Step 1 to 4 pass, step 5 hangs: the wait works, but not on a busy processor. Then the choice of s9 is open: `CAP_SYS_NICE` for the video role, or the new driver release.
- Any hang in 1 to 4: 100 ms are not enough, or the cause is another one.
- "then 20 s: ... longest gap" in step 5, against the one in step 4, shows whether the normal priority of the worker costs pictures.

Tested before: all steps ran with the simulated board, `viewers` with `busy` also as root in a virtual machine with the program for the card; and a video hardware that is
in use by another process. The wait itself is checked against simulated drivers. **Nothing here ran on a card.**
