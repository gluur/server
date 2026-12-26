//! Inputs in several parts. On some chips the receiver for HDMI, what brings its pictures into the chip, and what writes them into memory
//! are devices of their own. The program has to tell each of them the format, and must not start before they agree. "Media Controller" and
//! "Sub-device Interface" in the documentation of the kernel.

use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::node::{BusFormat, Device, Timings, get};
use crate::video::nodes;

const SINK: u32 = 1;
const VIDEO: u32 = 0x200;
const PART: u32 = 0x203;
const ENABLED: u32 = 1;
/// The kind of a link. 0: between two parts. 1: from a device node to its part.
const KIND: u32 = 0xf000_0000;
const OF_A_NODE: u32 = 0x1000_0000;

/// A connector of a part, with its number there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pad {
    pub part: u32,
    pub index: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Link {
    from: Pad,
    to: Pad,
    flags: u32,
}

/// All parts of a media device, and how they are connected.
#[derive(Debug, Default)]
struct Plan {
    /// Device nodes: their type, their numbers, and the part that they belong to.
    nodes: Vec<(u32, (u32, u32), u32)>,
    links: Vec<Link>,
}

impl Plan {
    /// From the lists of interfaces, pads and links.
    fn read(interfaces: &[u8], pads: &[u8], links: &[u8]) -> Self {
        let pads: Vec<_> = (pads.as_chunks::<32>().0.iter())
            .map(|p| {
                let (part, index) = (get(p, 4), get(p, 12));
                (get(p, 0), get(p, 8), Pad { part, index })
            })
            .collect();
        let pad = |id: u32, sink: bool| {
            let is = |p: &&(u32, u32, Pad)| p.0 == id && (p.1 & SINK != 0) == sink;
            pads.iter().find(is).map(|p| p.2)
        };
        let mut plan = Plan::default();
        for l in links.as_chunks::<40>().0 {
            let (from, to, flags) = (get(l, 4), get(l, 8), get(l, 12));
            if flags & KIND == 0
                && let (Some(from), Some(to)) = (pad(from, false), pad(to, true))
            {
                plan.links.push(Link { from, to, flags });
            }
            if flags & KIND == OF_A_NODE
                && let Some(i) = interfaces
                    .as_chunks::<112>()
                    .0
                    .iter()
                    .find(|i| get(*i, 0) == from)
            {
                let numbers = (get(i, 48), get(i, 52));
                plan.nodes.push((get(i, 4), numbers, to));
            }
        }
        // First those that are switched on already.
        plan.links.sort_by_key(|l| l.flags & ENABLED == 0);
        plan
    }

    fn part(&self, kind: u32, numbers: (u32, u32)) -> Option<u32> {
        let mut all = self.nodes.iter();
        all.find(|n| n.0 == kind && n.1 == numbers).map(|n| n.2)
    }

    fn numbers(&self, part: u32) -> Option<(u32, u32)> {
        let mut all = self.nodes.iter();
        all.find(|n| n.0 == PART && n.2 == part).map(|n| n.1)
    }

    /// The links from a receiver to this part, in the direction of the pictures.
    fn way(&self, to: u32, is_receiver: &mut dyn FnMut(u32) -> bool) -> Option<Vec<Link>> {
        // The part, and the links from there on.
        let mut open = vec![(to, Vec::new())];
        let mut seen = vec![to];
        while let Some((part, behind)) = open.pop() {
            let mut next = Vec::new();
            for l in self.links.iter().filter(|l| l.to.part == part) {
                if seen.contains(&l.from.part) {
                    continue;
                }
                seen.push(l.from.part);
                let way: Vec<Link> = [*l].into_iter().chain(behind.iter().copied()).collect();
                if is_receiver(l.from.part) {
                    return Some(way);
                }
                next.push((l.from.part, way));
            }
            open.extend(next.into_iter().rev());
        }
        None
    }
}

/// A part between the receiver and the memory.
struct Between {
    device: Device,
    sink: u32,
    source: u32,
}

/// Everything before the device that writes the pictures into memory.
pub struct Chain {
    pub receiver: Device,
    source: u32,
    between: Vec<Between>,
}

fn numbers(path: &Path) -> io::Result<(u32, u32)> {
    let id = std::fs::metadata(path)?.rdev();
    Ok((rustix::fs::major(id), rustix::fs::minor(id)))
}

fn open_part(wanted: (u32, u32)) -> io::Result<Device> {
    let is = |p: &std::path::PathBuf| numbers(p).is_ok_and(|n| n == wanted);
    let path = nodes("v4l-subdev").into_iter().find(is);
    Device::open_part(&path.ok_or_else(|| io::Error::other("a part has no device node"))?)
}

impl Chain {
    /// Looks for a receiver that knows timings before this video device, and connects the two. `None`: there is no such receiver.
    pub fn find(video: &Path) -> io::Result<Option<Self>> {
        let wanted = numbers(video)?;
        for path in nodes("media") {
            let media = Device::open_part(&path)?;
            let [interfaces, pads, links] = media.graph()?;
            let plan = Plan::read(&interfaces, &pads, &links);
            let Some(end) = plan.part(VIDEO, wanted) else {
                continue;
            };
            let open = |part| plan.numbers(part).map(open_part);
            let mut receiver = None;
            let way = plan.way(end, &mut |part| match open(part) {
                Some(Ok(d)) if d.has_timings() => {
                    receiver = Some(d);
                    true
                }
                _ => false,
            });
            let (Some(way), Some(receiver)) = (way, receiver) else {
                return Ok(None);
            };
            for l in way.iter().filter(|l| l.flags & ENABLED == 0) {
                media.enable(l.from, l.to)?;
            }
            let between = way.windows(2).map(|w| {
                let missing = || io::Error::other("a part cannot be set up");
                Ok(Between {
                    device: open(w[0].to.part).ok_or_else(missing)??,
                    sink: w[0].to.index,
                    source: w[1].from.index,
                })
            });
            return Ok(Some(Chain {
                source: way[0].from.index,
                between: between.collect::<io::Result<_>>()?,
                receiver,
            }));
        }
        Ok(None)
    }

    /// Sets the format of all parts, and returns what arrives at the end.
    pub fn set_format(&self, code: u32, timings: &Timings) -> io::Result<BusFormat> {
        let agree = |wish: &BusFormat, is: BusFormat| {
            if (is.code(), is.size()) == (wish.code(), wish.size()) {
                return Ok(is);
            }
            let text = format!("a part of the input made {is:?} of {wish:?}");
            Err(io::Error::other(text))
        };
        let wish = BusFormat::new(code, timings.size());
        let mut f = agree(&wish, self.receiver.set_bus_format(self.source, &wish)?)?;
        for b in &self.between {
            agree(&f, b.device.set_bus_format(b.sink, &f)?)?;
            f = b.device.bus_format(b.source)?;
        }
        agree(&wish, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(all: &[u32], length: usize) -> Vec<u8> {
        let mut b: Vec<u8> = all.iter().flat_map(|n| n.to_le_bytes()).collect();
        b.resize(length, 0);
        b
    }

    /// Part 1 is a receiver, 2 brings the pictures into the chip, 3 gives them to one of two that write them, 4 and 5. A camera, 6, could
    /// go to 2 as well. The pads have the numbers 10 * part + index.
    fn plan(camera_first: bool) -> Plan {
        let mut pads = Vec::new();
        for (part, index, sink) in [
            (1, 0, false),
            (2, 0, true),
            (2, 1, false),
            (3, 0, true),
            (3, 1, false),
            (4, 0, true),
            (5, 0, true),
            (6, 0, false),
        ] {
            let flags = if sink { 1 } else { 2 };
            pads.extend(numbers(&[10 * part + index, part, flags, index], 32));
        }
        let mut interfaces = Vec::new();
        let mut links = Vec::new();
        for (part, kind) in [
            (1, PART),
            (2, PART),
            (3, PART),
            (4, VIDEO),
            (5, VIDEO),
            (6, PART),
        ] {
            let mut i = numbers(&[100 + part, kind], 48);
            i.extend(numbers(&[81, part], 64));
            interfaces.extend(i);
            links.extend(numbers(&[0, 100 + part, part, OF_A_NODE | 1], 40));
        }
        let camera = u32::from(camera_first);
        for (from, to, flags) in [
            (31, 50, 0),
            (60, 20, camera),
            (10, 20, 1 - camera),
            (21, 30, 3),
            (31, 40, 1),
            // Of a lens to its camera.
            (10, 60, 0x2000_0001),
        ] {
            links.extend(numbers(&[0, from, to, flags], 40));
        }
        Plan::read(&interfaces, &pads, &links)
    }

    #[test]
    fn finds_the_way_from_the_receiver() {
        for camera_first in [false, true] {
            let p = plan(camera_first);
            assert_eq!(p.part(VIDEO, (81, 4)), Some(4));
            assert_eq!(p.part(VIDEO, (81, 1)), None, "that is no video device");
            assert_eq!(p.numbers(2), Some((81, 2)));
            assert_eq!(p.numbers(4), None);
            for end in [4, 5] {
                let way = p.way(end, &mut |part| part == 1).unwrap();
                let pads = way.iter().flat_map(|l| [l.from, l.to]);
                let pads: Vec<_> = pads.map(|p| 10 * p.part + p.index).collect();
                assert_eq!(pads, [10, 20, 21, 30, 31, 10 * end]);
            }
            assert_eq!(p.way(4, &mut |_| false), None);
        }
    }

    #[test]
    fn a_circle_has_an_end() {
        let pad = |part| Pad { part, index: 0 };
        let link = |from, to| Link {
            from: pad(from),
            to: pad(to),
            flags: 1,
        };
        let p = Plan {
            nodes: Vec::new(),
            links: vec![link(1, 2), link(2, 1), link(2, 3)],
        };
        assert_eq!(p.way(3, &mut |_| false), None);
    }
}
