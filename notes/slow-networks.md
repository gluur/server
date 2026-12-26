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

## Known weakness: losses, little room and many complete pictures

Found with `gluur-peep ... poor`, while every fourth picture was a complete one of 48 kB. The network took a third more than needed, lost 2 % and had room for 20 kB. In a simulation with 48
seeds, 120 to 546 of 600 pictures came (83 to 389 with more interruptions). A normal stream, with a complete picture each 2 s, had at least 591 in the same network, and with room
for 100 kB the hard stream had at least 589 even with 5 % lost.

Tried: after a loss, not to go below 0.7 or 0.8 of the speed before. It helped a little in some networks and cost pictures in others (at exactly the needed speed: 244 in place of 285 for the worst tenth), and
one form failed an older test. So nothing was changed. `poor` keeps this case as a step of its own, with a low limit.
