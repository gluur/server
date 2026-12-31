# Slow and crowded networks

Found and repaired on 2026-12-26. A test of a network without room sometimes showed a third of the pictures, more than 4 s late. It was not the load on the computer: `crates/gluur-rtc/src/poor.rs`
simulates the whole connection with a clock of its own (our sender, a real WebRTC receiver, a network with a rate, room, losses and a server that is busy now and then), and there it was
the rule on every network that is really too slow.

Five causes, all on our side:

1. Bytes that went out while packets were not spread counted as a debt. When spreading began, nothing went out until it was paid. The longer somebody had watched, the longer the video stood still.
2. The speed of the network was what arrived in a second, also when we sent nothing for a part of it. So each skipped picture made the network look slower, down to a quarter of the truth.
   Now each packet of a report gives a lower limit: the network took it and all after it since it was sent. The highest of them counts.
3. Packets that we threw away ourselves have a number, so the browser reported them as lost, and the speed fell to the minimum.
4. When the server was busy, spread packets came behind and stayed there, until all were thrown away, see 3. Now what was missed goes out a little faster, and without a limit nothing waits here
   for more than a quarter of a second.
5. What still waited in our own queue was taken for gone after its time, so more pictures were let in.

Near the speed at which packets were lost before it now goes up by 1 % and not 2 % per report, because that speed is known better.

Pictures in 30 s of 900, and the longest time without one, for pictures that need 300 kB/s. The mean of four runs, the worst gap:

| Network | before | after the five |
| --- | --- | --- |
| 200 kB/s, room 100 kB | 186, 8.3 s | 372, 1.6 s |
| the same, server busy 200 ms of each second | 34, 9.4 s | 269, 1.9 s |
| the same, 2 % lost | 31, 8.0 s | 277, 1.8 s |
| 200 kB/s, room 20 kB, 2 % lost, server busy | 12, 16.5 s | 258, 1.2 s |
| 600 kB/s, room 20 kB, 5 % lost, server busy | 562, 10.0 s | 888, 0.5 s |
| 3 MB/s, or 600 kB/s with room, up to 5 % lost | 890 to 900 | the same |

These are from before the last change (1 %), which costs up to a quarter of the pictures where the server is busy and gives 95 % whole pictures instead of 81 % on a network with room for 15 kB.

What stays: a network that takes two thirds of the pictures shows each one half a second to a second late, because complete pictures are large. Only fewer bytes help there: "Slow network" in the
menu, or later an automatic choice. Not tested: real Wi-Fi, and how a browser hides losses.

The check of 2026-12-26: all tests pass. With five virtual machines at once one of them stood still for 0.6 s; the server had skipped and thrown away nothing, and alone the same test passed twice.

## The slow choice

Card test 12 on the Cube, with text that scrolls: 886 kbit/s on average in place of 800, and 2354 in the worst second. A complete picture has 172 kB there. Every 2 s these need 690 kbit/s, and 2.6 kB were
left for each other picture. Simulated with these sizes, 24 runs of 60 s each; pictures of 600, the middle and the worst run:

| Network | 800 kbit/s, every 2 s | 800, every 12 s | 500, every 12 s (now) |
| --- | --- | --- | --- |
| 120 kB/s, room 100 kB | 421, 364 | 555, 512 | 549, 533 |
| 100 kB/s, room 100 kB | 443, 373 | 493, 478 | 524, 521 |
| 75 kB/s, room 100 kB | 283, 215 | 146, 85 | 525, 495 |
| 75 kB/s, room 20 kB, 2 % lost | 307, 227 | 136, 105 | 545, 508 |
| 75 kB/s, room 100 kB, 2 % lost | 301, 173 | 141, 65 | 483, 102 |
| 60 kB/s, room 100 kB | 238, 208 | 90, 31 | 443, 420 |
| 50 kB/s, room 100 kB, 1 % lost | 231, 165 | 41, 11 | 208, 108 |

Only to send complete pictures less often makes really slow lines worse: the encoder gives the bits to the other pictures. With 500 kbit/s these still get 4.9 kB each, so nearly twice as much as before. A line with
50 kB/s (400 kbit/s) is too slow for this choice too. The assumption is that the encoder uses all it may; not measured yet on a card. 120 pictures is the longest distance that has run on both
boards (the smooth choice), so it is no new value for the driver.

A complete picture still comes for each new viewer, after a loss that could not be repaired, and after a change of the choice. So the worst second stays: 172 kB are 1.4 Mbit.

A sixth cause of standstills came up here: after a quiet time, packets that were lost before it looked like a dead network. The server forgot the speed, sent a complete picture much too fast and lost it, again and
again. In the simulation there were 0 to 3 pictures in a minute; now 115 to 181. Only packets sent after the last report count now.

## Known weakness: losses, little room and many complete pictures

Found with `gluur-peep ... poor`, while every fourth picture was a complete one of 48 kB. The network took a third more than needed, lost 2 % and had room for 20 kB. In a simulation with 48
seeds, 120 to 546 of 600 pictures came (83 to 389 with more interruptions). A normal stream, with a complete picture each 2 s, had at least 591 in the same network, and with room
for 100 kB the hard stream had at least 589 even with 5 % lost.

Card test 12 on the PCIe card confirms it: 169 of 600 pictures, 0.4 s the longest gap. The simulated server had 565 to 570, so it is too kind here.

Tried: after a loss, not to go below 0.7 or 0.8 of the speed before. It helped a little in some networks and cost pictures in others (at exactly the needed speed: 244 in place of 285 for the worst tenth), and
one form failed an older test. So nothing was changed. `poor` keeps this case as a step of its own, with a low limit.

## Without WebRTC

There the pictures go over the same connection as the keys, and what is too old is skipped until the next complete picture. The limit for that was half a second and what the last complete picture needed. That
counted its waiting too, so after a standstill the limit could stay high, and the picture stayed old. Now only the time of sending counts, up to a second (2026-12-31). `the_picture_does_not_get_older_and_older`
in `crates/gluur/tests/weak.rs` has 1 Mbit/s for 2.7 Mbit/s of pictures, and nothing for 3 s: 12 s and more after that the oldest picture was 8.9 s old, now 3.5 s.

On a line that is always too slow this changes nothing: `gluur-peep ... slow 1000` shows pictures of about 3 s before and after. Most of that waits in the network, where the server does not see it. Two steps for a later
version:

- The page confirms pictures, and the server keeps only about 300 ms of them unconfirmed. Then little waits in the network, and the answers to keys come sooner too.
- The server chooses "Slow network" itself when it skips pictures again and again, and goes back with care.
