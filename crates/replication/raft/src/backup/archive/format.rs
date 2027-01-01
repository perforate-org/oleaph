//! What the files of an archive hold. See [`super`].

use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use oleaph_cft::{Entry, Index, Payload, Term};
use oleaph_codec::{DecodeError, Format, Reader, put_bytes};
use oleaph_shard::ShardId;
use oleaph_storage::Deadline;

use crate::replica::cft::order::Order;

const PAGE: Format = Format::new(*b"OLAP", 1);
const BASE: Format = Format::new(*b"OLAB", 1);
const MARKS: Format = Format::new(*b"OLAM", 1);
const CHECK: Format = Format::new(*b"OLAC", 1);

/// What a chunk of a base is named by: the hash of its bytes.
pub(super) type Digest = [u8; 32];

/// Entries of one shard's log, none left out between them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Section {
    shard: ShardId,
    /// The entry before the first.
    before: Index,
    entries: Vec<Entry>,
}

impl Section {
    /// The `entries` of the log of `shard` that follow `before`.
    pub(super) const fn new(shard: ShardId, before: Index, entries: Vec<Entry>) -> Self {
        Self {
            shard,
            before,
            entries,
        }
    }

    pub(super) const fn shard(&self) -> ShardId {
        self.shard
    }

    /// The entry before the first.
    pub(super) const fn before(&self) -> Index {
        self.before
    }

    /// The index of the last entry, or of the one before the first when
    /// there is none.
    pub(super) fn last(&self) -> Index {
        self.before.plus(self.entries.len()).unwrap_or(self.before)
    }

    /// The term of the last entry.
    fn term(&self) -> Term {
        self.entries.last().map_or(Term::ZERO, Entry::term)
    }

    /// Each entry, with its index.
    pub(super) fn entries(&self) -> impl Iterator<Item = (Index, &Entry)> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(at, entry)| Some((self.before.plus(at)?.next()?, entry)))
    }

    /// The latest moment a command is stamped with: the shard's clock is
    /// there after the entries, or past it, unless the command had reached
    /// the wrong shard. A write on the fast path may be withheld, and does
    /// not count.
    pub(super) fn closes(&self) -> Option<Deadline> {
        self.entries
            .iter()
            .filter_map(|entry| match entry.payload() {
                // A split's moment does not count, either.
                Payload::Command(command) | Payload::Firm(command) => Order::moment(command),
                Payload::Blank | Payload::Change(_) | Payload::Fast(_) | Payload::Drop(_) | _ => {
                    None
                }
            })
            .max()
    }

    /// Appends its encoding to `out`.
    ///
    /// # Errors
    ///
    /// When an entry is too long for its prefix.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.shard.get().to_le_bytes());
        out.extend_from_slice(&self.before.get().to_le_bytes());
        let count = u32::try_from(self.entries.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        self.entries.iter().try_for_each(|entry| entry.encode(out))
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let shard = ShardId::new(reader.read()?);
        let before = Index::new(reader.read()?);
        let entries = (0..reader.read::<u32>()?)
            .map(|_| Entry::decode(reader))
            .collect::<Result<_, _>>()?;
        Ok(Self::new(shard, before, entries))
    }
}

/// The page of the `count` sections encoded one after the other in
/// `sections`.
pub(super) fn page(count: u32, sections: &[u8]) -> io::Result<Vec<u8>> {
    PAGE.write(Vec::new(), |out| {
        out.write_all(&count.to_le_bytes())?;
        out.write_all(sections)
    })
}

/// The sections of a page.
pub(super) fn sections(framed: &[u8]) -> Result<Vec<Section>, DecodeError> {
    let mut reader = PAGE.read(framed)?;
    let sections = (0..reader.read::<u32>()?)
        .map(|_| Section::decode(&mut reader))
        .collect::<Result<_, _>>()?;
    reader.finish()?;
    Ok(sections)
}

/// An image of a shard: what a replica keeps with its state, and its
/// state's chunks by their digests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Manifest {
    meta: Vec<u8>,
    chunks: Vec<Digest>,
}

impl Manifest {
    /// Of the state in `chunks`, with `meta`.
    pub(super) const fn new(meta: Vec<u8>, chunks: Vec<Digest>) -> Self {
        Self { meta, chunks }
    }

    pub(super) fn meta(&self) -> &[u8] {
        &self.meta
    }

    pub(super) fn chunks(&self) -> &[Digest] {
        &self.chunks
    }

    pub(super) fn encode(&self) -> io::Result<Vec<u8>> {
        BASE.write(Vec::new(), |out| {
            put_bytes(out, &self.meta)?;
            let count = u32::try_from(self.chunks.len()).map_err(io::Error::other)?;
            out.write_all(&count.to_le_bytes())?;
            self.chunks
                .iter()
                .try_for_each(|chunk| out.write_all(chunk))
        })
    }

    pub(super) fn decode(framed: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = BASE.read(framed)?;
        let meta = reader.bytes()?.to_vec();
        let chunks = (0..reader.read::<u32>()?)
            .map(|_| reader.read())
            .collect::<Result<_, _>>()?;
        reader.finish()?;
        Ok(Self::new(meta, chunks))
    }
}

/// Whether a base and the entries after it give the next base.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Verdict {
    /// They do: every moment between them restores as the shard was.
    Sound,
    /// They do not, for this reason: a moment between them does not restore,
    /// or not as the shard was.
    Unsound(String),
    /// The shard was too large to play again beside the others.
    Large,
}

const SOUND: u8 = 0;
const UNSOUND: u8 = 1;
const LARGE: u8 = 2;

impl Verdict {
    /// Encodes it as that on the entries since the base at `from`.
    pub(super) fn encode(&self, from: Deadline) -> io::Result<Vec<u8>> {
        CHECK.write(Vec::new(), |out| {
            out.write_all(&from.nanos().to_le_bytes())?;
            match self {
                Self::Sound => out.write_all(&[SOUND]),
                Self::Unsound(reason) => {
                    out.write_all(&[UNSOUND])?;
                    put_bytes(out, reason.as_bytes())
                }
                Self::Large => out.write_all(&[LARGE]),
            }
        })
    }

    /// Reads what [`Verdict::encode`] wrote.
    pub(super) fn decode(framed: &[u8]) -> Result<(Deadline, Self), DecodeError> {
        let mut reader = CHECK.read(framed)?;
        let from = Deadline::from_nanos(reader.read()?);
        let verdict = match reader.read::<u8>()? {
            SOUND => Self::Sound,
            UNSOUND => Self::Unsound(String::from_utf8_lossy(reader.bytes()?).into_owned()),
            LARGE => Self::Large,
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok((from, verdict))
    }
}

/// How far the archive holds a shard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Mark {
    /// The last entry it holds, and its term.
    last: Index,
    term: Term,
    /// The latest moment an entry it holds moved the shard's clock to.
    closed: Deadline,
    /// The base the entries since follow, unless some are missing between.
    base: Option<Footing>,
}

/// The last base of a shard, as whoever is to take the next one needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Footing {
    /// When it was taken.
    taken: Deadline,
    /// How many bytes its chunks take.
    bytes: u64,
    /// How many bytes the entries archived since do.
    since: u64,
}

/// How long a base serves at most.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// How many bytes of entries a base serves at least, however few it takes
/// itself: they play in no time.
const LEAST: u64 = 1 << 20;

const AFLOAT: u8 = 0;
const GROUNDED: u8 = 1;

impl Mark {
    /// Of a shard the archive holds nothing of.
    pub(super) const fn none() -> Self {
        Self {
            last: Index::ZERO,
            term: Term::ZERO,
            closed: Deadline::ZERO,
            base: None,
        }
    }

    /// The last entry the archive holds.
    pub(super) const fn last(&self) -> Index {
        self.last
    }

    /// The term of the last entry it holds.
    pub(super) const fn term(&self) -> Term {
        self.term
    }

    /// The latest moment an entry it holds moved the shard's clock to.
    pub(super) const fn closed(&self) -> Deadline {
        self.closed
    }

    /// The archive goes on after `before`, the entries up to it lost.
    pub(super) const fn skip(&mut self, before: Index) {
        self.last = before;
        self.term = Term::ZERO;
        self.base = None;
    }

    /// The archive holds `section` too, which takes `bytes` bytes.
    pub(super) fn reach(&mut self, section: &Section, bytes: u64) {
        self.last = section.last();
        self.term = section.term();
        self.closed = section
            .closes()
            .map_or(self.closed, |at| at.max(self.closed));
        if let Some(base) = &mut self.base {
            base.since = base.since.saturating_add(bytes);
        }
    }

    /// The archive holds a new base, taken at `taken`, of `bytes` bytes, and
    /// `since` bytes of entries after it.
    pub(super) const fn ground(&mut self, taken: Deadline, bytes: u64, since: u64) {
        self.base = Some(Footing {
            taken,
            bytes,
            since,
        });
    }

    /// Whether the shard needs a new base at `now`: it has none, or
    /// playing the entries since takes longer than reading one, or it is a
    /// day old.
    pub(super) fn is_afloat(&self, now: Deadline) -> bool {
        self.base
            .is_none_or(|base| base.since > base.bytes.max(LEAST) || now.since(base.taken) >= DAY)
    }

    /// Which of two marks of a shard says more: the one that holds more
    /// entries, or then the later base.
    fn reaches(&self) -> (Index, Option<Deadline>) {
        (self.last, self.base.map(|base| base.taken))
    }

    fn encode(&self, out: &mut dyn io::Write) -> io::Result<()> {
        out.write_all(&self.last.get().to_le_bytes())?;
        out.write_all(&self.term.get().to_le_bytes())?;
        out.write_all(&self.closed.nanos().to_le_bytes())?;
        let Some(base) = self.base else {
            return out.write_all(&[AFLOAT]);
        };
        out.write_all(&[GROUNDED])?;
        [base.taken.nanos(), base.bytes, base.since]
            .iter()
            .try_for_each(|value| out.write_all(&value.to_le_bytes()))
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let last = Index::new(reader.read()?);
        let term = Term::new(reader.read()?);
        let closed = Deadline::from_nanos(reader.read()?);
        let base = match reader.read::<u8>()? {
            AFLOAT => None,
            GROUNDED => Some(Footing {
                taken: Deadline::from_nanos(reader.read()?),
                bytes: reader.read()?,
                since: reader.read()?,
            }),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self {
            last,
            term,
            closed,
            base,
        })
    }
}

/// How far the archive holds each shard, as far as one node knows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Marks(BTreeMap<ShardId, Mark>);

impl Marks {
    /// That of `shard`.
    pub(super) fn of(&self, shard: ShardId) -> Mark {
        self.0.get(&shard).copied().unwrap_or(Mark::none())
    }

    /// The archive holds `shard` as far as `mark` says.
    pub(super) fn set(&mut self, shard: ShardId, mark: Mark) {
        let _before = self.0.insert(shard, mark);
    }

    /// The last moment every shard is held at, if there is one.
    pub(super) fn until(&self) -> Option<Deadline> {
        self.0.values().map(|mark| mark.closed().before()).min()
    }

    /// The shards it holds something of.
    pub(super) fn shards(&self) -> impl Iterator<Item = ShardId> {
        self.0.keys().copied()
    }

    /// Learns what `others` say that these do not know yet.
    pub(super) fn learn(&mut self, others: Self) {
        for (shard, mark) in others.0 {
            if mark.reaches() >= self.of(shard).reaches() {
                self.set(shard, mark);
            }
        }
    }

    pub(super) fn encode(&self) -> io::Result<Vec<u8>> {
        MARKS.write(Vec::new(), |out| {
            let count = u32::try_from(self.0.len()).map_err(io::Error::other)?;
            out.write_all(&count.to_le_bytes())?;
            for (shard, mark) in &self.0 {
                out.write_all(&shard.get().to_le_bytes())?;
                mark.encode(out)?;
            }
            Ok(())
        })
    }

    pub(super) fn decode(framed: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = MARKS.read(framed)?;
        let marks = (0..reader.read::<u32>()?)
            .map(|_| Ok((ShardId::new(reader.read()?), Mark::decode(&mut reader)?)))
            .collect::<Result<_, DecodeError>>()?;
        reader.finish()?;
        Ok(Self(marks))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_cft::{Entry, Index, Payload, Term};
    use oleaph_shard::ShardId;
    use oleaph_storage::{Command, Deadline};

    use super::{DAY, LEAST, Manifest, Mark, Marks, Section, Verdict, page, sections};
    use crate::proposal::Proposal;
    use crate::replica::cft::order::Order;

    /// A tick at `millis`, in term 3, as `payload` holds its order.
    fn tick(millis: u64, payload: fn(Arc<[u8]>) -> Payload) -> Entry {
        let proposal = Proposal::new(Command::Tick, Deadline::from_millis(millis)).unwrap();
        let order = Order::Command(proposal).encode().unwrap();
        Entry::new(Term::new(3), payload(order.into()))
    }

    fn section(before: u64, entries: Vec<Entry>) -> Section {
        Section::new(ShardId::new(5), Index::new(before), entries)
    }

    #[test]
    fn a_page_reads_back_as_it_was_written() {
        let blank = Entry::new(Term::new(4), Payload::Blank);
        let held = [
            section(
                7,
                vec![tick(50, Payload::Firm), tick(40, Payload::Command), blank],
            ),
            section(0, Vec::new()),
        ];
        let mut encoded = Vec::new();
        for section in &held {
            section.encode(&mut encoded).unwrap();
        }
        let framed = page(2, &encoded).unwrap();
        assert_eq!(sections(&framed).unwrap(), held);
        assert!(sections(&page(1, &encoded).unwrap()).is_err(), "too few");
        let [first, _] = &held;
        assert_eq!(
            first.closes(),
            Some(Deadline::from_millis(50)),
            "the latest"
        );
        assert_eq!(first.last(), Index::new(10));
        let indices: Vec<u64> = first.entries().map(|(index, _)| index.get()).collect();
        assert_eq!(indices, [8, 9, 10]);
        for verdict in [
            Verdict::Sound,
            Verdict::Unsound("gone".to_owned()),
            Verdict::Large,
        ] {
            let read = Verdict::decode(&verdict.encode(Deadline::from_millis(7)).unwrap());
            assert_eq!(read, Ok((Deadline::from_millis(7), verdict)));
        }
        let manifest = Manifest::new(vec![1, 2], vec![[3; 32], [4; 32]]);
        let decoded = Manifest::decode(&manifest.encode().unwrap());
        assert_eq!(decoded, Ok(manifest));
    }

    #[test]
    fn a_mark_moves_with_what_the_archive_holds() {
        let mut mark = Mark::none();
        let read = |held: &Mark| {
            let mut marks = Marks::default();
            marks.set(ShardId::new(5), *held);
            let read = Marks::decode(&marks.encode().unwrap()).unwrap();
            assert_eq!(read, marks);
            read.of(ShardId::new(5))
        };
        assert_eq!(read(&mark), mark, "without a base");
        assert!(mark.is_afloat(Deadline::ZERO), "nothing to play from");
        mark.reach(&section(7, vec![tick(50, Payload::Command)]), 9);
        assert!(mark.is_afloat(Deadline::ZERO), "still");
        mark.ground(Deadline::from_millis(60), 2 * LEAST, 0);
        assert_eq!((mark.last(), mark.term()), (Index::new(8), Term::new(3)));
        assert_eq!(mark.closed(), Deadline::from_millis(50));
        assert!(!mark.is_afloat(Deadline::from_millis(60)));
        // The clock of a later leader may be behind.
        mark.reach(&section(8, vec![tick(40, Payload::Command)]), 2 * LEAST);
        assert_eq!(mark.closed(), Deadline::from_millis(50), "never back");
        assert!(
            !mark.is_afloat(Deadline::from_millis(60)),
            "as long as the base"
        );
        assert_eq!(read(&mark), mark, "with a base");
        let day = u64::try_from(DAY.as_millis()).unwrap();
        assert!(!mark.is_afloat(Deadline::from_millis(59 + day)));
        assert!(mark.is_afloat(Deadline::from_millis(60 + day)), "a day old");
        mark.reach(&section(9, Vec::new()), 1);
        assert!(
            mark.is_afloat(Deadline::from_millis(60)),
            "longer than the base"
        );
        mark.ground(Deadline::from_millis(60), 3, 0);
        mark.reach(&section(9, Vec::new()), 1_000_000);
        assert!(
            !mark.is_afloat(Deadline::from_millis(60)),
            "little enough to play"
        );
        mark.skip(Index::new(20));
        assert_eq!((mark.last(), mark.term()), (Index::new(20), Term::ZERO));
        assert!(
            mark.is_afloat(Deadline::from_millis(60)),
            "entries are missing"
        );
    }

    #[test]
    fn marks_learn_what_reaches_further() {
        let shard = ShardId::new(5);
        let marks = |mark: Mark| {
            let mut marks = Marks::default();
            marks.set(shard, mark);
            marks
        };
        let mut near = Mark::none();
        near.reach(&section(7, vec![tick(50, Payload::Command)]), 9);
        near.ground(Deadline::from_millis(60), 1, 0);
        let mut far = near;
        far.reach(&section(8, vec![tick(51, Payload::Command)]), 9);
        let mut based = far;
        based.ground(Deadline::from_millis(70), 1, 0);
        for (known, heard, left) in [
            (near, far, far),
            (far, near, far),
            (far, based, based),
            (based, far, based),
        ] {
            let mut known = marks(known);
            known.learn(marks(heard));
            assert_eq!(known.of(shard), left);
            known.learn(Marks::default());
            assert_eq!(known.of(shard), left);
        }
        let mut none = Marks::default();
        none.learn(marks(near));
        assert_eq!(none.of(shard), near);
        assert_eq!(none.of(ShardId::META), Mark::none());
    }
}
