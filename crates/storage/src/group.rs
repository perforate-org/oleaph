//! Keys grouped under a name: every key a name owns starts with the same
//! prefix, and the names fall into slots, which no shard splits.
//!
//! ```text
//! MARK | slot, 2 bytes | name, each 0x00 written 0x00 0xFF | 0x00 0x01 | rest
//! ```
//!
//! The slot is Redis Cluster's: CRC16 of the name, or of its hash tag
//! (the bytes between its first `{` and the first `}` after it, if any
//! lie between), modulo 16384 ([`Slot::of`]). The escape keeps no name's
//! prefix the start of another's, whatever bytes follow it, so the keys of
//! one name lie next to each other and apart from every other name's,
//! and the names of one slot lie next to each other. The Redis gateway
//! writes every key so: the name is a Redis key, and the rest says what
//! part of it the key holds, a string, a hash's head or one of its fields.
//! [`crate::KvState`] splits a shard only where a slot begins
//! ([`start`]), so a shard holds whole slots, as a node of a Redis
//! Cluster does, and the parts of a name stay on one shard. A key that
//! does not start with [`MARK`] belongs to no group.
//!
//! ```text
//! MARK | slot, 2 bytes | 0x00 0x00 | rest
//! ```
//!
//! A slot holds keys of its own too, which belong to no name
//! ([`reserved`]): they sort before its names, and move with it.
//!
//! The keys beside a partition of the space's graph lie past those of all
//! slots, and say where the partition itself is ([`beside`]): a shard holds
//! it whole, with all the keys beside it.
//!
//! ```text
//! MARK | 0xFE | partition, 4 bytes | rest
//! ```
//!
//! An app's area holds plots, which no shard splits either:
//!
//! ```text
//! app/<name>/ | PLOT | plot key, each 0x00 written 0x00 0xFF | 0x00 0x01 | rest
//! ```
//!
//! The keys of one plot lie next to each other, so a call that names one
//! plot ([`plot`]) finds them all on one shard, however the app's keys
//! spread over its space. A shard splits before a plot or past it
//! ([`whole`]), never inside.
//!
//! ```
//! use oleaph_storage::group::{self, Slot};
//!
//! let field = group::key(b"player:1", b"fgold");
//! let slot = Slot::of(b"player:1");
//! assert_eq!(group::start(&field), Some(slot.start().as_slice()));
//! assert_eq!(group::slot(&field), Some(slot));
//! assert_eq!(group::split(&field), Some((b"player:1".to_vec(), b"fgold".as_slice())));
//! assert_eq!(group::start(b"plain"), None);
//! ```

use std::borrow::Cow;
use std::cmp::Ordering;
use std::ops::{Range, RangeInclusive};

use lara_graph::NodeLabel;
use oleaph_data::{Beside, NodeId, together};
use oleaph_graph::{GlobalVertexId, Roster, Vgp};

use crate::{Span, Spans};

/// The first byte of every grouped key.
pub const MARK: u8 = 0xFF;

/// What the key of the graph's names holds past its slot, and what that is
/// the slot of.
const CATALOG: &[u8] = b"catalog";

/// What the key of the numbers of a sequence holds past its slot, before what
/// tells it from others: the slot is that of both.
const NUMBERS: &[u8] = b"numbers";

/// As [`CATALOG`], of how far its tables and indexes are.
const NEWEST: &[u8] = b"catalog/mark";

/// As [`CATALOG`], of who sees what of the graph.
const GRANTS: &[u8] = b"grants";

/// What the key of a request that was done holds past its slot, before the id
/// that it goes by.
const DONE: &[u8] = b"done";

/// What the key that says that someone signed out holds past its slot, before the
/// digest of the word that they were signed in by.
const SIGNED_OUT: &[u8] = b"signed out";

/// What the keys that say who holds a lock begin with past their slot, which
/// is that of the lock, and the ones that say that a holder is still there,
/// each in its own slot.
const LOCKS: &[u8] = b"lock";
const HOLDERS: &[u8] = b"holder";

/// Follows [`MARK`] in the keys beside a partition, past every slot.
const PARTITIONS: u8 = 0xFE;

/// What those of them that queries keep begin with past the partition, as
/// `oleaph-data` lays them out: the records of nodes and of edges, the mark of
/// the indexes, the entries of those of each node's edges, and which nodes
/// they have the words of.
const BESIDE: [u8; 5] = [b'R', b'E', INDEXES, ENTRIES, WORDED];

const INDEXES: u8 = b'I';
const ENTRIES: u8 = b'X';

/// What tells that a node has a text whose words an index has.
const WORDED: u8 = b'W';

/// What the entries of indexes begin with, past the last partition.
const INDEXED: [u8; 3] = [MARK, 0xFF, b'X'];

/// What the keys of every app's area begin with.
pub(crate) const APPS: &[u8] = b"app/";

/// The key of the apps installed in an area of a shard
/// ([`Prefix`](crate::Prefix)), as the area knows it: before the areas of all
/// of them.
pub(crate) const INSTALLED: &[u8] = b"app.";

/// The key of what the bodies of those apps are made of, right after it.
pub(crate) const MADE_OF: &[u8] = b"app.parts";

/// The key of who may put versions of those apps without a writer's key.
pub(crate) const PUBLISHERS: &[u8] = b"app.publishers";

/// The key of how far the new versions of those apps are that some people get
/// first.
pub(crate) const ROLLOUTS: &[u8] = b"app.rollouts";

/// What the keys that tell which versions those apps were given begin with.
pub(crate) const HISTORY: &[u8] = b"app.history/";

/// What the keys that say which messages those apps took begin with
/// ([`Receipts`](crate::command::kept::Receipts)).
pub(crate) const TAKEN: &[u8] = b"app.took/";

/// What the keys that say which calls of daemons those apps ran begin with
/// ([`Turns`](crate::command::kept::Turns)).
pub(crate) const HEARD: &[u8] = b"app.heard/";

/// What the keys of the timers that those apps set begin with
/// ([`Timer`](crate::Timer)).
pub(crate) const TIMERS: &[u8] = b"app.timers/";

/// What the keys of the requests that those apps await answers to begin with
/// ([`Inquiry`](crate::Inquiry)).
pub(crate) const ASKED: &[u8] = b"app.asked/";

/// What the keys of the mails that those apps sent daemons, and await answers
/// to, begin with ([`Posting`](crate::Posting)).
pub(crate) const MAILS: &[u8] = b"app.mails/";

/// What the keys that say which mail to a daemon was the last begin with,
/// before the daemon's name.
pub(crate) const MAILED: &[u8] = b"app.mailed/";

/// Whether the shard alone writes `key`, one of an area, of its apps as a whole.
pub(crate) fn is_of_all_apps(key: &[u8]) -> bool {
    let starts = |with: &[u8]| key.starts_with(with);
    [INSTALLED, MADE_OF, PUBLISHERS, ROLLOUTS].contains(&key)
        || [HISTORY, TAKEN, HEARD, TIMERS, ASKED, MAILS, MAILED]
            .into_iter()
            .any(starts)
}

/// What ends the key that says that an app's setup ran, in place of the `/`
/// that ends its area: the byte before that, which no app's name holds.
const SET_UP: u8 = b'.';

/// The first byte of a key of an app's area that belongs to a plot,
/// after the area.
pub const PLOT: u8 = 0xFF;

/// What the keys of an app's area begin with, after the area, that say which
/// words it gave on whom a key speaks for: a byte that no text holds, below
/// that of plots.
const WORDS: &[u8] = b"\xFEword/";

/// The key, within the area of an app that signs people in, that says whether it
/// gave the word that it [names](oleaph_crypto::Said::name) `name`.
#[must_use]
pub fn word(name: &[u8; 32]) -> Vec<u8> {
    [WORDS, name].concat()
}

/// The bytes of the mark and the slot, before the name.
const SLOTTED: usize = 3;

/// The bytes of the marks and the partition, before what lies beside it.
const PARTITIONED: usize = 6;

/// Starts an escape or the end of the name.
const ZERO: u8 = 0x00;

/// Follows a 0x00 that is part of the name.
const ESCAPED: u8 = 0xFF;

/// Follows the 0x00 that ends the name: below [`ESCAPED`] and every byte
/// a name goes on with, so a name sorts before the names it starts.
const ENDED: u8 = 0x01;

/// Follows the 0x00 that starts a key a slot holds of its own: below
/// [`ENDED`], so such keys sort before every name of the slot.
const OWN: u8 = 0x00;

/// A slot of Redis Cluster's: where a name falls among the 16384 of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Slot(u16);

impl Slot {
    /// How many slots there are.
    pub const COUNT: u16 = 16_384;

    /// The first slot.
    pub const FIRST: Self = Self(0);

    /// The last slot.
    pub const LAST: Self = Self(Self::COUNT - 1);

    /// The slot `name` falls in: CRC16 (XMODEM) of its hash tag, or of
    /// the whole name when it has none, modulo [`Self::COUNT`].
    #[must_use]
    pub fn of(name: &[u8]) -> Self {
        Self(crc16(tag(name)) % Self::COUNT)
    }

    /// Slot `number`; `None` past the last.
    #[must_use]
    pub const fn new(number: u16) -> Option<Self> {
        if number < Self::COUNT {
            Some(Self(number))
        } else {
            None
        }
    }

    /// Its number.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }

    /// The prefix every key of the slot starts with, where a shard may
    /// split.
    #[must_use]
    pub const fn start(self) -> [u8; 3] {
        let [high, low] = self.0.to_be_bytes();
        [MARK, high, low]
    }
}

/// Where the keys beside graph partition `vgp` begin, which tells what shard
/// holds it, and where one may split.
#[must_use]
pub const fn beside(vgp: Vgp) -> [u8; 6] {
    let [a, b, c, d] = vgp.get().to_be_bytes();
    [MARK, PARTITIONS, a, b, c, d]
}

/// The partition that `key` lies beside, if it lies beside one.
#[must_use]
pub fn partition(key: &[u8]) -> Option<Vgp> {
    let [MARK, PARTITIONS, a, b, c, d, ..] = key else {
        return None;
    };
    let vgp = Vgp::new(u32::from_be_bytes([*a, *b, *c, *d]));
    (vgp <= Vgp::PAST).then_some(vgp)
}

/// Whether a shard of `held` holds graph partition `vgp`, as it holds the
/// keys beside it.
#[must_use]
pub fn holds_partition(held: &Spans, vgp: Vgp) -> bool {
    vgp.is_one() && held.contains(&beside(vgp))
}

/// Whether a shard of `held` holds every graph partition from one to
/// another, as [`holds_partition`] says of one, in one span.
#[must_use]
pub fn holds_partitions(held: &Spans, vgps: &RangeInclusive<Vgp>) -> bool {
    let ends = [vgps.start(), vgps.end()];
    ends.iter().all(|vgp| vgp.is_one())
        && held
            .iter()
            .any(|span| ends.iter().all(|vgp| span.contains(&beside(**vgp))))
}

/// The graph partitions that a shard of `span` holds, the first to the last;
/// `None` when it holds none.
#[must_use]
pub fn partitions(span: &Span) -> Option<RangeInclusive<Vgp>> {
    let at = |number| beside(Vgp::new(number));
    let run = run_where(
        Vgp::COUNT,
        |number| span.start() <= at(number).as_slice(),
        |number| span.contains(&at(number)),
    );
    run.map(|(first, last)| Vgp::new(first)..=Vgp::new(last))
}

/// Whether a shard of `span` holds any graph partition from one to another.
pub(crate) fn meets(span: &Span, vgps: &RangeInclusive<Vgp>) -> bool {
    partitions(span).is_some_and(|held| held.start() <= vgps.end() && vgps.start() <= held.end())
}

/// Whether a shard of `held` holds every graph partition that `part` changes
/// or read.
#[must_use]
pub fn holds_reached(held: &Spans, part: &oleaph_graph::EdgeIntents) -> bool {
    part.reached().all(|vgps| holds_partitions(held, &vgps))
}

/// The slots a span of keys holds whole: those whose keys begin in it, as
/// the slots of a shard that splits only where slots begin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slots {
    first: Slot,
    last: Slot,
}

impl Slots {
    /// The slots whose keys begin in `span`, the first to the last;
    /// `None` when none does.
    #[must_use]
    pub fn of(span: &Span) -> Option<Self> {
        let at = |number| Slot::new(u16::try_from(number).ok()?);
        let start = |number| at(number).map(Slot::start);
        let (first, last) = run_where(
            u32::from(Slot::COUNT),
            |number| start(number).is_some_and(|start| span.start() <= start.as_slice()),
            |number| start(number).is_some_and(|start| span.contains(&start)),
        )?;
        Some(Self {
            first: at(first)?,
            last: at(last)?,
        })
    }

    /// The first.
    #[must_use]
    pub const fn first(&self) -> Slot {
        self.first
    }

    /// The last.
    #[must_use]
    pub const fn last(&self) -> Slot {
        self.last
    }

    /// Whether it holds `slot`.
    #[must_use]
    pub fn contains(&self, slot: Slot) -> bool {
        self.first <= slot && slot <= self.last
    }
}

/// The first and the last of the numbers below `count` that lie in a span,
/// those from some one on being past its start, as `begun` says, and those of
/// them up to another `within` it; `None` when none does.
fn run_where(
    count: u32,
    begun: impl Fn(u32) -> bool,
    within: impl Fn(u32) -> bool,
) -> Option<(u32, u32)> {
    let first = first_where(0..count, begun);
    let past = first_where(first..count, |number| !within(number));
    let last = past.checked_sub(1)?;
    (first <= last).then_some((first, last))
}

/// The first of `numbers` that `holds` holds for, where it holds for every
/// one after it as well, or their end.
fn first_where(numbers: Range<u32>, holds: impl Fn(u32) -> bool) -> u32 {
    let mut left = numbers;
    loop {
        if left.is_empty() {
            return left.start;
        }
        let middle = left.start.midpoint(left.end);
        if holds(middle) {
            left.end = middle;
        } else {
            left.start = middle.saturating_add(1);
        }
    }
}

impl std::fmt::Display for Slot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// The bytes of `name` its slot is drawn from: its hash tag if it has
/// one, the whole name otherwise.
fn tag(name: &[u8]) -> &[u8] {
    let Some(open) = name.iter().position(|&byte| byte == b'{') else {
        return name;
    };
    let Some(after) = name.get(open.saturating_add(1)..) else {
        return name;
    };
    match after.iter().position(|&byte| byte == b'}') {
        Some(0) | None => name,
        Some(close) => after.get(..close).unwrap_or(name),
    }
}

/// CRC16 as Redis Cluster takes it: XMODEM, polynomial 0x1021, from zero.
fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0_u16, |crc, &byte| {
        (0..8).fold(crc ^ (u16::from(byte) << 8), |crc, _| {
            if crc & 0x8000 == 0 {
                crc << 1
            } else {
                (crc << 1) ^ 0x1021
            }
        })
    })
}

/// The prefix every key of `name` starts with: [`MARK`], its slot, the
/// name escaped, and its end.
#[must_use]
pub fn prefix(name: &[u8]) -> Vec<u8> {
    // Room for the mark, the slot and the end; a name with zeros grows it.
    let mut out = Vec::with_capacity(name.len().saturating_add(5));
    out.extend_from_slice(&Slot::of(name).start());
    escape(&mut out, name);
    out
}

/// The prefix, within an app's area, of every key of the plot `key`:
/// [`PLOT`], the key escaped, and its end. The keys an app's call names
/// from there lie on one shard.
#[must_use]
pub fn plot(key: &[u8]) -> Vec<u8> {
    // Room for the mark and the end; a key with zeros grows it.
    let mut out = Vec::with_capacity(key.len().saturating_add(3));
    out.push(PLOT);
    escape(&mut out, key);
    out
}

/// Appends `name` with each 0x00 escaped, and its end.
fn escape(out: &mut Vec<u8>, name: &[u8]) {
    for &byte in name {
        out.push(byte);
        if byte == ZERO {
            out.push(ESCAPED);
        }
    }
    out.extend_from_slice(&[ZERO, ENDED]);
}

/// The first key after every key of `name`.
#[must_use]
pub fn end(name: &[u8]) -> Vec<u8> {
    past(&prefix(name))
}

/// The first key after every key that begins with `begun`; empty when there
/// is none.
#[must_use]
pub fn past(begun: &[u8]) -> Vec<u8> {
    let mut out = begun.to_vec();
    while let Some(last) = out.pop() {
        if let Some(next) = last.checked_add(1) {
            out.push(next);
            break;
        }
    }
    out
}

/// The key of `name` that holds `rest`.
#[must_use]
pub fn key(name: &[u8], rest: &[u8]) -> Vec<u8> {
    let mut out = prefix(name);
    out.extend_from_slice(rest);
    out
}

/// The key `slot` holds of its own, belonging to no name, that holds
/// `rest`.
#[must_use]
pub fn reserved(slot: Slot, rest: &[u8]) -> Vec<u8> {
    let mut out = slot.start().to_vec();
    out.extend_from_slice(&[ZERO, OWN]);
    out.extend_from_slice(rest);
    out
}

/// The vertices of a space that carry `label`, or all of them without
/// one: the first page of them.
#[must_use]
pub const fn roster(label: Option<NodeLabel>) -> Roster {
    Roster::new(label, Vgp::FIRST..=Vgp::LAST, Roster::MOST)
}

/// The key a space keeps the names of its graph's labels and properties
/// under.
#[must_use]
pub fn catalog() -> Vec<u8> {
    reserved(Slot::of(CATALOG), CATALOG)
}

/// The key a space keeps the mark of the newest [`catalog`] under.
///
/// It changes with the tables and the indexes alone, not as names are learnt:
/// whoever goes by these has to hear of nothing else. It lies where the
/// catalog does, so that one write changes both.
#[must_use]
pub fn newest_mark() -> Vec<u8> {
    reserved(Slot::of(CATALOG), NEWEST)
}

/// The key a space keeps under who sees what of its graph. It does not
/// lie [beside the graph](is_beside_graph): whoever is let at that is not to
/// say, or to learn, who else sees what.
#[must_use]
pub fn grants() -> Vec<u8> {
    reserved(Slot::of(GRANTS), GRANTS)
}

/// The key a space keeps under what it answered to a request that it is
/// not to do twice, which `id` tells from all others.
///
/// As little as
/// [who sees what](grants) does it lie beside the graph: it tells what
/// somebody else was told.
#[must_use]
pub fn done(id: &[u8]) -> Vec<u8> {
    reserved(Slot::of(id), &[DONE, id].concat())
}

/// The key under which a space keeps that whoever is signed in by the word of an
/// app whose digest is `word` signed out of it.
#[must_use]
pub fn signed_out(word: &[u8; 32]) -> Vec<u8> {
    reserved(Slot::of(word), &[SIGNED_OUT, word].concat())
}

/// What the keys begin with under which a space keeps who holds `lock`,
/// all of which lie on one shard. The names of locks are of one length.
#[must_use]
pub fn lock(lock: &[u8]) -> Vec<u8> {
    reserved(Slot::of(lock), &[LOCKS, lock].concat())
}

/// The key a space keeps under that `holder`, who may hold locks, is still
/// there.
#[must_use]
pub fn holder(holder: &[u8]) -> Vec<u8> {
    reserved(Slot::of(holder), &[HOLDERS, holder].concat())
}

/// The key a space keeps how many numbers of `sequence` were given under,
/// by what tells it from others.
#[must_use]
pub fn numbers(sequence: &[u8]) -> Vec<u8> {
    let name = [NUMBERS, sequence].concat();
    reserved(Slot::of(&name), &name)
}

/// Whether `key` is one that [`numbers`] gives.
fn is_numbers(key: &[u8]) -> bool {
    let name = key
        .get(SLOTTED..)
        .and_then(|own| own.strip_prefix(&[ZERO, OWN]));
    let sequence = name.and_then(|name| name.strip_prefix(NUMBERS));
    sequence.is_some_and(|sequence| key == numbers(sequence))
}

/// Whether `key` is one that a space keeps beside its graph.
///
/// That is the record of a node or an edge, the mark of a partition's indexes,
/// the names of the labels and the properties and their mark, how many numbers were given to
/// rows, or an entry of an index.
#[must_use]
pub fn is_beside_graph(key: &[u8]) -> bool {
    let kind = key.get(PARTITIONED);
    (partition(key).is_some() && kind.is_some_and(|kind| BESIDE.contains(kind)))
        || key.starts_with(&INDEXED)
        || key == catalog()
        || key == newest_mark()
        || is_numbers(key)
}

/// The key of the record of `vertex`: what it has under the properties that its
/// graph does not keep.
#[must_use]
pub fn record(vertex: GlobalVertexId) -> Vec<u8> {
    Beside::records().key(node(vertex))
}

/// The key of the record of the edge that leaves `from` by this `number`: what
/// it has under its properties.
#[must_use]
pub fn edge_record(from: GlobalVertexId, number: u64) -> Vec<u8> {
    oleaph_data::edge_record_key(node(from), number)
}

/// `vertex`, as the keys beside a graph name it.
const fn node(vertex: GlobalVertexId) -> NodeId {
    let [_, _, _, _, node @ ..] = vertex.to_bits().to_be_bytes();
    NodeId::new(vertex.vgp().get(), u32::from_be_bytes(node))
}

/// The vertex whose record `key` is of, if it is of one.
#[must_use]
pub fn recorded(key: &[u8]) -> Option<GlobalVertexId> {
    vertex(Beside::records().read_key(key).ok()?)
}

/// The vertex that the edge leaves whose record `key` is of, if it is of one,
/// and the number that tells it from the others that do.
#[must_use]
pub fn recorded_edge(key: &[u8]) -> Option<(GlobalVertexId, u64)> {
    let (from, number) = oleaph_data::edge_recorded(key)?;
    Some((vertex(from)?, number))
}

/// The vertex that is `node`, if there can be one.
fn vertex(node: NodeId) -> Option<GlobalVertexId> {
    GlobalVertexId::from_bits((u64::from(node.partition()) << 32) | u64::from(node.index()))
}

/// Whether `key` is one of those that indexes of the graph are made of, which
/// say nothing that the graph and its records do not.
#[must_use]
pub fn is_of_an_index(key: &[u8]) -> bool {
    let kind = key.get(PARTITIONED).filter(|_| partition(key).is_some());
    key.starts_with(&INDEXED) || kind.is_some_and(|kind| [INDEXES, ENTRIES, WORDED].contains(kind))
}

/// Whether `key` tells that a node has a text whose words an index has.
#[must_use]
pub fn tells_words(key: &[u8]) -> bool {
    partition(key).is_some() && key.get(PARTITIONED) == Some(&WORDED)
}

/// Where to look on, from `key`, for the next that [tells of
/// words](tells_words).
///
/// That is `key` itself among those of its partition, or before the first of
/// its partition or of the next. `None` when there is no other partition.
#[must_use]
pub fn toward_words(key: &[u8]) -> Option<Vec<u8>> {
    let words = |vgp: Vgp| {
        let mut begun = beside(vgp).to_vec();
        begun.push(WORDED);
        begun
    };
    let Some(told) = key.strip_prefix(&[MARK, PARTITIONS]) else {
        return Some(words(Vgp::FIRST)).filter(|first| key.cmp(first).is_lt());
    };
    let mut number = [0; 4];
    for (to, from) in number.iter_mut().zip(told) {
        *to = *from;
    }
    let own = Some(Vgp::new(u32::from_be_bytes(number))).filter(|vgp| vgp.is_one())?;
    let begun = words(own);
    match key.cmp(begun.as_slice()) {
        Ordering::Less => Some(begun),
        Ordering::Equal | Ordering::Greater if key.starts_with(&begun) => Some(key.to_vec()),
        Ordering::Equal | Ordering::Greater => own.next().map(words),
    }
}

/// Whether `key` tells of a space's graph.
///
/// It lies [beside
/// it](is_beside_graph), says [who sees what](grants) of it, or [what someone
/// was answered](done). What reads
/// keys for people who may not see all of the graph passes these by.
#[must_use]
pub fn tells_of_graph(key: &[u8]) -> bool {
    let is_done = || matches!(key, [MARK, _, _, ZERO, OWN, rest @ ..] if rest.starts_with(DONE));
    key.first() == Some(&MARK) && (is_beside_graph(key) || key == grants() || is_done())
}

/// Whether `key` is one that a space keeps things under for itself: no program
/// wrote it, nor asks for it by that.
#[must_use]
pub fn is_own(key: &[u8]) -> bool {
    let is_reserved = matches!(key, [MARK, _, _, ZERO, OWN, ..]) && partition(key).is_none();
    is_reserved || is_beside_graph(key) || is_of_all_apps(key) || is_set_up(key)
}

/// Where the slot of `key` begins ([`Slot::start`]), the place before
/// which a shard may split; `None` for a key that belongs to no group.
#[must_use]
pub fn start(key: &[u8]) -> Option<&[u8]> {
    slotted(key)?;
    key.get(..SLOTTED)
}

/// Keys that a shard never splits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Whole<'k> {
    start: Cow<'k, [u8]>,
    end: Vec<u8>,
}

impl<'k> Whole<'k> {
    /// The first place that is theirs, before which a shard may split.
    #[must_use]
    pub fn start(&self) -> &[u8] {
        &self.start
    }

    /// The same as [`start`](Self::start), to keep.
    #[must_use]
    pub fn into_start(self) -> Cow<'k, [u8]> {
        self.start
    }

    /// The first place past them; empty when there is none.
    #[must_use]
    pub fn end(&self) -> &[u8] {
        &self.end
    }

    /// All that begin with `start`.
    fn under(start: &'k [u8]) -> Self {
        let end = past(start);
        Self {
            start: Cow::Borrowed(start),
            end,
        }
    }
}

/// The keys that stay whole with `key`, and `None` when it may leave any.
///
/// They are those of its slot, its graph partition or its plot, or as many pages
/// of a volume, a journal or a queue as lie [together]. The first key an app's area may hold stays with the one before it that says
/// that the app's setup ran.
#[must_use]
pub fn whole(key: &[u8]) -> Option<Whole<'_>> {
    let beside = || partition(key).and_then(|_vgp| key.get(..PARTITIONED));
    let area = || {
        key.strip_suffix(b"/")
            .filter(|_| area_end(key) == Some(key.len()))
    };
    let begun = start(key)
        .or_else(beside)
        .or_else(|| plotted(key))
        .or_else(area);
    begun.map(Whole::under).or_else(|| pages(key))
}

/// The pages that stay whole with `key`, if it is that of one in an app's area.
fn pages(key: &[u8]) -> Option<Whole<'_>> {
    let (area, known) = key.split_at_checked(area_end(key)?)?;
    let pages = together(known)?;
    Some(Whole {
        start: Cow::Owned([area, pages.start()].concat()),
        end: [area, pages.end()?].concat(),
    })
}

/// The key that says that the setup of `app` ran.
///
/// It holds the number of the format up to which every change did what it does
/// once. It lies right before the app's area, where no app's keys are, so that
/// it goes to another shard with the first of them.
#[must_use]
pub fn setup_of(app: &str) -> Vec<u8> {
    [APPS, app.as_bytes(), &[SET_UP]].concat()
}

/// Whether `key` says that the setup of an app ran: no one but the shard
/// writes it.
pub(crate) fn is_set_up(key: &[u8]) -> bool {
    key.starts_with(APPS) && key.ends_with(&[SET_UP]) && area_end(key).is_none()
}

/// Whether `key` may be one that only an app writes, or the shard for one, if
/// there is such an app: every such key is.
pub(crate) fn is_near_apps(key: &[u8]) -> bool {
    key.starts_with(APPS) || is_of_all_apps(key)
}

/// The prefix of the plot of `key` in an app's area, through its end.
fn plotted(key: &[u8]) -> Option<&[u8]> {
    let area = area_end(key)?;
    let (&PLOT, _) = key.get(area..)?.split_first()? else {
        return None;
    };
    let end = escaped_end(key, area.checked_add(1)?)?;
    key.get(..end.checked_add(2)?)
}

/// Where the area of the app `key` lies in ends, past its `/`, if it
/// lies in one.
pub(crate) fn area_end(key: &[u8]) -> Option<usize> {
    let rest = key.strip_prefix(APPS)?;
    APPS.len()
        .checked_add(rest.iter().position(|byte| *byte == b'/')?)?
        .checked_add(1)
}

/// The slot of `key`; `None` for a key that belongs to no group.
#[must_use]
pub fn slot(key: &[u8]) -> Option<Slot> {
    slotted(key)?;
    match key {
        [MARK, high, low, ..] => Some(Slot(u16::from_be_bytes([*high, *low]))),
        _ => None,
    }
}

/// The name `key` belongs to, and the rest of it; `None` for a key that
/// belongs to no group.
#[must_use]
pub fn split(key: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let end = name_end(key)?;
    let escaped = key.get(SLOTTED..end)?;
    let mut name = Vec::with_capacity(escaped.len());
    let mut bytes = escaped.iter();
    while let Some(&byte) = bytes.next() {
        name.push(byte);
        if byte == ZERO {
            // `name_end` saw the escape that follows.
            let _escape = bytes.next();
        }
    }
    Some((name, key.get(end.checked_add(2)?..)?))
}

/// Whether `key` is a slot's: a name's, or the slot's own.
fn slotted(key: &[u8]) -> Option<()> {
    if let [MARK, high, low, ZERO, OWN, ..] = key {
        let _slot = Slot::new(u16::from_be_bytes([*high, *low]))?;
        return Some(());
    }
    name_end(key).map(|_end| ())
}

/// Where the name of `key` ends: the place of the 0x00 that ends it.
fn name_end(key: &[u8]) -> Option<usize> {
    let [MARK, high, low, ..] = key else {
        return None;
    };
    // A slot past the last is no slot's.
    let _slot = Slot::new(u16::from_be_bytes([*high, *low]))?;
    escaped_end(key, SLOTTED)
}

/// Where the escaped name that begins at `at` in `key` ends: the place
/// of the 0x00 that ends it.
fn escaped_end(key: &[u8], mut at: usize) -> Option<usize> {
    // Each turn moves past a byte of the name, or two for an escape.
    for _ in 0..key.len() {
        match (key.get(at)?, key.get(at.checked_add(1)?)?) {
            (&ZERO, &ESCAPED) => at = at.checked_add(2)?,
            (&ZERO, &ENDED) => return Some(at),
            (&ZERO, _) => return None,
            _ => at = at.checked_add(1)?,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use oleaph_data::{Map, Path, Standard, TOGETHER};
    use proptest::prelude::*;

    use super::{
        MARK, PLOT, Slot, Slots, Whole, end, is_near_apps, key, past, plot, prefix, slot, split,
        start, whole,
    };
    use crate::{End, Span};

    /// The mark and the slot of `name`, as its keys start.
    fn slotted(name: &[u8]) -> Vec<u8> {
        Slot::of(name).start().to_vec()
    }

    #[test]
    fn a_lock_and_its_holder_have_keys_of_their_own() {
        let (lock, holder) = (super::lock(b"one"), super::holder(b"one"));
        assert_eq!(slot(&lock), Some(Slot::of(b"one")));
        assert_eq!(slot(&holder), slot(&lock));
        assert_ne!(lock, holder);
        assert!(lock.ends_with(b"one") && holder.ends_with(b"one"));
        assert!(!super::tells_of_graph(&lock) && !super::tells_of_graph(&holder));
    }

    #[test]
    fn a_span_meets_the_partitions_whose_keys_begin_in_it() {
        let at = |vgp| super::beside(super::Vgp::new(vgp));
        let span = Span::new(at(10), End::Before(at(20).into())).unwrap();
        let vgps = |first, last| super::Vgp::new(first)..=super::Vgp::new(last);
        for (first, last) in [(10, 10), (19, 19), (3, 10), (19, 30), (3, 30), (12, 13)] {
            assert!(super::meets(&span, &vgps(first, last)), "{first} to {last}");
        }
        for (first, last) in [(3, 9), (20, 30)] {
            assert!(
                !super::meets(&span, &vgps(first, last)),
                "{first} to {last}"
            );
        }
        let none = Span::new("a", End::Before("b".into())).unwrap();
        assert!(!super::meets(&none, &vgps(0, 30)), "none begins there");
    }

    #[test]
    fn who_sees_what_lies_in_a_slot_apart_from_the_graph() {
        let grants = super::grants();
        assert_eq!(slot(&grants), Some(Slot::of(super::GRANTS)));
        assert_ne!(grants, super::catalog());
        assert!(!super::is_beside_graph(&grants));
        assert!(super::tells_of_graph(&grants));
        let done = super::done(&[7; 20]);
        assert!(!super::is_beside_graph(&done));
        assert!(super::tells_of_graph(&done));
        assert_ne!(done, super::done(&[8; 20]));
        assert_eq!(slot(&done), Some(Slot::of(&[7; 20])));
    }

    #[test]
    fn only_records_marks_names_and_indexes_lie_beside_the_graph() {
        let own = |rest: &[u8]| [&super::beside(super::Vgp::new(7)), rest].concat();
        for rest in [b"R\0".as_slice(), b"E\0", b"I", b"X\0", b"W\0"] {
            assert!(super::is_beside_graph(&own(rest)), "{rest:?}");
            assert!(super::tells_of_graph(&own(rest)), "{rest:?}");
        }
        assert!(super::is_beside_graph(&super::catalog()));
        let mark = super::newest_mark();
        assert_eq!(slot(&mark), slot(&super::catalog()), "one write is of both");
        assert!(mark != super::catalog() && mark.first() == Some(&MARK));
        let numbers = super::numbers(b"s");
        assert!(super::is_beside_graph(&numbers));
        assert!(super::is_beside_graph(&[MARK, 0xFF, b'X', 1]));
        let past = [MARK, 0xFE, 0xFF, 0, 0, 0, b'R'];
        for key in [
            own(b"Y"),
            own(b""),
            own(b"catalog"),
            super::reserved(Slot::new(7).unwrap(), b"R\0"),
            super::grants(),
            key(b"R", b"R"),
            [&super::catalog()[..], b"s"].concat(),
            [&numbers[..], b"s"].concat(),
            past.to_vec(),
            vec![MARK, 0xFF, b'Y'],
            b"app/shop/R".to_vec(),
        ] {
            assert!(!super::is_beside_graph(&key), "{key:?}");
            assert_eq!(super::tells_of_graph(&key), key == super::grants());
        }
    }

    #[test]
    fn what_apps_alone_may_write_is_near_them() {
        for key in [
            "app.",
            "app.parts",
            "app.rollouts",
            "app/shop",
            "app/shop/x",
        ] {
            assert!(is_near_apps(key.as_bytes()), "{key}");
        }
        for key in ["", "app", "apple", "x/app/shop/x"] {
            assert!(!is_near_apps(key.as_bytes()), "{key}");
        }
    }

    #[test]
    fn a_plot_of_an_apps_area_is_whole_through_its_end() {
        let plotted = [b"app/shop/".as_slice(), &plot(b"c\x00t"), b"rest"].concat();
        assert_eq!(plot(b"c\x00t"), [PLOT, b'c', 0, 0xFF, b't', 0, 1]);
        let begins = |key: &[u8]| Some(whole(key)?.into_start().into_owned());
        let area = [b"app/shop/".as_slice(), &plot(b"c\x00t")].concat();
        assert_eq!(whole(&plotted), Some(Whole::under(&area)));
        assert_eq!(whole(&plotted).unwrap().end(), past(&area));
        assert_eq!(start(&plotted), None, "no slot's");
        let name = key(b"n", b"x");
        assert_eq!(begins(&name).as_deref(), start(&name), "a slot's");
        assert_eq!(whole(b"app/shop/plain"), None, "not in a plot");
        assert_eq!(whole(b"app/shop"), None, "no area");
        let setup = begins(b"app/shop/");
        assert_eq!(setup.as_deref(), Some(&b"app/shop"[..]), "its first");
        assert_eq!(whole(b"app/shop/a/"), None, "one of its own");
        let text: Map<u32, ()> = Path::named("text").holding(Standard::Volume);
        let page = |page| [b"app/shop/", text.key(&page).as_slice()].concat();
        let pages = [b"app/shop/", text.prefix()].concat();
        let (beside, next) = (whole(&pages), page(TOGETHER));
        let first = beside.expect("what lies beside its pages");
        assert_eq!((first.start(), first.end()), (&pages[..], &next[..]));
        assert_eq!(whole(&page(TOGETHER - 1)).as_ref(), Some(&first));
        let within = page(TOGETHER + 7);
        let later = whole(&within).expect("a later one");
        let end = page(2 * TOGETHER);
        assert_eq!((later.start(), later.end()), (&next[..], &end[..]));
        assert_eq!(whole(&text.key(&7)), None, "in no app's area");
        assert_eq!(whole(b"apps/shop/\xFFa\x00\x01"), None, "no app's area");
        assert_eq!(whole(b"app/shop/\xFFa\x00"), None, "a plot never ended");
        assert_eq!(
            whole(b"app/shop/\xFFa\x00\x02"),
            None,
            "a zero escaped wrong"
        );
        assert!(
            plot(b"a") < plot(b"a\x00"),
            "a plot sorts before those it starts"
        );
        assert!(
            plot(b"a\x00") < plot(b"b"),
            "and its keys before the next plot"
        );
    }

    #[test]
    fn a_slot_holds_keys_of_its_own_before_its_names() {
        let slot = Slot::of(b"k");
        let own = super::reserved(slot, b"x");
        assert_eq!(own, [MARK, 0x1D, 0xCD, 0, 0, b'x']);
        assert_eq!(start(&own), Some(slot.start().as_slice()));
        assert_eq!(super::slot(&own), Some(slot));
        assert_eq!(split(&own), None, "no name's");
        assert!(own < prefix(b"k"), "before the names of the slot");
        assert!(super::reserved(Slot::FIRST, b"\xFF") < prefix(b""));
        assert!(own.as_slice() > slot.start().as_slice());
        let past = [MARK, 0xFF, 0xFF, 0, 0];
        assert_eq!(start(&past), None, "no slot's");
    }

    #[test]
    fn a_name_is_slotted_escaped_and_ended() {
        let mut expected = slotted(b"a\0b");
        expected.extend_from_slice(&[b'a', 0, 0xFF, b'b', 0, 1]);
        assert_eq!(prefix(b"a\0b"), expected);
        let mut empty = slotted(b"");
        empty.extend_from_slice(&[0, 1]);
        assert_eq!(prefix(b""), empty);
        assert_eq!(Slot::of(b"k").start(), [MARK, 0x1D, 0xCD]);
        assert_eq!(key(b"k", b"s"), [MARK, 0x1D, 0xCD, b'k', 0, 1, b's']);
    }

    #[test]
    fn slots_are_redis_clusters() {
        // Redis's own examples: CRC16("123456789") is 0x31C3.
        assert_eq!(super::crc16(b"123456789"), 0x31C3);
        assert_eq!(Slot::of(b"foo").get(), 12_182);
        assert_eq!(Slot::of(b"bar").get(), 5_061);
        assert_eq!(Slot::of(b"").get(), 0);
        // A hash tag puts keys in one slot.
        assert_eq!(
            Slot::of(b"{user1000}.following"),
            Slot::of(b"{user1000}.followers")
        );
        assert_eq!(Slot::of(b"{user1000}.following"), Slot::of(b"user1000"));
        // The first `{` and the first `}` after it; an empty tag is none.
        assert_eq!(Slot::of(b"foo{{bar}}zap"), Slot::of(b"{bar"));
        assert_eq!(Slot::of(b"foo{bar}{zap}"), Slot::of(b"bar"));
        assert_eq!(super::tag(b"foo{}{bar}"), b"foo{}{bar}");
        assert_eq!(super::tag(b"foo{bar"), b"foo{bar");
        assert_eq!(super::tag(b"}{a}"), b"a");
    }

    #[test]
    fn slots_are_numbered_below_their_count() {
        assert_eq!(Slot::new(0), Some(Slot::FIRST));
        assert_eq!(Slot::new(16_383), Some(Slot::LAST));
        assert_eq!(Slot::new(16_384), None);
        assert_eq!(Slot::LAST.get(), 16_383);
        assert_eq!(Slot::LAST.to_string(), "16383");
    }

    #[test]
    fn a_span_holds_the_slots_whose_keys_begin_in_it() {
        let slot = |number| Slot::new(number).unwrap();
        let span = |start: Vec<u8>, end: Option<[u8; 3]>| {
            let end = end.map_or(End::Unbounded, |end| End::Before(end.to_vec()));
            Span::new(start, end).unwrap()
        };
        let whole = Slots::of(&Span::FULL).unwrap();
        assert_eq!(
            (whole.first(), whole.last()),
            (Slot::FIRST, Slot::LAST),
            "every slot"
        );
        let left = Slots::of(&span(Vec::new(), Some(slot(100).start()))).unwrap();
        assert_eq!(
            (left.first(), left.last()),
            (Slot::FIRST, slot(99)),
            "the left half"
        );
        let right = Slots::of(&span(slot(100).start().to_vec(), None)).unwrap();
        assert_eq!(
            (right.first(), right.last()),
            (slot(100), Slot::LAST),
            "the right half"
        );
        let one = Slots::of(&span(slot(7).start().to_vec(), Some(slot(8).start()))).unwrap();
        assert_eq!((one.first(), one.last()), (slot(7), slot(7)), "one slot");
        assert!(one.contains(slot(7)) && !one.contains(slot(6)) && !one.contains(slot(8)));
        // A span that starts within a slot holds it no more.
        let within = Slots::of(&span(key(b"x", b""), None)).unwrap();
        assert_eq!(
            within.first(),
            slot(Slot::of(b"x").get() + 1),
            "past the slot of x"
        );
        assert_eq!(within.last(), Slot::LAST, "to the last");
        let after_x = slot(Slot::of(b"x").get() + 1);
        assert_eq!(
            Slots::of(&span(key(b"x", b""), Some(after_x.start()))),
            None,
            "within one slot alone"
        );
        assert_eq!(
            Slots::of(&span(vec![MARK, 0xFF], None)),
            None,
            "past every slot"
        );
    }

    #[test]
    fn keys_without_the_mark_or_an_end_belong_to_no_group() {
        let k = Slot::of(b"k").start();
        let with = |rest: &[u8]| [k.as_slice(), rest].concat();
        assert_eq!(start(b""), None, "empty");
        assert_eq!(start(b"k\0s"), None, "no mark");
        assert_eq!(start(&with(b"k")), None, "no end");
        assert_eq!(start(&with(&[b'k', 0])), None, "half an end");
        assert_eq!(start(&with(&[b'k', 0, 0xFF])), None, "an escape is no end");
        assert_eq!(
            start(&with(&[b'k', 0, 2, 0, 1])),
            None,
            "nor another byte, whatever follows"
        );
        assert_eq!(start(&[MARK, 0x40, 0, b'k', 0, 1]), None, "no slot");
        assert_eq!(slot(&[MARK, 0x40, 0, b'k', 0, 1]), None, "no slot");
        assert_eq!(slot(b"k\0s"), None, "no mark");
        assert_eq!(split(&[MARK]), None, "the mark alone");
        assert_eq!(split(&k), None, "the slot alone");
    }

    proptest! {
        #[test]
        fn names_and_rests_come_back(name in proptest::collection::vec(any::<u8>(), 0..12),
                                     rest in proptest::collection::vec(any::<u8>(), 0..6)) {
            let key = key(&name, &rest);
            let slotted = slotted(&name);
            prop_assert_eq!(start(&key), Some(slotted.as_slice()));
            prop_assert_eq!(slot(&key), Some(Slot::of(&name)));
            prop_assert!(key.starts_with(&prefix(&name)));
            prop_assert_eq!(split(&key), Some((name, rest.as_slice())));
        }

        #[test]
        fn names_keep_their_keys_together_in_their_slots(
            one in proptest::collection::vec(any::<u8>(), 0..8),
            other in proptest::collection::vec(any::<u8>(), 0..8),
            rest in proptest::collection::vec(any::<u8>(), 0..4),
        ) {
            prop_assume!(one != other);
            // Every key of a name lies within its prefix and its end, and
            // the other name's keys outside.
            for (name, another) in [(&one, &other), (&other, &one)] {
                prop_assert!(key(name, &rest) >= prefix(name));
                prop_assert!(key(name, &rest) < end(name));
                prop_assert!(!prefix(another).starts_with(&prefix(name)));
                let theirs = key(another, &rest);
                prop_assert!(theirs >= end(name) || theirs < prefix(name));
            }
            // And the names sort by their slots first.
            let (low, high) = (Slot::of(&one), Slot::of(&other));
            if low < high {
                prop_assert!(end(&one) <= high.start().to_vec());
                prop_assert!(key(&one, &rest) < key(&other, &rest));
            }
        }
    }

    #[test]
    fn the_key_of_a_record_tells_its_vertex() {
        let vertex = |bits| super::GlobalVertexId::from_bits(bits).unwrap();
        for bits in [0, 7, 3 << 32, (5 << 32) | 0xFFFF_FFFE] {
            let key = super::record(vertex(bits));
            assert_eq!(super::recorded(&key), Some(vertex(bits)));
            assert!(super::is_beside_graph(&key) && !super::is_of_an_index(&key));
        }
        let beside = |rest: &[u8]| [&super::beside(super::Vgp::new(3)), rest].concat();
        for key in [&b"R"[..], b"R\0\0\0", b"R\0\0\0\x01\x01", b"E\0\0\0\x01"] {
            assert_eq!(super::recorded(&beside(key)), None, "{key:?}");
        }
        assert_eq!(super::recorded(b"R\0\0\0\x01"), None);
    }

    #[test]
    fn what_a_space_keeps_for_itself_is_told_from_what_programs_do() {
        let vertex = super::GlobalVertexId::from_bits(7).unwrap();
        for own in [
            super::catalog(),
            super::newest_mark(),
            super::grants(),
            super::done(b"id"),
            super::numbers(b"n"),
            super::holder(b"h"),
            super::record(vertex),
            super::setup_of("shop"),
            b"app.".to_vec(),
            b"app.took/x".to_vec(),
        ] {
            assert!(super::is_own(&own), "{own:?}");
        }
        let named = [&super::beside(super::Vgp::new(3))[..], b"N"].concat();
        for theirs in [&key(b"k", b"s")[..], &named, b"app/shop/a", b"plain", b""] {
            assert!(!super::is_own(theirs), "{theirs:?}");
        }
    }

    #[test]
    fn what_indexes_are_made_of_is_told_from_the_rest() {
        let beside = |rest: &[u8]| [&super::beside(super::Vgp::new(3)), rest].concat();
        for kind in [&b"I"[..], b"X\x01", b"W\x02"] {
            assert!(super::is_of_an_index(&beside(kind)), "{kind:?}");
        }
        assert!(super::is_of_an_index(&[MARK, 0xFF, b'X', 1]));
        let edge = oleaph_data::edge_record_key(super::NodeId::new(3, 1), 2);
        for key in [&beside(b"")[..], &beside(b"R")[..], &edge[..], b"X", b"IX"] {
            assert!(!super::is_of_an_index(key), "{key:?}");
        }
        let from = super::GlobalVertexId::from_bits((3 << 32) | 1).unwrap();
        assert_eq!(super::recorded_edge(&edge), Some((from, 2)));
        assert_eq!(super::recorded_edge(&super::record(from)), None);
        assert!(!super::is_of_an_index(&super::catalog()));
    }

    #[test]
    fn what_tells_of_words_is_looked_for_partition_by_partition() {
        let beside = |vgp: u32, rest: &[u8]| [&super::beside(super::Vgp::new(vgp)), rest].concat();
        let words = |vgp: u32, rest: &[u8]| beside(vgp, &[b"W", rest].concat());
        let toward = |key: &[u8]| super::toward_words(key);
        assert_eq!(toward(b""), Some(words(0, b"")));
        assert_eq!(toward(b"z"), Some(words(0, b"")));
        assert_eq!(toward(&[MARK]), Some(words(0, b"")));
        assert_eq!(toward(&Slot::LAST.start()), Some(words(0, b"")));
        assert_eq!(toward(&[MARK, 0xFE]), Some(words(0, b"")));
        assert_eq!(toward(&[MARK, 0xFE, 0, 1]), Some(words(0x1_0000, b"")));
        assert_eq!(toward(&beside(3, b"R\x09")), Some(words(3, b"")));
        for among in [words(3, b""), words(3, b"\x01"), words(3, &[0xFF; 9])] {
            assert!(super::tells_words(&among), "{among:?}");
            assert_eq!(toward(&among), Some(among));
        }
        let past = beside(3, b"X");
        assert!(!super::tells_words(&past));
        assert!(!super::tells_words(&[MARK, 0, 3, 0, 0, b'R', b'W']));
        assert_eq!(toward(&past), Some(words(4, b"")));
        let last = super::Vgp::LAST.get();
        assert_eq!(toward(&words(last, b"a")), Some(words(last, b"a")));
        assert_eq!(toward(&beside(last, b"X")), None);
        assert_eq!(toward(&[MARK, 0xFF, b'X']), None, "past every partition");
    }
}
