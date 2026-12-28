//! The keys of a daemon.

use oleaph_storage::group::{self, Slot};
use oleaph_storage::{DaemonName, End, Span};

/// What the rest of a key that holds one value is, as for a Redis string.
const VALUE: &[u8] = b"s";

/// A part of a Plot that one key holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Single {
    Format,
    Generation,
    Position,
    OpenTurn,
    Cursor,
    Session,
    Lease,
    /// When the open turn first ran.
    Began,
    /// When the first runner claimed the Plot.
    Birth,
    /// What the daemon alone knows.
    Secret,
}

impl Single {
    const ALL: [Self; 10] = [
        Self::Format,
        Self::Generation,
        Self::Position,
        Self::OpenTurn,
        Self::Cursor,
        Self::Session,
        Self::Lease,
        Self::Began,
        Self::Birth,
        Self::Secret,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Format => "format",
            Self::Generation => "gen",
            Self::Position => "pos",
            Self::OpenTurn => "open",
            Self::Cursor => "ucur",
            Self::Session => "sess",
            Self::Lease => "lease",
            Self::Began => "began",
            Self::Birth => "birth",
            Self::Secret => "secret",
        }
    }
}

const INBOX: &str = "inbox";
const EFFECTS: &str = "fx";
const SEEN: &str = "seen";
const KNOWN: &str = "known";

/// What a key of a Plot holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Single(Single),
    /// The event at this place of the inbox.
    Event(u64),
    Effect,
    /// What the open turn read of a key that expires soon.
    Seen,
    /// Until when an event with this digest of its name may come again.
    Known([u8; 32]),
}

const LAST: &str = "last";
const WAITING: &str = "wait";
const PLACE: &str = "at";
const ENDED: &str = "over";
const LINE: &str = "line";

/// A part of a mailbox that one key holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Slip<'id> {
    /// The last place that was given to a job, in decimal.
    Last,
    /// The job at this place.
    Waiting(u64),
    /// The place of the job of this name, while it waits.
    Place(&'id [u8]),
    /// How the job of this name ended.
    Ended(&'id [u8]),
    /// The numbers that arrived of this line of mails.
    Line(&'id [u8]),
}

/// Names the keys of one daemon.
#[derive(Debug, Clone)]
pub(crate) struct Names {
    daemon: DaemonName,
    /// What the names of the Plot's own keys start with.
    plot: String,
    /// What the names of the keys next to the Plot start with.
    board: String,
    /// What the names of the mailbox's keys start with.
    mail: String,
    /// What the names of the program's keys start with.
    data: Vec<u8>,
}

impl Names {
    pub(crate) fn of(daemon: &DaemonName) -> Self {
        Self {
            daemon: daemon.clone(),
            plot: format!("{{{daemon}}}:__lenticel:"),
            board: format!("{{{daemon}}}:__board:"),
            mail: format!("{{{daemon}}}:__mail:"),
            data: format!("{{{daemon}}}:kv:").into_bytes(),
        }
    }

    pub(crate) const fn daemon(&self) -> &DaemonName {
        &self.daemon
    }

    pub(crate) fn single(&self, part: Single) -> Vec<u8> {
        self.key(part.label(), VALUE)
    }

    pub(crate) fn event(&self, place: u64) -> Vec<u8> {
        self.key(INBOX, &place.to_be_bytes())
    }

    /// A request's key is a hash, because its URI may be of any length.
    pub(crate) fn effect(&self, slot: &[u8]) -> Vec<u8> {
        self.key(EFFECTS, blake3::hash(slot).as_bytes())
    }

    /// Where what the open turn read of `key` is kept, also by its hash.
    pub(crate) fn seen(&self, key: &[u8]) -> Vec<u8> {
        self.key(SEEN, blake3::hash(key).as_bytes())
    }

    /// Where it is kept until when the event with this digest of its name
    /// may come again.
    pub(crate) fn known(&self, digest: &[u8; 32]) -> Vec<u8> {
        self.key(KNOWN, digest)
    }

    /// Where an event with this digest of its name waits for the owner.
    pub(crate) fn offer(&self, digest: &[u8; 32]) -> Vec<u8> {
        group::key(self.offered().as_bytes(), digest)
    }

    /// Every event that waits for the owner.
    pub(crate) fn offers(&self) -> Option<Span> {
        let start = group::key(self.offered().as_bytes(), b"");
        let end = End::past_prefix(&start);
        Span::new(start, end)
    }

    /// What the runners listen to.
    pub(crate) fn notice(&self) -> Vec<u8> {
        group::key(format!("{}notice", self.board).as_bytes(), VALUE)
    }

    /// The key of a part of the mailbox.
    pub(crate) fn mailbox(&self, slot: Slip<'_>) -> Vec<u8> {
        let place;
        let (label, rest) = match slot {
            Slip::Last => (LAST, VALUE),
            Slip::Waiting(at) => {
                place = at.to_be_bytes();
                (WAITING, place.as_slice())
            }
            Slip::Place(job) => (PLACE, job),
            Slip::Ended(job) => (ENDED, job),
            Slip::Line(line) => (LINE, line),
        };
        group::key(format!("{}{label}", self.mail).as_bytes(), rest)
    }

    /// Every job that waits, oldest first.
    pub(crate) fn waiting(&self) -> Option<Span> {
        self.shelf(WAITING)
    }

    /// The place of the job that `key` holds, which waits.
    pub(crate) fn place(&self, key: &[u8]) -> Option<u64> {
        let place = self.slip(key, WAITING)?;
        Some(u64::from_be_bytes(place.try_into().ok()?))
    }

    /// How every job ended that did.
    pub(crate) fn ended(&self) -> Option<Span> {
        self.shelf(ENDED)
    }

    /// The name of the job that ended, which `key` tells how.
    pub(crate) fn ended_job<'key>(&self, key: &'key [u8]) -> Option<&'key [u8]> {
        self.slip(key, ENDED)
    }

    /// What follows the name in `key`, if that is of the mailbox with this
    /// label.
    fn slip<'key>(&self, key: &'key [u8], label: &str) -> Option<&'key [u8]> {
        let (name, rest) = group::split(key)?;
        let of = name.strip_prefix(self.mail.as_bytes())?;
        (of == label.as_bytes()).then_some(rest)
    }

    /// The keys of the mailbox with this label.
    fn shelf(&self, label: &str) -> Option<Span> {
        let start = group::key(format!("{}{label}", self.mail).as_bytes(), b"");
        let end = End::past_prefix(&start);
        Span::new(start, end)
    }

    fn offered(&self) -> String {
        format!("{}offer", self.board)
    }

    /// The key of what the program stored under `key`.
    pub(crate) fn data(&self, key: &[u8]) -> Vec<u8> {
        group::key(&[self.data.as_slice(), key].concat(), VALUE)
    }

    /// What the names of the program's Redis keys in database `number`
    /// start with.
    pub(crate) fn database(&self, number: u32) -> Vec<u8> {
        match number {
            0 => self.data.clone(),
            _ => format!("{{{}}}:kv{number}:", self.daemon).into_bytes(),
        }
    }

    /// Every key of the Plot but the program's.
    pub(crate) fn span(&self) -> Option<Span> {
        let name = self.plot.as_bytes();
        let start = [Slot::of(name).start().as_slice(), name].concat();
        let end = End::past_prefix(&start);
        Span::new(start, end)
    }

    /// What `key` holds, or `None` if this version writes no such key.
    pub(crate) fn part(&self, key: &[u8]) -> Option<Part> {
        let (name, rest) = group::split(key)?;
        let label = name.strip_prefix(self.plot.as_bytes())?;
        if label == INBOX.as_bytes() {
            return Some(Part::Event(u64::from_be_bytes(rest.try_into().ok()?)));
        }
        if label == EFFECTS.as_bytes() {
            return Some(Part::Effect);
        }
        if label == SEEN.as_bytes() {
            return Some(Part::Seen);
        }
        if label == KNOWN.as_bytes() {
            return Some(Part::Known(rest.try_into().ok()?));
        }
        Single::ALL
            .into_iter()
            .find(|part| part.label().as_bytes() == label && rest == VALUE)
            .map(Part::Single)
    }

    fn key(&self, label: &str, rest: &[u8]) -> Vec<u8> {
        group::key(format!("{}{label}", self.plot).as_bytes(), rest)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::group;

    use oleaph_storage::DaemonName;

    use super::{Names, Part, Single};

    fn names(daemon: &str) -> Names {
        Names::of(&daemon.parse::<DaemonName>().unwrap())
    }

    #[test]
    fn a_name_cannot_leave_its_hash_tag() {
        let longest = "w".repeat(100);
        for good in ["a", "support-bot_2.eu", &longest] {
            assert_eq!(good.parse::<DaemonName>().unwrap().to_string(), good);
        }
        let longer = "w".repeat(101);
        for bad in ["", "a}b", "a{b", "a b", "a\0b", "ボット", &longer] {
            assert!(bad.parse::<DaemonName>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn every_key_of_a_daemon_lies_in_one_slot() {
        let names = names("bot");
        let slot = group::slot(&names.single(Single::Generation));
        assert!(slot.is_some(), "grouped");
        for key in [
            names.event(1),
            names.effect(b"x"),
            names.seen(b"x"),
            names.known(&[7; 32]),
            names.offer(&[7; 32]),
            names.notice(),
            names.data(b"any\0{key}"),
        ] {
            assert_eq!(group::slot(&key), slot, "{key:?}");
        }
    }

    #[test]
    fn the_span_holds_the_plot_and_not_the_programs_keys() {
        let names = names("bot");
        let span = names.span().unwrap();
        for part in Single::ALL {
            let key = names.single(part);
            assert!(span.contains(&key), "{part:?}");
            assert_eq!(names.part(&key), Some(Part::Single(part)));
        }
        assert!(span.contains(&names.event(u64::MAX)), "last event");
        assert_eq!(names.part(&names.event(7)), Some(Part::Event(7)));
        assert!(span.contains(&names.effect(b"x")), "request");
        assert_eq!(names.part(&names.effect(b"x")), Some(Part::Effect));
        assert!(span.contains(&names.seen(b"x")), "read");
        assert_eq!(names.part(&names.seen(b"x")), Some(Part::Seen));
        assert!(span.contains(&names.known(&[7; 32])), "known");
        assert_eq!(
            names.part(&names.known(&[7; 32])),
            Some(Part::Known([7; 32]))
        );

        let offers = names.offers().unwrap();
        assert!(offers.contains(&names.offer(&[7; 32])), "offered");
        assert!(!offers.contains(&names.notice()), "no offer");
        for beside in [names.offer(&[7; 32]), names.notice()] {
            assert!(!span.contains(&beside), "not the Plot's");
        }
        assert!(!span.contains(&names.data(b"k")), "the program's");
        assert_eq!(names.part(&names.data(b"k")), None);
        let other = self::names("bot2").single(Single::Generation);
        assert!(!span.contains(&other), "another daemon's");
        assert_eq!(names.part(&other), None);
    }
}
