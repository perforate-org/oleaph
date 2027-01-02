//! The entries a replica holds in memory, whatever its disk holds yet,
//! and the writes on the fast path (CURP) that entries and witnesses
//! carry.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};
pub use oleaph_consensus::{FastId, GivenUp};

use crate::members::Members;
use crate::position::{Index, Position, Term};

const BLANK: u8 = 0;
const COMMAND: u8 = 1;
const CHANGE: u8 = 2;
const FAST: u8 = 3;
const DROP: u8 = 4;
const FIRM: u8 = 5;

const NO_CHANGE: u8 = 0;
const SOME_CHANGE: u8 = 1;

/// A command longer than the `u32` length prefix holds.
pub(crate) fn too_long(len: usize) -> io::Error {
    io::Error::other(format!("{len} bytes or items are too many to encode"))
}

/// Appends `values` to `out`, little-endian.
pub(crate) fn put_u64s<const N: usize>(out: &mut Vec<u8>, values: [u64; N]) {
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
}

/// What an entry carries.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Payload {
    /// Nothing: the entry a new leader appends first, so that it commits
    /// an entry of its own term and, with it, every earlier one.
    Blank,
    /// A client's command, which the state machine reads. The log, the
    /// write to the disk and the message to each follower share it.
    Command(Arc<[u8]>),
    /// A client's command that others than the shard act on once it commits,
    /// as those that keep track of where its keys are: it is not lost even
    /// where commands may be (see `Entry::is_firm`).
    Firm(Arc<[u8]>),
    /// A change of members, which a replica takes as soon as its log
    /// holds it, committed or not.
    Change(Members),
    /// A client's write on the fast path, which the state machine reads as
    /// a command: its id tells the witnesses which record to forget once
    /// it commits.
    Fast(Fast),
    /// The leader drops the write on the fast path with this id, which
    /// its log did not hold: the state machine never applies it from
    /// then on, and the witnesses forget their records of it once it
    /// commits.
    Drop(FastId),
}

/// One entry of the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    term: Term,
    payload: Payload,
}

impl Entry {
    /// `payload`, appended by the leader of `term`.
    #[must_use]
    pub const fn new(term: Term, payload: Payload) -> Self {
        Self { term, payload }
    }

    /// The term of the leader that appended it.
    #[must_use]
    pub const fn term(&self) -> Term {
        self.term
    }

    /// What it carries.
    #[must_use]
    pub const fn payload(&self) -> &Payload {
        &self.payload
    }

    /// Whether a replica counts it, and what follows it, only once its disk
    /// holds it, even while it keeps its log
    /// [loose](crate::Keeping::Loose): others act on it, and would go on as
    /// if it had happened after a power loss took it back.
    pub(crate) const fn is_firm(&self) -> bool {
        match self.payload {
            Payload::Firm(_) | Payload::Change(_) => true,
            Payload::Blank | Payload::Command(_) | Payload::Fast(_) | Payload::Drop(_) => false,
        }
    }

    /// The write on the fast path it drops, if it is a drop.
    const fn drops(&self) -> Option<FastId> {
        match self.payload {
            Payload::Drop(id) => Some(id),
            Payload::Blank
            | Payload::Command(_)
            | Payload::Firm(_)
            | Payload::Change(_)
            | Payload::Fast(_) => None,
        }
    }

    /// About how many bytes it takes: its command, and what goes with it.
    pub(crate) fn weight(&self) -> usize {
        /// A term, a tag, a length.
        const BESIDES: usize = 16;
        self.carries().saturating_add(BESIDES)
    }

    /// How many bytes its command takes.
    fn carries(&self) -> usize {
        match self.payload() {
            Payload::Command(command) | Payload::Firm(command) => command.len(),
            Payload::Fast(fast) => fast.command().len(),
            Payload::Blank | Payload::Change(_) | Payload::Drop(_) => 0,
        }
    }

    /// Appends `entries`, with their count in front, to `out`, for which it
    /// makes room once.
    ///
    /// # Errors
    ///
    /// Those of [`Entry::encode`], and when they are more than `u32::MAX`.
    pub(crate) fn encode_all(entries: &[Self], out: &mut Vec<u8>) -> io::Result<()> {
        out.reserve(
            entries
                .iter()
                .map(Self::weight)
                .fold(4, usize::saturating_add),
        );
        Self::encode_each(entries, out, |_| Ok(()))
    }

    /// Appends `entries` as [`Entry::encode_all`] does, and has `passed` see
    /// what `out` holds after each, whose end it may put another way.
    ///
    /// # Errors
    ///
    /// Those of [`Entry::encode_all`], and of `passed`.
    pub(crate) fn encode_each(
        entries: &[Self],
        out: &mut Vec<u8>,
        mut passed: impl FnMut(&mut Vec<u8>) -> io::Result<()>,
    ) -> io::Result<()> {
        let count = u32::try_from(entries.len()).map_err(|_| too_long(entries.len()))?;
        out.extend_from_slice(&count.to_le_bytes());
        for entry in entries {
            entry.encode(out)?;
            passed(out)?;
        }
        Ok(())
    }

    /// Appends the entry's binary form to `out`.
    ///
    /// # Errors
    ///
    /// When its command is longer than `u32::MAX` bytes.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.term().get().to_le_bytes());
        match self.payload() {
            Payload::Blank => out.push(BLANK),
            Payload::Command(command) => {
                out.push(COMMAND);
                put_bytes(out, command).map_err(|_| too_long(command.len()))?;
            }
            Payload::Firm(command) => {
                out.push(FIRM);
                put_bytes(out, command).map_err(|_| too_long(command.len()))?;
            }
            Payload::Change(members) => {
                out.push(CHANGE);
                members.encode(out)?;
            }
            Payload::Fast(fast) => {
                out.push(FAST);
                fast.encode(out)?;
            }
            Payload::Drop(id) => {
                out.push(DROP);
                encode_id(*id, out);
            }
        }
        Ok(())
    }

    /// Reads what [`Entry::encode_all`] appended off the front of `reader`,
    /// and adds it to `entries`.
    ///
    /// # Errors
    ///
    /// Those of [`Entry::decode`].
    pub(crate) fn decode_all(
        reader: &mut Reader<'_>,
        entries: &mut Vec<Self>,
    ) -> Result<(), DecodeError> {
        let count: u32 = reader.read()?;
        for _ in 0..count {
            entries.push(Self::decode(reader)?);
        }
        Ok(())
    }

    /// Reads an entry off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when the input ends inside it and
    /// [`DecodeError::Tag`] for an unknown kind of payload.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let term = Term::new(reader.read()?);
        let payload = match reader.read::<u8>()? {
            BLANK => Payload::Blank,
            COMMAND => Payload::Command(reader.bytes()?.into()),
            CHANGE => Payload::Change(Members::decode(reader)?),
            FAST => Payload::Fast(Fast::decode(reader)?),
            DROP => Payload::Drop(decode_id(reader)?),
            FIRM => Payload::Firm(reader.bytes()?.into()),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new(term, payload))
    }
}

/// Where a snapshot ends: the position of the last entry it holds in
/// place of the entries, which are committed, and the last change of
/// members among them, with its index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Base {
    last: Position,
    change: Option<(Index, Members)>,
}

impl Base {
    /// A snapshot of the entries up to `last`, whose last change of
    /// members, if any, is `change`.
    #[must_use]
    pub const fn new(last: Position, change: Option<(Index, Members)>) -> Self {
        Self { last, change }
    }

    /// The position of the last entry it holds.
    #[must_use]
    pub const fn last(&self) -> Position {
        self.last
    }

    /// The last change of members among its entries, and its index.
    #[must_use]
    pub fn change(&self) -> Option<(Index, &Members)> {
        self.change.as_ref().map(|(at, members)| (*at, members))
    }

    /// Appends its binary form to `out`.
    ///
    /// # Errors
    ///
    /// When its members are more than `u32::MAX`.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_u64s(out, [self.last.index().get(), self.last.term().get()]);
        match &self.change {
            None => out.push(NO_CHANGE),
            Some((at, members)) => {
                out.push(SOME_CHANGE);
                put_u64s(out, [at.get()]);
                members.encode(out)?;
            }
        }
        Ok(())
    }

    /// Reads a base off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when the input ends inside it and
    /// [`DecodeError::Tag`] for an unknown mark of its change.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let index = Index::new(reader.read()?);
        let term = Term::new(reader.read()?);
        let change = match reader.read::<u8>()? {
            NO_CHANGE => None,
            SOME_CHANGE => {
                let at = Index::new(reader.read()?);
                Some((at, Members::decode(reader)?))
            }
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new(Position::new(index, term), change))
    }

    /// Takes it apart: where it ends, and its last change.
    pub(crate) fn into_parts(self) -> (Position, Option<(Index, Members)>) {
        (self.last, self.change)
    }
}

/// The log in memory: where it starts and the last change of members
/// before that, as the [`Base`] of a snapshot that ends there would say,
/// and the entries after it.
///
/// It starts where its snapshot ends, or later: what every member's disk
/// holds nobody asks for again, so it goes from memory ([`Log::shed`])
/// while the disk keeps it until the next snapshot. One that joins later
/// gets a snapshot, as if this one ended where the log starts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Log {
    /// Where its snapshot ends.
    snapshotted: Index,
    /// How much of it every member's disk is known to hold.
    everywhere: Index,
    /// The bytes of commands past its snapshot that it let go of.
    shed: u64,
    start: Position,
    change: Option<(Index, Members)>,
    entries: Vec<Entry>,
    /// What `entries` come to.
    tally: Tally,
}

/// What a replica asks of its entries often, so that it need not scan them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Tally {
    /// The writes on the fast path that entries drop, and how many drop each:
    /// a leader asks for each such write it is given.
    dropped: BTreeMap<FastId, usize>,
    /// How many bytes their commands take.
    carried: u64,
}

impl Tally {
    /// That of `entries`.
    fn of(entries: &[Entry]) -> Self {
        let mut tally = Self::default();
        tally.add(entries);
        tally
    }

    fn add(&mut self, entries: &[Entry]) {
        self.carried = self.carried.saturating_add(carried(entries));
        for id in entries.iter().filter_map(Entry::drops) {
            let count = self.dropped.entry(id).or_insert(0);
            *count = count.saturating_add(1);
        }
    }

    fn remove(&mut self, entries: &[Entry]) {
        self.carried = self.carried.saturating_sub(carried(entries));
        for id in entries.iter().filter_map(Entry::drops) {
            let left = self
                .dropped
                .get(&id)
                .map_or(0, |count| count.saturating_sub(1));
            if left == 0 {
                let _gone = self.dropped.remove(&id);
            } else {
                let _before = self.dropped.insert(id, left);
            }
        }
    }

    fn drops(&self, id: FastId) -> bool {
        self.dropped.contains_key(&id)
    }
}

/// How many bytes the commands of `entries` take.
fn carried(entries: &[Entry]) -> u64 {
    let bytes = entries.iter().map(Entry::carries);
    u64::try_from(bytes.fold(0, usize::saturating_add)).unwrap_or(u64::MAX)
}

/// When the changes of members a log names left a node out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Absences {
    presence: Presence,
    back: Index,
}

/// Whether the last change of members includes a node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Presence {
    /// It does not, and none before does either.
    #[default]
    Never,
    Member,
    /// It does not: the change at the index left the node out.
    Gone(Index),
}

impl Absences {
    /// These, and the change at `at`, which includes the node or not.
    fn after(self, at: Index, members: &Members, node: oleaph_consensus::NodeId) -> Self {
        match (self.presence, members.includes(node)) {
            (Presence::Gone(back), true) => Self {
                presence: Presence::Member,
                back,
            },
            (Presence::Never | Presence::Member, true) => Self {
                presence: Presence::Member,
                ..self
            },
            (Presence::Member, false) => Self {
                presence: Presence::Gone(at),
                ..self
            },
            (Presence::Never | Presence::Gone(_), false) => self,
        }
    }

    /// The change that left the node out, if it is out now.
    pub(crate) const fn gone(self) -> Option<Index> {
        match self.presence {
            Presence::Gone(at) => Some(at),
            Presence::Never | Presence::Member => None,
        }
    }

    /// The last change that left it out before another brought it back; zero
    /// if none did.
    pub(crate) const fn back(self) -> Index {
        self.back
    }
}

/// What [`Log::merge`] changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Merged {
    /// The log already held every entry.
    Held,
    /// The log kept its first `keep` entries and took new ones after them.
    Took {
        /// How many entries it kept.
        keep: Index,
    },
}

impl Log {
    /// The entries `entries` after the snapshot `base`.
    pub(crate) fn new(base: Base, entries: Vec<Entry>) -> Self {
        let (start, change) = base.into_parts();
        Self {
            snapshotted: start.index(),
            everywhere: Index::ZERO,
            shed: 0,
            start,
            change,
            tally: Tally::of(&entries),
            entries,
        }
    }

    /// Whether one of its entries in memory drops the write `id` on the
    /// fast path.
    pub(crate) fn drops(&self, id: FastId) -> bool {
        self.tally.drops(id)
    }

    /// How many bytes the commands past its snapshot take, with those it
    /// [let go](Self::shed) of: what its machine made of them is in memory
    /// until the next.
    pub(crate) const fn grew(&self) -> u64 {
        self.shed.saturating_add(self.tally.carried)
    }

    /// The base of a snapshot that ends where it starts.
    pub(crate) fn snapshot(&self) -> Base {
        Base::new(self.start, self.change.clone())
    }

    /// The index its snapshot ends at: 0 for none.
    pub(crate) const fn snapshotted(&self) -> Index {
        self.snapshotted
    }

    /// The index before its first entry in memory.
    pub(crate) const fn start(&self) -> Index {
        self.start.index()
    }

    /// The entries in memory.
    #[cfg(test)]
    pub(crate) fn tail(&self) -> &[Entry] {
        &self.entries
    }

    /// The index of the last entry.
    pub(crate) fn last_index(&self) -> Index {
        self.start().plus(self.entries.len()).unwrap_or(Index::ZERO)
    }

    /// The position of the last entry.
    pub(crate) fn last(&self) -> Position {
        let term = self
            .entries
            .last()
            .map_or_else(|| self.start.term(), Entry::term);
        Position::new(self.last_index(), term)
    }

    /// The entry at `index`, unless it starts after it.
    pub(crate) fn get(&self, index: Index) -> Option<&Entry> {
        let after = index.get().checked_sub(self.start().get())?;
        let at = usize::try_from(after.checked_sub(1)?).ok()?;
        self.entries.get(at)
    }

    /// The term of the entry at `index`, or of the last before its first
    /// (term 0 at index 0), `None` before that or past the end.
    pub(crate) fn term_at(&self, index: Index) -> Option<Term> {
        if index == self.start() {
            Some(self.start.term())
        } else {
            self.get(index).map(Entry::term)
        }
    }

    /// The position of the entry at `index`.
    pub(crate) fn position(&self, index: Index) -> Option<Position> {
        self.term_at(index).map(|term| Position::new(index, term))
    }

    /// Whether the log holds an entry at `position`. Before its start, where
    /// the entries are committed, it holds any but one of a later term than
    /// the last of those, as the terms in a log only grow.
    pub(crate) fn holds(&self, position: Position) -> bool {
        if position.index() < self.start() {
            position.term() <= self.start.term()
        } else {
            self.term_at(position.index()) == Some(position.term())
        }
    }

    /// Whether `entries`, which follow the first `prev` entries of a
    /// leader's log, name another entry than the log has among its first
    /// `commit`.
    ///
    /// Of those before its start it knows only that no term is later than
    /// the last one's. That is enough for an append that ends in an entry of
    /// the leader's term: if the leader appended the start's last entry
    /// itself, their logs are the same up to it, and if not, an entry of a
    /// later term is among those it sent. [`Self::holds`] tells for an append
    /// of none. One that ends earlier and before the start tells nothing.
    pub(crate) fn contradicts(&self, prev: Index, entries: &[Entry], commit: Index) -> bool {
        let start = self.start();
        let committed = commit.max(start);
        let indexes = std::iter::successors(prev.next(), |index| index.next());
        indexes
            .zip(entries)
            .take_while(|(index, _)| *index <= committed)
            .any(|(index, entry)| {
                if index < start {
                    entry.term > self.start.term()
                } else {
                    self.term_at(index) != Some(entry.term)
                }
            })
    }

    /// The entries after the first `after`, of those in memory.
    pub(crate) fn after(&self, after: Index) -> &[Entry] {
        self.entries
            .get(after.since(self.start())..)
            .unwrap_or_default()
    }

    /// Whether `entries`, which follow the one at `prev`, which the log
    /// holds, differ from those it has there.
    pub(crate) fn is_cut_by(&self, prev: Position, entries: &[Entry]) -> bool {
        let base = self.start();
        let held = self.after(prev.index().max(base)).iter();
        let taken = entries.get(base.since(prev.index())..).unwrap_or_default();
        self.holds(prev) && held.zip(taken).any(|(held, taken)| held.term != taken.term)
    }

    /// The first of the entries after `after`: as many as take `most` bytes
    /// together, or one that takes more. A leader appends the writes on the
    /// fast path that it takes back and its blank entry together, and no log
    /// ends between them: if this would, it goes on to the blank entry.
    pub(crate) fn piece(&self, after: Index, most: usize) -> &[Entry] {
        let rest = self.after(after);
        let mut bytes = 0_usize;
        let fits = rest.iter().take_while(|entry| {
            bytes = bytes.saturating_add(entry.weight());
            bytes <= most
        });
        let count = fits.count().max(1).min(rest.len());
        let end = after.plus(count).unwrap_or(after);
        let more = self.opening(end).since(end);
        rest.get(..count.saturating_add(more)).unwrap_or(rest)
    }

    /// Whether a log may end at `upto`: not among the writes on the fast path
    /// that a leader took back, before its blank entry. A candidate whose log
    /// did would seem to hold all that leader took back, and lack some.
    pub(crate) fn may_end(&self, upto: Index) -> bool {
        self.opening(upto) <= upto
    }

    /// Where the blank entry sits that ends what the leader of the entry at
    /// `at` appended first, or the log's start if it does not lie after that.
    fn opening(&self, at: Index) -> Index {
        let start = self.start();
        let Some(term) = self.term_at(at).filter(|term| *term > self.start.term()) else {
            return start;
        };
        // Terms only grow.
        let first = self.entries.partition_point(|entry| entry.term < term);
        let entries = self.entries.get(first..).unwrap_or_default();
        let taken_back = entries
            .iter()
            .take_while(|entry| matches!(entry.payload(), Payload::Fast(_)));
        let blank = first.saturating_add(taken_back.count()).saturating_add(1);
        start.plus(blank).unwrap_or(start)
    }

    /// The members its first `upto` entries name, and the index of the change
    /// that did: nobody, and 0, if none does.
    pub(crate) fn members_at(&self, upto: Index) -> (Index, Members) {
        self.last_change(upto)
            .map_or_else(|| (Index::ZERO, Members::none()), |(at, m)| (at, m.clone()))
    }

    /// The writes on the fast path it holds or drops, of those it holds in
    /// memory.
    pub(crate) fn fast(&self) -> BTreeSet<FastId> {
        let ids = self
            .entries
            .iter()
            .filter_map(|entry| match entry.payload() {
                Payload::Fast(fast) => Some(fast.id()),
                Payload::Drop(id) => Some(*id),
                Payload::Blank | Payload::Command(_) | Payload::Firm(_) | Payload::Change(_) => {
                    None
                }
            });
        ids.collect()
    }

    /// The last change of members among the first `upto` entries, and its
    /// index.
    pub(crate) fn last_change(&self, upto: Index) -> Option<(Index, &Members)> {
        let start = self.start();
        let held = self
            .entries
            .get(..upto.since(start))
            .unwrap_or(&self.entries);
        let found = held
            .iter()
            .enumerate()
            .rev()
            .find_map(|(at, entry)| match entry.payload() {
                Payload::Change(members) => Some((start.plus(at.checked_add(1)?)?, members)),
                Payload::Blank
                | Payload::Command(_)
                | Payload::Firm(_)
                | Payload::Fast(_)
                | Payload::Drop(_) => None,
            });
        found.or_else(|| {
            self.change
                .as_ref()
                .filter(|(at, _)| *at <= upto)
                .map(|(at, members)| (*at, members))
        })
    }

    /// When the changes of members up to `upto`, and the last its base
    /// holds, left `node` out.
    pub(crate) fn absences(&self, node: oleaph_consensus::NodeId, upto: Index) -> Absences {
        let start = self.start();
        let base = self.change.iter().map(|(at, members)| (*at, members));
        let held = self.entries.get(..upto.since(start));
        let held = held.unwrap_or(&self.entries).iter().enumerate();
        let changes = held.filter_map(|(at, entry)| match entry.payload() {
            Payload::Change(members) => Some((start.plus(at.checked_add(1)?)?, members)),
            Payload::Blank
            | Payload::Command(_)
            | Payload::Firm(_)
            | Payload::Fast(_)
            | Payload::Drop(_) => None,
        });
        base.chain(changes)
            .fold(Absences::default(), |was, (at, members)| {
                was.after(at, members, node)
            })
    }

    /// Appends `entry` and returns its index.
    pub(crate) fn push(&mut self, entry: Entry) -> Index {
        self.tally.add(std::slice::from_ref(&entry));
        self.entries.push(entry);
        self.last_index()
    }

    /// Takes `entries`, which follow the first `prev` entries in the
    /// leader's log, as `specs/raft/raft.qnt`'s `merged` does: an entry
    /// that differs from the one at its index cuts the log there, and an
    /// entry already held changes nothing, so a stale message never cuts
    /// what a later one appended.
    ///
    /// Entries inside the snapshot are committed, so it holds them.
    pub(crate) fn merge(&mut self, prev: Index, entries: &[Entry]) -> Merged {
        let base = self.start();
        let Some(entries) = entries.get(base.since(prev)..) else {
            return Merged::Held;
        };
        let start = prev.max(base).since(base);
        let conflict = entries.iter().enumerate().find_map(|(offset, entry)| {
            let at = start.checked_add(offset)?;
            let held = self.entries.get(at)?;
            (held.term != entry.term).then_some(offset)
        });
        let fresh = match conflict {
            Some(offset) => offset,
            None => self.entries.len().saturating_sub(start).min(entries.len()),
        };
        let Some(new) = entries.get(fresh..).filter(|new| !new.is_empty()) else {
            return Merged::Held;
        };
        let keep = start.saturating_add(fresh);
        self.tally
            .remove(self.entries.get(keep..).unwrap_or_default());
        self.entries.truncate(keep);
        self.tally.add(new);
        self.entries.extend_from_slice(new);
        Merged::Took {
            keep: base.plus(keep).unwrap_or(base),
        }
    }

    /// Puts a snapshot in place of the entries up to `upto`, and hands them
    /// back. Returns `None`, and changes nothing, if a snapshot holds as much
    /// already, it no longer has the entries after `upto` in memory, or
    /// `upto` is past the end.
    pub(crate) fn compact(&mut self, upto: Index) -> Option<Vec<Entry>> {
        if upto <= self.snapshotted {
            return None;
        }
        let gone = self.start_after(upto)?;
        self.snapshotted = upto;
        self.shed = 0;
        Some(gone)
    }

    /// Its base and the entries after it.
    pub(crate) fn to_parts(&self) -> (Base, Vec<Entry>) {
        (self.snapshot(), self.entries.clone())
    }

    /// The entries in memory.
    pub(crate) fn into_entries(self) -> Vec<Entry> {
        self.entries
    }

    /// Learns that every member's disk holds it up to `upto`.
    pub(crate) fn spread(&mut self, upto: Index) {
        self.everywhere = self.everywhere.max(upto);
    }

    /// How much of it every member's disk is known to hold.
    pub(crate) const fn everywhere(&self) -> Index {
        self.everywhere
    }

    /// Lets the entries up to `upto` go from memory, but none that a disk
    /// may lack, none that changed the members so that `node` left, which it
    /// needs as it comes back, and none if it [may not end](Self::may_end)
    /// there. It waits until they are half of
    /// those it has, so that each entry after them moves once at most for
    /// each that goes. Hands back those that went.
    pub(crate) fn shed(&mut self, upto: Index, node: oleaph_consensus::NodeId) -> Vec<Entry> {
        let upto = upto.min(self.everywhere);
        let count = upto.since(self.start());
        let left = self.entries.len().saturating_sub(count);
        let left_out = self.absences(node, upto).gone();
        if count == 0 || count < left || left_out.is_some() || !self.may_end(upto) {
            return Vec::new();
        }
        let gone = self.start_after(upto).unwrap_or_default();
        self.shed = self.shed.saturating_add(carried(&gone));
        if !gone.is_empty() {
            self.entries.shrink_to(left.saturating_mul(2));
        }
        gone
    }

    /// Drops the entries up to `upto` from memory and hands them back:
    /// `None`, and it drops nothing, if it starts after it or ends before.
    fn start_after(&mut self, upto: Index) -> Option<Vec<Entry>> {
        let start = self.start();
        let last = self.position(upto)?;
        let change = self
            .last_change(upto)
            .map(|(at, members)| (at, members.clone()));
        let gone: Vec<Entry> = self.entries.drain(..upto.since(start)).collect();
        self.tally.remove(&gone);
        self.start = last;
        self.change = change;
        Some(gone)
    }

    /// Puts the snapshot `base` in place of the whole log.
    pub(crate) fn reset(&mut self, base: Base) {
        *self = Self::new(base, Vec::new());
    }
}

/// Writes `id`: its gateway, then the gateway's number.
fn encode_id(id: FastId, out: &mut Vec<u8>) {
    put_u64s(out, [id.gate(), id.seq()]);
}

/// Reads what [`encode_id`] wrote.
fn decode_id(reader: &mut Reader<'_>) -> Result<FastId, DecodeError> {
    Ok(FastId::new(reader.read()?, reader.read()?))
}

/// A write on the fast path: its id, the keys it touches, which the
/// state machine named, and the command the state machine reads.
///
/// It names too the writes its gateway gave up on before it sent it,
/// which the state machine applies none of after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fast {
    id: FastId,
    keys: BTreeSet<Vec<u8>>,
    command: Arc<[u8]>,
    given_up: GivenUp,
}

impl Fast {
    /// The write `id` of `command`, which touches `keys`.
    #[must_use]
    pub fn new(
        id: FastId,
        keys: impl IntoIterator<Item = Vec<u8>>,
        command: impl Into<Arc<[u8]>>,
    ) -> Self {
        Self {
            id,
            keys: keys.into_iter().collect(),
            command: command.into(),
            given_up: GivenUp::default(),
        }
    }

    /// The write, sent once its gateway had `given_up` on others.
    #[must_use]
    pub fn giving_up(self, given_up: GivenUp) -> Self {
        Self { given_up, ..self }
    }

    /// The writes its gateway gave up on before it sent it.
    #[must_use]
    pub const fn given_up(&self) -> &GivenUp {
        &self.given_up
    }

    /// Its id.
    #[must_use]
    pub const fn id(&self) -> FastId {
        self.id
    }

    /// The keys it touches.
    #[must_use]
    pub const fn keys(&self) -> &BTreeSet<Vec<u8>> {
        &self.keys
    }

    /// The command.
    #[must_use]
    pub fn command(&self) -> &[u8] {
        &self.command
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        encode_id(self.id, out);
        let count = u32::try_from(self.keys.len()).map_err(|_| too_long(self.keys.len()))?;
        out.extend_from_slice(&count.to_le_bytes());
        for key in &self.keys {
            put_bytes(out, key).map_err(|_| too_long(key.len()))?;
        }
        put_bytes(out, &self.command).map_err(|_| too_long(self.command.len()))?;
        let given_up: Vec<u64> = self.given_up.clone().into_iter().collect();
        let given_up_count = u32::try_from(given_up.len()).map_err(|_| too_long(given_up.len()))?;
        out.extend_from_slice(&given_up_count.to_le_bytes());
        for seq in given_up {
            out.extend_from_slice(&seq.to_le_bytes());
        }
        Ok(())
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = decode_id(reader)?;
        let count: u32 = reader.read()?;
        let mut keys = BTreeSet::new();
        for _ in 0..count {
            let _new: bool = keys.insert(reader.bytes()?.to_vec());
        }
        let command = reader.bytes()?.into();
        let given_up_count: u32 = reader.read()?;
        let mut given_up = Vec::new();
        for _ in 0..given_up_count {
            given_up.push(reader.read()?);
        }
        Ok(Self {
            id,
            keys,
            command,
            given_up: given_up.into_iter().collect::<GivenUp>(),
        })
    }
}

/// A witness's testimony: its record of a write: the write, and the term the witness was
/// in when it recorded it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Testimony {
    fast: Fast,
    term: Term,
}

impl Testimony {
    /// `fast`, recorded in `term`.
    #[must_use]
    pub const fn new(fast: Fast, term: Term) -> Self {
        Self { fast, term }
    }

    /// The write.
    #[must_use]
    pub const fn fast(&self) -> &Fast {
        &self.fast
    }

    /// The term the witness was in when it recorded it.
    #[must_use]
    pub const fn term(&self) -> Term {
        self.term
    }

    pub(crate) fn into_parts(self) -> (Fast, Term) {
        (self.fast, self.term)
    }

    /// Appends the record's binary form to `out`.
    ///
    /// # Errors
    ///
    /// When it holds more than `u32::MAX` keys or a key or command is
    /// longer than `u32::MAX` bytes.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_u64s(out, [self.term.get()]);
        self.fast.encode(out)
    }

    /// Reads a record off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when the input ends inside it.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let term = Term::new(reader.read()?);
        Ok(Self::new(Fast::decode(reader)?, term))
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn entry(term: u64, value: u8) -> Entry {
        Entry::new(Term::new(term), Payload::Command(vec![value].into()))
    }

    fn log(entries: &[Entry]) -> Log {
        Log::new(Base::default(), entries.to_vec())
    }

    fn change(term: u64, voter: u64) -> Entry {
        let voters = BTreeSet::from([oleaph_consensus::NodeId::new(voter)]);
        Entry::new(
            Term::new(term),
            Payload::Change(Members::new(voters, BTreeSet::new())),
        )
    }

    /// One change to a log, as the core makes them.
    #[derive(Debug, Clone)]
    enum Change {
        Push(Entry),
        Merge(u64, Vec<Entry>),
        Compact(u64),
        Shed(u64),
        Reset,
    }

    fn any_entry() -> impl Strategy<Value = Entry> {
        (1..4_u64, 0..4_u64, any::<bool>()).prop_map(|(term, id, dropping)| {
            let payload = if dropping {
                Payload::Drop(FastId::new(1, id))
            } else {
                Payload::Command(vec![u8::try_from(id).unwrap_or(0)].into())
            };
            Entry::new(Term::new(term), payload)
        })
    }

    fn any_change() -> impl Strategy<Value = Change> {
        prop_oneof![
            4 => any_entry().prop_map(Change::Push),
            2 => (0..12_u64, proptest::collection::vec(any_entry(), 0..5))
                .prop_map(|(prev, entries)| Change::Merge(prev, entries)),
            1 => (0..12_u64).prop_map(Change::Compact),
            1 => (0..12_u64).prop_map(Change::Shed),
            1 => Just(Change::Reset),
        ]
    }

    proptest! {
        /// Whatever changes a log takes, it tells the writes its entries
        /// drop as a scan of them would.
        #[test]
        fn a_log_knows_what_its_entries_drop(
            changes in proptest::collection::vec(any_change(), 0..40),
        ) {
            let mut held = log(&[]);
            for change in changes {
                match change {
                    Change::Push(entry) => drop(held.push(entry)),
                    Change::Merge(prev, entries) => drop(held.merge(Index::new(prev), &entries)),
                    Change::Compact(upto) => drop(held.compact(Index::new(upto))),
                    Change::Shed(upto) => {
                        held.spread(Index::new(upto));
                        drop(held.shed(Index::new(upto), oleaph_consensus::NodeId::new(1)));
                    }
                    Change::Reset => held.reset(held.snapshot()),
                }
                let entries = held.after(held.start());
                for id in (0..4).map(|seq| FastId::new(1, seq)) {
                    let scanned = entries.iter().any(|entry| entry.payload() == &Payload::Drop(id));
                    prop_assert_eq!(held.drops(id), scanned, "{:?}", id);
                }
                prop_assert_eq!(&held.tally, &Tally::of(entries));
            }
        }
    }

    #[test]
    fn a_fast_write_keeps_its_parts() {
        let fast = Fast::new(FastId::new(3, 4), [b"k".to_vec()], b"set".to_vec());
        assert_eq!((fast.id().gate(), fast.id().seq()), (3, 4));
        assert_eq!(fast.command(), b"set");
        assert_eq!(fast.keys(), &BTreeSet::from([b"k".to_vec()]));
        assert_eq!(fast.given_up(), &GivenUp::default(), "none given up");
        let late = fast.giving_up([1, 2].into_iter().collect::<GivenUp>());
        assert_eq!(
            late.given_up().clone().into_iter().collect::<Vec<_>>(),
            [1, 2]
        );
    }

    #[test]
    fn a_log_lets_go_of_what_every_disk_holds() {
        let one = oleaph_consensus::NodeId::new(1);
        let entries = [1, 2, 3, 4, 5].map(|value| entry(1, value));
        let mut held = log(&entries);
        drop(held.shed(Index::new(5), one));
        assert_eq!(held.tail(), entries, "no other disk is known to hold any");
        held.spread(Index::new(4));
        held.spread(Index::new(3));
        assert_eq!(held.everywhere(), Index::new(4), "it goes no way back");
        drop(held.shed(Index::new(2), one));
        assert_eq!(held.tail(), entries, "fewer than stay");
        drop(held.shed(Index::new(3), one));
        assert_eq!(held.tail(), [entry(1, 4), entry(1, 5)], "no more than told");
        drop(held.shed(Index::new(5), one));
        assert_eq!(held.tail(), [entry(1, 5)], "nor than every disk holds");
        assert_eq!(held.start(), Index::new(4));
        assert_eq!(held.grew(), 5, "its machine has what went");
        assert_eq!(held.snapshotted(), Index::ZERO, "which is no snapshot");
        assert_eq!(held.compact(Index::new(3)), None, "a gap would follow");
        assert_eq!(held.compact(Index::new(6)), None, "past the end");
        assert_eq!(held.snapshotted(), Index::ZERO, "nor did it take one");
        drop(held.compact(Index::new(4)).unwrap());
        let (base, tail) = held.to_parts();
        assert_eq!(base.last(), Position::new(Index::new(4), Term::new(1)));
        assert_eq!(tail, [entry(1, 5)]);
        assert_eq!(held.snapshotted(), Index::new(4));
        assert_eq!(held.grew(), 1);
        assert_eq!(held.compact(Index::new(4)), None, "it has one there");
    }

    #[test]
    fn a_log_gives_back_the_room_of_what_it_lets_go() {
        let entries = vec![entry(1, 1); 1000];
        let mut held = log(&entries);
        held.spread(Index::new(990));
        drop(held.shed(Index::new(990), oleaph_consensus::NodeId::new(1)));
        assert_eq!(held.tail().len(), 10);
        assert!(held.entries.capacity() < 100, "{}", held.entries.capacity());
        assert!(held.entries.capacity() >= 20, "with room for as many more");
    }

    #[test]
    fn a_log_keeps_what_left_its_replica_out() {
        let (gone, stays) = (2, 1);
        let mut held = log(&[change(1, gone), change(1, stays), entry(1, 3)]);
        held.spread(Index::new(3));
        drop(held.shed(Index::new(3), oleaph_consensus::NodeId::new(gone)));
        assert_eq!(held.tail().len(), 3, "it needs that as it comes back");
        drop(held.shed(Index::new(3), oleaph_consensus::NodeId::new(stays)));
        assert_eq!(held.tail(), [], "the others do not");
    }

    #[test]
    fn a_snapshot_takes_the_place_of_the_first_entries() {
        let mut held = log(&[change(1, 7), entry(1, 2), entry(2, 3)]);
        drop(held.compact(Index::new(2)).unwrap());
        let (base, tail) = held.to_parts();
        assert_eq!(tail, vec![entry(2, 3)], "the entries after it");
        assert_eq!(
            base.last(),
            Position::new(Index::new(2), Term::new(1)),
            "it ends at the second entry"
        );
        assert_eq!(
            base.change().map(|(at, _)| at),
            Some(Index::new(1)),
            "and names the change at the first"
        );
        assert_eq!(held.last_index(), Index::new(3), "the log still ends at 3");
        assert_eq!(held.get(Index::new(2)), None, "the second is gone");
        assert_eq!(
            held.get(Index::new(3)),
            Some(&entry(2, 3)),
            "the third is not"
        );
        assert_eq!(
            held.term_at(Index::new(2)),
            Some(Term::new(1)),
            "the base's term"
        );
        assert_eq!(held.term_at(Index::new(1)), None, "nothing inside it");
        assert!(
            held.holds(Position::new(Index::new(1), Term::new(1))),
            "a committed entry inside it is held"
        );
        assert!(
            !held.holds(Position::new(Index::new(1), Term::new(9))),
            "but none of a later term than its end"
        );
        assert!(
            !held.holds(Position::new(Index::new(2), Term::new(9))),
            "its end is held only in its term"
        );
        assert_eq!(held.after(Index::ZERO), &[entry(2, 3)], "after it");
        assert_eq!(held.after(Index::new(2)), &[entry(2, 3)], "after its end");
        assert_eq!(
            held.last_change(Index::new(3)).map(|(at, _)| at),
            Some(Index::new(1)),
            "the snapshot's change is the last"
        );
        assert_eq!(held.last_change(Index::ZERO), None, "none before it");
        assert_eq!(held.compact(Index::new(2)), None, "held already");
        assert_eq!(held.compact(Index::new(4)), None, "past the end");
        drop(held.compact(Index::new(3)).unwrap());
        assert_eq!(
            held.last(),
            Position::new(Index::new(3), Term::new(2)),
            "an empty log ends at its snapshot"
        );
    }

    #[test]
    fn entries_inside_the_snapshot_are_held() {
        let mut held = log(&[entry(1, 1), entry(1, 2), entry(1, 3)]);
        drop(held.compact(Index::new(2)).unwrap());
        assert_eq!(
            held.merge(Index::new(1), &[entry(1, 2)]),
            Merged::Held,
            "all inside it"
        );
        assert_eq!(
            held.merge(
                Index::ZERO,
                &[entry(1, 1), entry(1, 2), entry(1, 3), entry(1, 4)]
            ),
            Merged::Took {
                keep: Index::new(3)
            },
            "the fourth is new"
        );
        assert_eq!(
            held.after(Index::ZERO),
            &[entry(1, 3), entry(1, 4)],
            "after the snapshot"
        );
        held.reset(Base::new(Position::new(Index::new(9), Term::new(4)), None));
        assert_eq!(
            held.last(),
            Position::new(Index::new(9), Term::new(4)),
            "the leader's snapshot is the whole log"
        );
        assert!(held.after(Index::ZERO).is_empty(), "with nothing after it");
    }

    #[test]
    fn a_stale_message_cuts_nothing() {
        let mut held = log(&[entry(1, 1), entry(1, 2)]);
        assert_eq!(
            held.merge(Index::ZERO, &[entry(1, 1)]),
            Merged::Held,
            "already held"
        );
        assert_eq!(held.last_index(), Index::new(2), "both entries stay");
    }

    #[test]
    fn what_differs_from_a_committed_entry_contradicts_the_log() {
        let mut held = log(&[entry(1, 1), entry(2, 2), entry(2, 3), entry(2, 4)]);
        drop(held.compact(Index::new(2)).unwrap());
        let contradicts =
            |prev, entries: &[Entry]| held.contradicts(Index::new(prev), entries, Index::new(3));
        assert!(contradicts(0, &[entry(3, 9)]), "before the end of the base");
        assert!(contradicts(1, &[entry(1, 9)]), "at its end");
        assert!(contradicts(2, &[entry(3, 9)]), "after it");
        assert!(!contradicts(3, &[entry(3, 9)]), "it knows of no commit");
        assert!(
            !contradicts(0, &[entry(1, 1), entry(2, 2), entry(2, 3), entry(3, 9)]),
            "all that is committed is the same"
        );
        assert!(!contradicts(1, &[]), "nothing");
    }

    #[test]
    fn a_conflict_cuts_the_log_there() {
        let mut held = log(&[entry(1, 1), entry(1, 2), entry(1, 3)]);
        let merged = held.merge(Index::new(1), &[entry(1, 2), entry(2, 9)]);
        assert_eq!(
            merged,
            Merged::Took {
                keep: Index::new(2)
            },
            "the third entry differs"
        );
        assert_eq!(
            held,
            log(&[entry(1, 1), entry(1, 2), entry(2, 9)]),
            "cut at the third"
        );
    }

    #[test]
    fn new_entries_extend_the_log() {
        let mut held = log(&[entry(1, 1)]);
        let merged = held.merge(Index::ZERO, &[entry(1, 1), entry(1, 2)]);
        assert_eq!(
            merged,
            Merged::Took {
                keep: Index::new(1)
            },
            "the second is new"
        );
        assert_eq!(
            held.last(),
            Position::new(Index::new(2), Term::new(1)),
            "two entries"
        );
        assert_eq!(
            held.after(Index::new(1)),
            &[entry(1, 2)],
            "the one after the first"
        );
        assert!(held.after(Index::new(5)).is_empty(), "nothing past the end");
        assert_eq!(
            held.term_at(Index::ZERO),
            Some(Term::ZERO),
            "term 0 before the start"
        );
        assert_eq!(held.term_at(Index::new(3)), None, "no term past the end");
    }
}
