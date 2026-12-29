//! The memory card of a device that has the system in storage of its own. The system around the server says what is in the slot, and does what an
//! administrator wants with it. See notes/card.md.

/// Longer than the file of the system can be.
pub const FILE_MAX: usize = 1024;
const CONTENTS_MAX: usize = 100;

/// Tells one card from another, so that nothing meant for one of them reaches another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Id(String);

impl Id {
    pub fn read(text: &str) -> Option<Self> {
        let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        ((8..=64).contains(&text.len()) && text.bytes().all(hex)).then(|| Id(text.to_owned()))
    }

    pub fn text(&self) -> &str {
        &self.0
    }
}

/// Where the images for the virtual drive are now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Card,
    Device,
    Nothing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Empty,
    /// The images are on this card.
    Used,
    /// It has our file system, and is used from the next start on.
    Ready,
    /// It has our file system, but that cannot be used.
    Damaged,
    /// Something else is on it.
    Other,
    /// The card with the images was taken out.
    Gone,
    Erasing,
    /// It could not be erased.
    Failed,
}

const PLACES: [(&str, Place); 3] = [
    ("card", Place::Card),
    ("device", Place::Device),
    ("nothing", Place::Nothing),
];

const SLOTS: [(&str, Slot); 8] = [
    ("none", Slot::Empty),
    ("used", Slot::Used),
    ("ready", Slot::Ready),
    ("damaged", Slot::Damaged),
    ("other", Slot::Other),
    ("gone", Slot::Gone),
    ("erasing", Slot::Erasing),
    ("failed", Slot::Failed),
];

fn word<T: PartialEq>(all: &'static [(&'static str, T)], is: &T) -> &'static str {
    all.iter().find(|(_, t)| t == is).map_or("", |(w, _)| w)
}

fn meaning<T: Copy>(all: &[(&str, T)], text: &str) -> Option<T> {
    all.iter().find(|(w, _)| *w == text).map(|(_, t)| *t)
}

impl Place {
    pub fn word(self) -> &'static str {
        word(&PLACES, &self)
    }
}

impl Slot {
    pub fn word(self) -> &'static str {
        word(&SLOTS, &self)
    }
}

/// What the system says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub on: Place,
    pub slot: Slot,
    pub id: Option<Id>,
    pub megabytes: u32,
    /// The kinds and names of the file systems on it, such as `vfat HOLIDAY`. These are words of somebody else.
    pub contents: String,
    /// So many images are in the device, where nobody sees them while the card is in use.
    pub unseen: u32,
}

impl Status {
    /// `None` if something is wrong with it. Lines that we do not know are for a newer server.
    pub fn read(text: &str) -> Option<Self> {
        let (mut on, mut slot) = (None, None);
        let (mut id, mut megabytes, mut contents, mut unseen) = (None, 0, String::new(), 0);
        for line in text.lines() {
            let (name, value) = line.split_once('=')?;
            match name {
                "on" => on = Some(meaning(&PLACES, value)?),
                "card" => slot = Some(meaning(&SLOTS, value)?),
                "id" => id = Id::read(value),
                "size" => megabytes = value.parse().ok()?,
                "contents" => {
                    let good = |c: &char| *c == ' ' || c.is_ascii_graphic();
                    contents = value.chars().filter(good).take(CONTENTS_MAX).collect();
                }
                "unseen" => unseen = value.parse().ok()?,
                _ => {}
            }
        }
        Some(Status {
            on: on?,
            slot: slot?,
            id,
            megabytes,
            contents,
            unseen,
        })
    }

    pub(crate) fn text(&self) -> String {
        let id = self.id.as_ref().map(|i| format!("id={}\n", i.text()));
        format!(
            "on={}\ncard={}\n{}size={}\ncontents={}\nunseen={}\n",
            self.on.word(),
            self.slot.word(),
            id.unwrap_or_default(),
            self.megabytes,
            self.contents,
            self.unseen
        )
    }

    /// Whether this is the card in the slot, and it is not one with our images that work.
    pub fn can_erase(&self, id: &Id) -> bool {
        let slot = matches!(self.slot, Slot::Damaged | Slot::Other | Slot::Failed);
        slot && self.id.as_ref() == Some(id)
    }

    /// Whether a restart of the device changes where the images are.
    pub fn needs_restart(&self) -> bool {
        matches!(self.slot, Slot::Ready | Slot::Gone)
    }
}

/// What an administrator can ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wish {
    /// Everything on this card is lost. The device restarts afterwards, and uses it.
    Erase(Id),
    /// The device restarts.
    Restart,
}

impl Wish {
    /// As in the file for the system.
    pub fn text(&self) -> String {
        match self {
            Wish::Erase(id) => format!("erase {}\n", id.text()),
            Wish::Restart => "restart\n".into(),
        }
    }

    pub(crate) fn read(text: &str) -> Option<Self> {
        match text.strip_suffix('\n')? {
            "restart" => Some(Wish::Restart),
            t => Id::read(t.strip_prefix("erase ")?).map(Wish::Erase),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "035344534433324780b1c2d3e4014a00";

    #[test]
    fn what_the_system_says_is_read() {
        let s = Status::read(&format!(
            "on=device\ncard=other\nid={ID}\nsize=30436\ncontents=vfat HOLIDAY\nnew=x\n"
        ));
        let s = s.unwrap();
        assert_eq!((s.on, s.slot), (Place::Device, Slot::Other));
        assert_eq!((s.megabytes, &s.contents[..]), (30436, "vfat HOLIDAY"));
        assert_eq!(Status::read(&s.text()), Some(s.clone()));
        let id = Id::read(ID).unwrap();
        assert!(s.can_erase(&id) && !s.can_erase(&Id::read("0123456789").unwrap()));
        for (word, slot) in SLOTS {
            let s = Status { slot, ..s.clone() };
            assert_eq!(slot.word(), word);
            assert_eq!(Status::read(&s.text()), Some(s.clone()));
            let can = ["damaged", "other", "failed"].contains(&word);
            assert_eq!(s.can_erase(&id), can, "{word}");
        }
        let least = Status::read("on=nothing\ncard=none\n").unwrap();
        assert_eq!((least.id.clone(), least.unseen), (None, 0));
        assert!(!least.can_erase(&id));
        for bad in [
            "",
            "on=device\n",
            "card=none\n",
            "on=x\ncard=none\n",
            "on=device\ncard=x\n",
            "on=device\ncard=none\nsize=x\n",
            "on=device\ncard=none\nunseen=-1\n",
            "on=device\ncard=none\nwhat\n",
        ] {
            assert_eq!(Status::read(bad), None, "{bad}");
        }
        let odd = "on=device\ncard=other\nid=../x\ncontents=a\u{7}\u{e9}<b>\n";
        let odd = Status::read(odd).unwrap();
        assert_eq!((odd.id, &odd.contents[..]), (None, "a<b>"));
    }

    #[test]
    fn a_wish_names_its_card() {
        let erase = Wish::Erase(Id::read(ID).unwrap());
        assert_eq!(erase.text(), format!("erase {ID}\n"));
        for w in [erase, Wish::Restart] {
            assert_eq!(Wish::read(&w.text()), Some(w));
        }
        for bad in [
            "",
            "erase\n",
            "erase \n",
            "erase 0123\n",
            "restart",
            "erase 0123456789\nx\n",
            "erase 0123456789ABCDEF\n",
        ] {
            assert_eq!(Wish::read(bad), None, "{bad}");
        }
    }
}
