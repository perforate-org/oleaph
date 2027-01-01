//! The entries of indexes, and where a look for a value finds them.
//!
//! ```text
//! many to a value: 0xFF 0xFF | 'X' | index u32 | value | vertex u64 -> nothing
//! one to a value:  0xFF 0xFF | 'X' | index u32 | value              -> vertex u64
//! edges:           0xFF 0xFF | 'X' | index u32 | value | from u64 | number u64 -> to u64
//! one to a value:  0xFF 0xFF | 'X' | index u32 | value -> from u64 | number u64 | to u64
//! edges of a vertex, beside it:
//!                  0xFF 0xFE | partition u32 | 'X' | index u32 | vertex u32 | value | other u64 | number u64
//! words of a vertex, beside it:
//!                  0xFF 0xFE | partition u32 | 'W' | index u32 | vertex u32 -> property u16
//! ```
//!
//! The number of an edge is among those of the vertex that it leaves, unless
//! it is what the edge has ([`Form::Packed`]). Then the entry says so, lest it
//! be taken for one by number, and it tells between which two vertices the
//! edge is, as many others may have the same:
//!
//! ```text
//! edges:           … | value | from u64 | number u64 | to u64 -> nothing
//! one to a value:  … | value -> from u64 | number u64 | to u64 | 1
//! edges of a vertex, beside it:
//!                  … | value | other u64 | number u64 | 1 -> 1
//! ```
//!
//! Integers are big-endian, and `value` sorts as GQL compares values. That of an
//! index by several properties is what lies under each, one after the other: none
//! begins as another does, so that all that is alike under the first few lies
//! together. What has nothing under one of them but the first has [`NULL`]
//! there. It is like nothing else, so it lies as many to a value do also where
//! one is to have it, unless one alone is ([`Sharing::Alone`]): such an index has
//! what has nothing under the first as well. Slots and partitions all end before
//! these bytes, so a shard may split such an index anywhere. One of the edges of
//! each vertex has a run of entries for each, which the shard holds that holds
//! the vertex: whatever is asked of one is one look at one shard.
//!
//! An index of [contents](super::Finds::Contents) has one for each [`Term`] of what
//! something has, the bytes of which are the `value`, as many have the same.
//!
//! Those of [texts and vectors](super::Finds::Read) say only which vertices have a text
//! there. Each replica of a shard makes of the texts what a search needs, by
//! itself and a little later: how that is laid out is nothing that all of them
//! must agree on.

use std::borrow::Cow;
use std::cmp::Ordering;

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::ast::CmpOp;
use leaph_gql::{
    Value, range_bounds, read_index_key, text_prefix_range_bounds, value_to_index_key_bytes,
};
use oleaph_data::{
    NodeId, PropertyId, Reading, Record, Worded, WordedAs, edge_index_partition, edge_index_prefix,
    partition_beside,
};
use oleaph_graph::{Ends, GlobalVertexId, Vgp};

use super::contents::Term;
use super::part::Unordered;
use super::{Beside, Carriers, End, IndexId, Sharing};
use crate::catalog::layout::{Numbered, node_of};
use crate::catalog::mark::Mark;
use crate::catalog::numbers::Form;

/// What the keys of every index begin with: past the last partition, where no
/// name's key is.
const INDEXED: [u8; 3] = [0xFF, 0xFF, b'X'];

/// How many bytes of a value an entry has: those of a longer one that begins
/// alike lie together, told apart by a hash of the whole.
const LONGEST: usize = 256;

/// How long a value is at most that an index of words has beside a text, in
/// bytes. That is enough for every one by which a permit is looked up in it.
const MOST_BESIDE: usize = 512;

/// The value of an edge that has none, where such an edge has an entry: it
/// comes before every other.
const NULL: [u8; 1] = [0];

/// What tells the entries of edges that go by what they have from those that go
/// by a number.
const PACKED: u8 = 1;

/// What the hash is of.
const WHOLE: &str = "oleaph 2026-12 the whole of an indexed value";

/// How an index lays out its entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Layout {
    /// All of them by their values, so many to one.
    Whole(Sharing),
    /// Those of each vertex by themselves, of the edges that it is this end
    /// of.
    At(End),
    /// Those of each vertex beside it, which say that it has a text.
    Words,
}

/// Where an index has a value, whatever has it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    id: IndexId,
    /// The value, as entries have it: of a text, a [`WordedAs`].
    value: Vec<u8>,
    layout: Layout,
}

impl Place {
    /// That of the values that are kept as `kept`, in an index of such a
    /// `layout` whose number is `id`. `None` where the first is a null, unless
    /// that is a value as any other, or each vertex has entries of its own: those
    /// are to be of all its edges.
    pub(super) fn of(
        id: IndexId,
        layout: Layout,
        kept: &[Option<Cow<'_, [u8]>>],
    ) -> Result<Option<Self>, Unordered> {
        let told = |bytes: &[u8]| {
            let value = Value::from_binary_bytes(bytes).map_err(|_| Unordered)?;
            value_to_index_key_bytes(&value).map_err(|_| Unordered)
        };
        let values = kept
            .iter()
            .map(|kept| kept.as_deref().map_or(Ok(None), told));
        let values = values.collect::<Result<Vec<_>, _>>()?;
        let layout = match layout {
            Layout::Whole(Sharing::Alone) => Layout::Whole(Sharing::One),
            Layout::Whole(_) if values.first().is_none_or(Option::is_none) => return Ok(None),
            Layout::Whole(Sharing::One) if values.contains(&None) => Layout::Whole(Sharing::Many),
            Layout::Whole(_) | Layout::At(_) | Layout::Words => layout,
        };
        let values = values.into_iter();
        let values = values.map(|value| value.map_or_else(|| NULL.to_vec(), cut));
        let value = values.collect::<Vec<_>>().concat();
        Ok(Some(Self { id, value, layout }))
    }

    /// That of `term`, in an index of contents whose number is `id`.
    pub(super) fn of_term(id: IndexId, term: &Term) -> Self {
        Self {
            id,
            value: term.bytes().to_vec(),
            layout: Layout::Whole(Sharing::Many),
        }
    }

    /// That of a text or a vector, in an index whose number is `id` that has such
    /// a `reading`: `None` where what is kept under `property` is none. A value that is `beside` it and too
    /// long to tell anything by is left out.
    pub(super) fn of_text(
        (id, reading): (IndexId, Reading),
        (property, kept): (PropertyId, Option<&[u8]>),
        beside: &Beside<'_>,
    ) -> Option<Self> {
        let values = beside.values.iter();
        let values = values.filter(|(_, value)| value.len() <= MOST_BESIDE);
        let told = || WordedAs {
            reading,
            property,
            labels: beside.labels.iter().map(|label| label.id()).collect(),
            beside: values.map(|(of, value)| (*of, value.to_vec())).collect(),
        };
        is_read(reading, kept).then(|| Self {
            id,
            value: told().to_bytes(),
            layout: Layout::Words,
        })
    }

    /// How many may have the value: with [`Sharing::One`], there
    /// must be nothing yet where an entry goes. As many as there are when some
    /// of it is a null, unless that is a value as any other: then it is
    /// [`Sharing::One`] too.
    #[must_use]
    pub const fn sharing(&self) -> Sharing {
        match self.layout {
            Layout::Whole(sharing) => sharing,
            Layout::At(_) | Layout::Words => Sharing::Many,
        }
    }

    /// It, where two are to have it and only one may.
    pub(crate) fn doubled(&self) -> Doubled {
        Doubled(self.key())
    }

    /// The key of its entry, where only one may have the value.
    pub(crate) fn key(&self) -> Vec<u8> {
        Shelf::whole(self.id).key(&self.value)
    }

    /// The index.
    pub(crate) const fn index(&self) -> IndexId {
        self.id
    }

    /// The entry there that tells of `vertex`: its key, and what it keeps.
    #[must_use]
    pub fn entry(&self, vertex: GlobalVertexId) -> (Vec<u8>, Vec<u8>) {
        if self.layout == Layout::Words {
            let (index, node) = (self.id.get(), node_of(vertex));
            return (Worded { index, node }.key(), self.value.clone());
        }
        let mut key = Shelf::whole(self.id).key(&self.value);
        let vertex = vertex.to_bits().to_be_bytes();
        match self.sharing() {
            Sharing::Many => {
                key.extend_from_slice(&vertex);
                (key, Vec::new())
            }
            Sharing::One | Sharing::Alone => (key, vertex.to_vec()),
        }
    }

    /// The entry there that tells of `edge`.
    #[must_use]
    pub fn edge_entry(&self, edge: Numbered) -> (Vec<u8>, Vec<u8>) {
        let [from, to] = [edge.ends.from(), edge.ends.to()];
        let [near, far] = match self.layout {
            Layout::Whole(_) | Layout::Words | Layout::At(End::From) => [from, to],
            Layout::At(End::To) => [to, from],
        };
        let lies = match self.layout {
            Layout::Whole(_) | Layout::Words => Shelf::whole(self.id),
            Layout::At(_) => Shelf::at(self.id, near),
        };
        let mut key = lies.key(&self.value);
        let [near, far] = [near, far].map(|end| end.to_bits().to_be_bytes());
        let number = edge.number.to_be_bytes();
        let packed: &[u8] = match Form::of(edge.ends.label()) {
            Some(Form::Packed) => &[PACKED],
            Some(Form::Bare | Form::Numbered) | None => &[],
        };
        match self.layout {
            Layout::Whole(Sharing::Many) | Layout::Words => {
                key.extend([near, number].as_flattened());
                if packed.is_empty() {
                    (key, far.to_vec())
                } else {
                    key.extend(far);
                    (key, Vec::new())
                }
            }
            Layout::Whole(Sharing::One | Sharing::Alone) => {
                let told = [near, number, far];
                (key, [told.as_flattened(), packed].concat())
            }
            Layout::At(_) => {
                key.extend([far, number].as_flattened());
                key.extend_from_slice(packed);
                (key, packed.to_vec())
            }
        }
    }
}

/// What an entry tells of.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Holder {
    Vertex(GlobalVertexId),
    Edge(Numbered),
}

impl Holder {
    /// What has the value of an entry of `carriers`, where only one may and it
    /// keeps `kept`.
    pub(crate) fn of(carriers: Carriers, kept: &[u8]) -> Option<Self> {
        match carriers {
            Carriers::Nodes(_) => vertex(&[], kept).map(Self::Vertex),
            Carriers::Edges(label) | Carriers::EdgesAt(_, label) => {
                edge(label, &[], kept).map(Self::Edge)
            }
        }
    }
}

/// What two would have where only one may: the key of its entry in an index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doubled(Vec<u8>);

impl Doubled {
    /// That whose entry is at `key`.
    #[must_use]
    pub const fn at(key: Vec<u8>) -> Self {
        Self(key)
    }

    /// The index that sees to it, and the values under what that goes by, one after
    /// another; `None` in their place where the entry has not all of them whole.
    pub(crate) fn told(&self) -> Option<(IndexId, Option<Vec<Value>>)> {
        let key = self.0.strip_prefix(&INDEXED)?;
        let (id, key) = key.split_first_chunk()?;
        Some((IndexId::new(u32::from_be_bytes(*id)), values(key)))
    }
}

/// The values that `key` has one after another, if they are whole.
fn values(mut key: &[u8]) -> Option<Vec<Value>> {
    let mut values = Vec::new();
    while !key.is_empty() {
        let (value, rest) = read_index_key(key)?;
        let length = key.len().checked_sub(rest.len())?;
        if !(1..=LONGEST).contains(&length) {
            return None;
        }
        values.push(value);
        key = rest;
    }
    Some(values)
}

/// Entries that lie together, in the order of their values: all of an index,
/// or those of the edges of one vertex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shelf(
    /// What their keys begin with.
    Vec<u8>,
);

impl Shelf {
    /// All of index `id`.
    pub(super) fn whole(id: IndexId) -> Self {
        Self([&INDEXED[..], &id.get().to_be_bytes()].concat())
    }

    /// What index `id` has of the edges of `vertex`.
    pub(super) fn at(id: IndexId, vertex: GlobalVertexId) -> Self {
        Self(edge_index_prefix(node_of(vertex), id.get()))
    }

    /// What `key` has beyond what all of these begin with, if it is one.
    pub(super) fn rest<'k>(&self, key: &'k [u8]) -> Option<&'k [u8]> {
        key.strip_prefix(self.0.as_slice())
    }

    /// The key of `value`.
    pub(super) fn key(&self, value: &[u8]) -> Vec<u8> {
        [self.0.as_slice(), value].concat()
    }

    /// Those of them that have `values` under the first few properties; `None`
    /// when an index is no help.
    pub(crate) fn alike(self, values: &[Value]) -> Option<Self> {
        let Self(mut begun) = self;
        for value in values {
            begun.extend(cut(value_to_index_key_bytes(value).ok()??));
        }
        Some(Self(begun))
    }

    /// Where those lie that have `term`, in an index of contents.
    pub(crate) fn of_term(&self, term: &Term) -> Option<Stretch> {
        beginning(&self.key(term.bytes()))
    }

    /// What the entry at `key`, which keeps `kept` and is of the edges of a
    /// vertex, has beyond what is alike of all of these.
    pub(crate) fn beyond<'e>(&self, (key, kept): (&'e [u8], &'e [u8])) -> &'e [u8] {
        let end = key.len().saturating_sub(16).saturating_sub(kept.len());
        key.get(self.0.len()..end).unwrap_or_default()
    }

    /// Where all of them lie.
    pub(crate) fn all(&self) -> Option<Stretch> {
        beginning(&self.0)
    }

    /// Where those lie that have a value under the next property.
    pub(crate) fn valued(&self) -> Option<Stretch> {
        Some(Stretch {
            start: self.nulls()?.end,
            end: self.all()?.end,
        })
    }

    /// Where those lie that have none there.
    pub(crate) fn nulls(&self) -> Option<Stretch> {
        beginning(&self.key(&NULL))
    }

    /// Where those of all that is `sought` at once under the next property lie;
    /// `None` when an index is no help.
    pub(crate) fn both(&self, sought: &[Sought]) -> Option<Stretch> {
        let stretches = sought.iter().filter_map(|sought| self.sought(sought));
        stretches.reduce(Stretch::and)
    }

    /// Where those of what is `sought` lie: none lies elsewhere. `None` when
    /// an index is no help.
    fn sought(&self, sought: &Sought) -> Option<Stretch> {
        if let Sought::Compared(CmpOp::Eq, value) = sought {
            let value = cut(value_to_index_key_bytes(value).ok()??);
            return beginning(&self.key(&value));
        }
        let (low, high) = bounds(sought)?;
        let low = low.get(..LONGEST).unwrap_or(&low);
        let high = match high.get(..LONGEST) {
            // Entries that begin so may be of values below it.
            Some(begun) if high.len() > LONGEST => after(begun)?,
            _ => high,
        };
        Some(Stretch {
            start: self.key(low),
            end: self.key(&high),
        })
    }
}

/// Where all keys lie that begin with `begun`, if one is past them.
fn beginning(begun: &[u8]) -> Option<Stretch> {
    Some(Stretch {
        end: after(begun)?,
        start: begun.to_vec(),
    })
}

/// How the entries of a vertex or an edge change with it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Upkeep {
    /// Where one goes.
    pub lost: Vec<Place>,
    /// Where one comes.
    pub gained: Vec<Place>,
}

impl Upkeep {
    /// Whether none does.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.lost.is_empty() && self.gained.is_empty()
    }
}

/// What something is to indexes: its label or labels, and what it keeps.
#[derive(Debug, Clone, Copy)]
#[expect(clippy::exhaustive_enums, reason = "a graph has nothing else")]
pub enum Seen<'v> {
    /// A vertex.
    Node(&'v [NodeLabel], &'v Record),
    /// An edge, by the label that queries know.
    Edge(EdgeLabel, &'v Record),
}

impl<'v> Seen<'v> {
    /// It, if it keeps `record`.
    pub(crate) const fn keeping(self, record: &'v Record) -> Self {
        match self {
            Self::Node(labels, _) => Self::Node(labels, record),
            Self::Edge(label, _) => Self::Edge(label, record),
        }
    }

    /// What it keeps.
    pub(super) const fn record(self) -> &'v Record {
        match self {
            Self::Node(_, record) | Self::Edge(_, record) => record,
        }
    }

    /// The labels that it has as a vertex.
    pub(super) const fn labels(self) -> &'v [NodeLabel] {
        match self {
            Self::Node(labels, _) => labels,
            Self::Edge(..) => &[],
        }
    }
}

/// What a query looks for in an index.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Sought {
    /// What compares so with a value.
    Compared(CmpOp, Value),
    /// The texts that begin with one.
    Beginning(Value),
}

/// A stretch of the keys of an index, from the first through all before the
/// other. It may hold a few that were not sought.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub struct Stretch {
    /// The first key.
    pub start: Vec<u8>,
    /// The first key after it.
    pub end: Vec<u8>,
}

impl Stretch {
    /// That from `start` up to `end`; `None` unless there are keys in it, all
    /// of them of indexes.
    #[must_use]
    pub fn new(start: Vec<u8>, end: Vec<u8>) -> Option<Self> {
        let past = after(&INDEXED)?;
        let stretch = Self { start, end };
        let is_indexed = stretch.start.starts_with(&INDEXED) && stretch.end <= past;
        (is_indexed && !stretch.is_empty()).then_some(stretch)
    }

    /// That from `start` up to `end`; `None` unless there are keys in it, all
    /// of them of indexes beside the vertices of `partition`.
    #[must_use]
    pub fn beside(partition: Vgp, start: Vec<u8>, end: Vec<u8>) -> Option<Self> {
        let stretch = Self { start, end };
        let is_of = |of: fn(u32, u32) -> Vec<u8>| {
            let [first, last] = [0, u32::MAX].map(|index| of(partition.get(), index));
            stretch.start >= first && after(&last).is_some_and(|past| stretch.end <= past)
        };
        let is_beside = is_of(edge_index_partition) || is_of(Worded::of_partition);
        (is_beside && !stretch.is_empty()).then_some(stretch)
    }

    /// What is in both, which may be nothing.
    pub(crate) fn and(self, other: Self) -> Self {
        Self {
            start: self.start.max(other.start),
            end: self.end.min(other.end),
        }
    }

    /// `all`, ascending, with those that touch made one and without any that has
    /// nothing in it.
    pub(crate) fn apart(mut all: Vec<Self>) -> Vec<Self> {
        all.retain(|one| !one.is_empty());
        all.sort_unstable();
        let mut apart: Vec<Self> = Vec::with_capacity(all.len());
        for one in all {
            if let Some(last) = apart.last_mut()
                && one.start <= last.end
            {
                last.end = one.end.max(std::mem::take(&mut last.end));
            } else {
                apart.push(one);
            }
        }
        apart
    }

    /// Whether nothing is in it.
    pub(crate) fn is_empty(&self) -> bool {
        self.start >= self.end
    }
}

impl Sought {
    /// Where the entries of it lie in index `id`, all of whose entries lie by
    /// their values: none lies elsewhere. `None` when an index is no help.
    #[must_use]
    pub fn stretch(&self, id: IndexId) -> Option<Stretch> {
        Shelf::whole(id).sought(self)
    }
}

/// The vertex that the entry at `key`, which keeps `value`, tells of in an
/// index: one that many may be like keeps nothing.
pub(super) fn vertex(key: &[u8], value: &[u8]) -> Option<GlobalVertexId> {
    let vertex = match value {
        [] => key.last_chunk::<8>(),
        vertex => vertex.first_chunk::<8>(),
    };
    GlobalVertexId::from_bits(u64::from_be_bytes(*vertex?))
}

/// What of the entry at `key`, which keeps `value`, tells of which of the `carriers` it is
/// in an index of contents: it is behind what all have that have the same there.
pub(super) fn whom<'k>(carriers: Carriers, key: &'k [u8], value: &[u8]) -> &'k [u8] {
    let length = match carriers {
        Carriers::Nodes(_) => 8,
        // Where the other end is not kept, it is in the key.
        Carriers::Edges(_) | Carriers::EdgesAt(..) if value.is_empty() => 24,
        Carriers::Edges(_) | Carriers::EdgesAt(..) => 16,
    };
    let before = key.len().saturating_sub(length);
    key.get(before..).unwrap_or_default()
}

/// The edge, of those of `label` that have properties, that the entry at `key`,
/// which keeps `value`, tells of in an index: one that many may be like keeps the
/// end at most.
pub(super) fn edge(label: EdgeLabel, key: &[u8], value: &[u8]) -> Option<Numbered> {
    let (form, which, to) = if value.is_empty() {
        let (which, to) = key.split_last_chunk::<8>()?;
        (Form::Packed, which, to)
    } else if let Some((edge, packed)) = value.split_first_chunk::<24>() {
        let (which, to) = edge.split_last_chunk::<8>()?;
        (form(packed)?, which, to)
    } else {
        (Form::Numbered, key, value.first_chunk::<8>()?)
    };
    let label = form.label(label)?;
    let (from, number) = which.split_last_chunk::<8>()?;
    let end = |bytes: &[u8; 8]| GlobalVertexId::from_bits(u64::from_be_bytes(*bytes));
    let [from, to] = [from.last_chunk::<8>()?, to].map(end);
    Some(Numbered {
        ends: Ends::new(from?, label, to?),
        number: u64::from_be_bytes(*number),
    })
}

/// How the edge has its properties whose entry says `packed` of that.
const fn form(packed: &[u8]) -> Option<Form> {
    match packed {
        [] => Some(Form::Numbered),
        [PACKED] => Some(Form::Packed),
        _ => None,
    }
}

/// The edge, of those of `label` that have properties, that the entry at `key`,
/// which keeps `value`, tells of among those of a vertex that is `end` of each.
pub(super) fn near(label: EdgeLabel, end: End, (key, value): (&[u8], &[u8])) -> Option<Numbered> {
    let label = form(value)?.label(label)?;
    let key = key.strip_suffix(value)?;
    let head = edge_index_prefix(NodeId::new(0, 0), 0).len();
    let partition = partition_beside(key)?;
    let (head, rest) = key.split_at_checked(head)?;
    let node = u32::from_be_bytes(*head.last_chunk::<4>()?);
    let near = GlobalVertexId::new(Vgp::new(partition), lara_graph::NodeId::new(node));
    let (rest, number) = rest.split_last_chunk::<8>()?;
    let far = GlobalVertexId::from_bits(u64::from_be_bytes(*rest.last_chunk::<8>()?))?;
    let [from, to] = match end {
        End::From => [near, far],
        End::To => [far, near],
    };
    Some(Numbered {
        ends: Ends::new(from, label, to),
        number: u64::from_be_bytes(*number),
    })
}

/// Whether an entry that goes on with `begun` comes before those of `value`,
/// among them or after; `None` where entries do not tell, as `value` is too
/// long or has none.
pub(crate) fn against(begun: &[u8], value: &Value) -> Option<Ordering> {
    let mut value = value_to_index_key_bytes(value).ok()??;
    let is_whole = value.len() <= LONGEST;
    value.truncate(LONGEST);
    if begun.starts_with(&value) {
        is_whole.then_some(Ordering::Equal)
    } else {
        Some(begun.cmp(&value))
    }
}

/// The values from and up to which something is `sought`; `None` for an
/// inequality, which is no one stretch, and what has no order.
fn bounds(sought: &Sought) -> Option<(Vec<u8>, Vec<u8>)> {
    match sought {
        Sought::Compared(CmpOp::Ne, _) => None,
        Sought::Compared(op, value) => range_bounds(value, *op).ok(),
        Sought::Beginning(text) => text_prefix_range_bounds(text).ok(),
    }
}

/// Whether what is `kept` under a property may be what a `reading` is of. Whether
/// a vector is one of the index is for whoever makes that to see.
fn is_read(reading: Reading, kept: Option<&[u8]>) -> bool {
    let value = kept.and_then(|kept| Value::from_binary_bytes(kept).ok());
    match reading {
        Reading::Words | Reading::Meaning => matches!(value, Some(Value::Text(_))),
        Reading::Vector(_) => matches!(value, Some(Value::List(_) | Value::Bytes(_))),
    }
}

/// As much of `value` as an entry has, and what tells it from the others
/// that begin so.
fn cut(mut value: Vec<u8>) -> Vec<u8> {
    if value.len() > LONGEST {
        let whole = blake3::derive_key(WHOLE, &value);
        value.truncate(LONGEST);
        value.extend_from_slice(&whole);
    }
    value
}

/// The first key after all that begin with `begun`, if one is.
fn after(begun: &[u8]) -> Option<Vec<u8>> {
    let last = begun.iter().rposition(|byte| *byte != u8::MAX)?;
    let mut after = begun.get(..=last)?.to_vec();
    if let Some(byte) = after.last_mut() {
        *byte = byte.saturating_add(1);
    }
    Some(after)
}

/// Where the entries of index `id` with such a `layout` lie, each stretch
/// with a partition whose shard holds what it begins with: those beside the
/// vertices, of `partitions`.
pub(super) fn stretches(id: IndexId, layout: Layout, partitions: &[Vgp]) -> Vec<(Vgp, Stretch)> {
    let beside = |of: fn(u32, u32) -> Vec<u8>| {
        let stretches = partitions.iter().filter_map(|partition| {
            let begun = of(partition.get(), id.get());
            Some((*partition, beginning(&begun)?))
        });
        stretches.collect()
    };
    match layout {
        Layout::Whole(_) => {
            let whole = Shelf::whole(id).all();
            whole.map(|whole| (Mark::READ, whole)).into_iter().collect()
        }
        Layout::At(_) => beside(edge_index_partition),
        Layout::Words => beside(Worded::of_partition),
    }
}

/// Whether all of `stretch` lies among the entries of index `id` with such a
/// `layout`.
pub(super) fn has(id: IndexId, layout: Layout, stretch: &Stretch) -> bool {
    let beside = |of: fn(u32, u32) -> Vec<u8>| {
        let partition = partition_beside(&stretch.start)?;
        beginning(&of(partition, id.get()))
    };
    let whole = match layout {
        Layout::Whole(_) => Shelf::whole(id).all(),
        Layout::At(_) => beside(edge_index_partition),
        Layout::Words => beside(Worded::of_partition),
    };
    whole.is_some_and(|whole| whole.and(stretch.clone()) == *stretch)
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::cmp::Ordering;

    use lara_graph::{EdgeLabel, NodeId, NodeLabel};
    use leaph_gql::Value;
    use leaph_gql::ast::CmpOp;
    use leaph_gql_eval::scalar::compare_property_values;
    use oleaph_data::{PropertyId, Reading, Record, edge_index_partition};
    use oleaph_graph::{Ends, GlobalVertexId, Vgp};
    use proptest::prelude::*;

    use super::{
        End, IndexId, LONGEST, Layout, MOST_BESIDE, Numbered, Place, Seen, Sharing, Shelf, Sought,
        Stretch, Unordered, Upkeep, Worded, WordedAs, after, against, has, node_of, stretches,
        value_to_index_key_bytes,
    };
    use crate::catalog::index::by::By;
    use crate::catalog::index::entry::whom;
    use crate::catalog::index::part::tests::Nothing;
    use crate::catalog::index::{Carriers, Finds, Indexes, Phase, Purpose};
    use crate::catalog::mark::Mark;
    use crate::catalog::name::Name;
    use crate::catalog::numbers::Form;

    #[test]
    fn a_stretch_is_of_the_keys_of_indexes_alone() {
        let key = |bytes: &[u8]| [&[0xFF, 0xFF], bytes].concat();
        let [first, past] = [b"X", b"Y"].map(|bytes| key(bytes));
        let all = Stretch::new(first.clone(), past.clone());
        assert!(all.is_some_and(|all| (all.start, all.end) == (first.clone(), past.clone())));
        for (start, end) in [
            (key(b"W"), past.clone()),
            (first.clone(), key(b"Y\0")),
            (first.clone(), first.clone()),
            (key(b"X1"), first),
            (past, key(b"Z")),
        ] {
            assert_eq!(Stretch::new(start.clone(), end), None, "{start:?}");
        }
    }

    #[test]
    fn stretches_are_told_apart_where_nothing_is_between() {
        let of = |ends: &[(u8, u8)]| {
            let of = |(start, end): &(u8, u8)| Stretch {
                start: vec![*start],
                end: vec![*end],
            };
            ends.iter().map(of).collect::<Vec<_>>()
        };
        for (all, apart) in [
            (&[(7, 9), (1, 2), (3, 5)][..], &[(1, 2), (3, 5), (7, 9)][..]),
            (&[(1, 3), (3, 5), (6, 7)], &[(1, 5), (6, 7)]),
            (&[(1, 9), (2, 3), (4, 10)], &[(1, 10)]),
            (&[(1, 9), (1, 9), (2, 3)], &[(1, 9)]),
            (&[(4, 4), (5, 2)], &[]),
        ] {
            assert_eq!(Stretch::apart(of(all)), of(apart));
        }
    }

    #[test]
    fn a_stretch_beside_a_partition_is_of_its_indexes_alone() {
        beside_alone(edge_index_partition);
        beside_alone(Worded::of_partition);
        // The keys between the two kinds are nobody's.
        let both = Stretch::beside(
            Vgp::new(3),
            Worded::of_partition(3, 0),
            after(&edge_index_partition(3, 0)).unwrap(),
        );
        assert_eq!(both, None);
    }

    fn beside_alone(kind: fn(u32, u32) -> Vec<u8>) {
        let of = |partition| {
            let area = |index| kind(partition, index);
            (area(0), after(&area(u32::MAX)).unwrap())
        };
        let (first, past) = of(3);
        let beside = |start: &[u8], end: &[u8]| {
            let stretch = Stretch::beside(Vgp::new(3), start.to_vec(), end.to_vec());
            stretch.map(|stretch| (stretch.start, stretch.end))
        };
        let all = Some((first.clone(), past.clone()));
        assert_eq!(beside(&first, &past), all);
        let further = [&past[..], b"\0"].concat();
        let mark = Mark::key(Vgp::new(3));
        for (start, end) in [
            (&first, &further),
            (&past, &further),
            (&first, &first),
            (&past, &first),
            (&mark, &past),
            (&of(2).0, &past),
            (&first, &of(4).1),
        ] {
            assert_eq!(beside(start, end), None, "{start:?} {end:?}");
        }
    }

    #[test]
    fn an_index_has_the_stretches_that_are_its_own() {
        let [one, other] = [3, 4].map(IndexId::new);
        for layout in [
            Layout::Whole(Sharing::Many),
            Layout::At(End::From),
            Layout::Words,
        ] {
            let all = stretches(one, layout, &[1, 3, 0x1F_FFFF].map(Vgp::new));
            let (_, first) = all.first().unwrap();
            let (_, last) = all.last().unwrap();
            for stretch in [first, last] {
                assert!(has(one, layout, stretch), "{layout:?}");
                assert!(!has(other, layout, stretch), "{layout:?}");
                let further = Stretch {
                    end: [&stretch.end[..], b"\0"].concat(),
                    ..stretch.clone()
                };
                assert!(!has(one, layout, &further), "{layout:?}");
            }
        }
    }

    const LABEL: NodeLabel = NodeLabel::new(0x8000);
    const PROPERTY: PropertyId = PropertyId::new(0x8001);

    fn vertex(number: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(3), NodeId::new(number))
    }

    fn indexed(finds: impl Into<Finds>) -> (Indexes, IndexId) {
        let name = Name::new("i").unwrap();
        Indexes::default()
            .with((&name, Purpose::Asked), (LABEL.into(), PROPERTY), finds)
            .unwrap()
    }

    fn record(value: &Value) -> Record {
        Record::of([(PROPERTY, value.to_binary_bytes().unwrap())]).unwrap()
    }

    /// The entry of `vertex` when it has `value`.
    fn entry(indexes: &Indexes, of: GlobalVertexId, has: &Value) -> (Vec<u8>, Vec<u8>) {
        let upkeep = indexes.upkeep([None, Some(Seen::Node(&[LABEL], &record(has)))], &Nothing);
        match upkeep.unwrap().gained.as_slice() {
            [place] => place.entry(of),
            other => panic!("one entry comes: {other:?}"),
        }
    }

    /// Values some of which are equal, begin alike or are long.
    fn value() -> impl Strategy<Value = Value> {
        let long = prop_oneof![Just(0), Just(200), Just(400)];
        let text = ("[ab\0]{0,2}", long, "[ab\0]{0,2}")
            .prop_map(|(head, long, tail)| format!("{head}{}{tail}", "x".repeat(long)));
        prop_oneof![
            (-3..3_i64).prop_map(Value::Int64),
            any::<i64>().prop_map(Value::Int64),
            prop::sample::select(vec![-1.5, -1.0, 0.0, 0.5, 1.0, 2.0]).prop_map(Value::Float64),
            (0..3_u8).prop_map(Value::Uint8),
            any::<bool>().prop_map(Value::Bool),
            text.prop_map(Value::Text),
        ]
    }

    fn sharing() -> impl Strategy<Value = Sharing> {
        prop_oneof![Just(Sharing::Many), Just(Sharing::One)]
    }

    #[test]
    fn what_an_entry_begins_with_is_told_from_a_value_unless_that_is_too_long() {
        let text = |length| Value::Text("b".repeat(length));
        let begun = |value: &Value| value_to_index_key_bytes(value).unwrap().unwrap();
        let of = |entry: &[u8], value: &Value| against(entry, value);
        assert_eq!(of(&begun(&text(9)), &text(9)), Some(Ordering::Equal));
        assert_eq!(of(&begun(&text(8)), &text(9)), Some(Ordering::Less));
        assert_eq!(of(&begun(&text(9)), &text(8)), Some(Ordering::Greater));
        assert_eq!(begun(&text(253)).len(), LONGEST);
        assert_eq!(of(&begun(&text(253)), &text(253)), Some(Ordering::Equal));
        assert_eq!(of(&begun(&text(254)), &text(254)), None);
        let long = begun(&text(LONGEST));
        assert_eq!(of(&long, &text(LONGEST)), None);
        assert_eq!(of(&long, &text(LONGEST + 1)), None);
        assert_eq!(of(&long, &text(8)), Some(Ordering::Greater));
        assert_eq!(of(&long, &Value::Null), None);
    }

    proptest! {
        #![proptest_config(ProptestConfig { max_shrink_time: 10_000, ..ProptestConfig::default() })]

        #[test]
        fn what_is_sought_lies_in_the_stretch(
            sharing in sharing(),
            kept in value(),
            other in value(),
            number: u32,
        ) {
            let (indexes, id) = indexed(sharing);
            let of = vertex(number);
            let (key, held) = entry(&indexes, of, &kept);
            let index = indexes.get(id).unwrap();
            prop_assert_eq!(index.vertex(&key, &held), Some(of));
            let whole = Shelf::whole(id).all().unwrap();
            prop_assert!(whole.start <= key && key < whole.end);
            let lies = |sought: &Sought| {
                let stretch = sought.stretch(id)?;
                assert!(whole.start <= stretch.start, "none is before the index");
                assert!(stretch.end <= whole.end, "or after it");
                Some(stretch.start <= key && key < stretch.end)
            };
            let order = compare_property_values(&kept, &other);
            for (op, is_met) in [
                (CmpOp::Eq, order == Some(Ordering::Equal)),
                (CmpOp::Lt, order == Some(Ordering::Less)),
                (CmpOp::Le, matches!(order, Some(Ordering::Less | Ordering::Equal))),
                (CmpOp::Gt, order == Some(Ordering::Greater)),
                (CmpOp::Ge, matches!(order, Some(Ordering::Greater | Ordering::Equal))),
            ] {
                match lies(&Sought::Compared(op, other.clone())) {
                    Some(lies) if is_met || op == CmpOp::Eq => prop_assert_eq!(lies, is_met),
                    // Long ones that begin alike are not told apart.
                    Some(_) => {}
                    None => prop_assert!(matches!(other, Value::Bool(_)), "{:?}", other),
                }
            }
            let unlike = Sought::Compared(CmpOp::Ne, other.clone());
            prop_assert!(unlike.stretch(id).is_none());
            if let Value::Text(begun) = &other {
                let begins = matches!(&kept, Value::Text(kept) if kept.starts_with(begun));
                let lies = lies(&Sought::Beginning(other.clone()));
                prop_assert!(lies.unwrap() || !begins);
            }
        }

        #[test]
        fn entries_lie_in_the_order_of_their_values(one in value(), other in value()) {
            let (indexes, _) = indexed(Sharing::Many);
            let keys = [&one, &other].map(|value| entry(&indexes, vertex(1), value).0);
            if let (Some(order), true) = (
                compare_property_values(&one, &other),
                keys.iter().all(|key| key.len() < 256),
            ) {
                prop_assert_eq!(keys[0].cmp(&keys[1]), order);
            }
        }
    }

    #[test]
    fn an_index_of_words_says_what_it_keeps_besides() {
        let [height, home] = [7, 8].map(PropertyId::new);
        let by = By::from(PROPERTY).keeping([home, height]).unwrap();
        let named = Name::new("i").unwrap();
        let of = |as_said: By, finds: Finds| {
            let of = (LABEL.into(), as_said);
            let made = Indexes::default().with((&named, Purpose::Asked), of, finds);
            made.map(|(indexes, _)| indexes)
        };
        let of_values = of(by.clone(), Sharing::Many.into()).unwrap();
        let indexes = of(by, Finds::Read(Reading::Words)).unwrap();
        let kept = |value: &Value| value.to_binary_bytes().unwrap();
        let text = |text: &str| kept(&Value::Text(text.to_owned()));
        let record = |more: &[(PropertyId, &Vec<u8>)]| {
            let more = more.iter().map(|(under, value)| (*under, (*value).clone()));
            Record::of(more.chain([(PROPERTY, text("a"))])).unwrap()
        };
        let other = NodeLabel::new(0x8002);
        let upkeep = |labels: [&[NodeLabel]; 2], records: [&Record; 2]| {
            let [before, after] = [0, 1].map(|at| Some(Seen::Node(labels[at], records[at])));
            let upkeep = indexes.upkeep([before, after], &Nothing).unwrap();
            assert_eq!(upkeep.lost, [], "it is put again");
            let gained = upkeep.gained.first();
            gained.map(|place| WordedAs::from_bytes(&place.entry(vertex(9)).1).unwrap())
        };
        let (five, long) = (kept(&Value::Int64(5)), text(&"x".repeat(MOST_BESIDE)));
        let [bare, tall] = [record(&[]), record(&[(height, &five), (home, &long)])];
        let one: &[NodeLabel] = &[LABEL];
        let told = upkeep([one, one], [&bare, &tall]).unwrap();
        assert_eq!(told.beside, [(height, five)], "one is too long to tell by");
        assert_eq!(upkeep([one, one], [&tall, &tall]), None);
        let both = [&bare, &tall].map(|its| Some(Seen::Node(one, its)));
        let upkept = of_values.upkeep(both, &Nothing).unwrap();
        assert!(
            upkept.lost.is_empty() && upkept.gained.is_empty(),
            "one of values keeps none"
        );
        let more = upkeep([one, &[LABEL, other]], [&bare, &bare]).unwrap();
        assert_eq!(more.labels, [LABEL.id(), other.id()]);
    }

    #[test]
    fn an_index_of_words_says_which_vertices_have_a_text() {
        let (indexes, id) = indexed(Finds::Read(Reading::Words));
        let text = |text: &str| record(&Value::Text(text.to_owned()));
        let (key, held) = entry(&indexes, vertex(9), &Value::Text("a b".to_owned()));
        let (index, node) = (id.get(), node_of(vertex(9)));
        assert_eq!(Worded::told_by(&key), Some(Worded { index, node }));
        let bare = WordedAs {
            reading: Reading::Words,
            property: PROPERTY,
            labels: vec![LABEL.id()],
            beside: Vec::new(),
        };
        assert_eq!(WordedAs::from_bytes(&held), Some(bare));
        let marked = [2, 3, 4].map(Vgp::new);
        let stretches = indexes.get(id).unwrap().stretches(id, &marked);
        assert_eq!(stretches.len(), marked.len());
        let holding = stretches.iter().filter(|(_, stretch)| {
            assert!(!stretch.is_empty());
            stretch.start <= key && key < stretch.end
        });
        let holding: Vec<_> = holding.map(|(partition, _)| *partition).collect();
        assert_eq!(holding, [Vgp::new(3)]);
        let [one, other, number] = [text("a"), text("b"), record(&Value::Int64(1))];
        let nothing = Record::default();
        let upkeep = |before: &Record, after: &Record| {
            let [before, after] = [before, after].map(|kept| Seen::Node(&[LABEL], kept));
            let upkeep = indexes
                .upkeep([Some(before), Some(after)], &Nothing)
                .unwrap();
            [upkeep.lost.len(), upkeep.gained.len()]
        };
        assert_eq!(upkeep(&one, &other), [0, 1], "it has another");
        assert_eq!(upkeep(&one, &one), [0, 0]);
        assert_eq!(upkeep(&one, &number), [1, 0]);
        assert_eq!(upkeep(&number, &one), [0, 1]);
        assert_eq!(upkeep(&nothing, &number), [0, 0]);
        assert_eq!(upkeep(&other, &nothing), [1, 0]);
    }

    #[test]
    fn a_short_value_is_told_from_any_other() {
        let (indexes, id) = indexed(Sharing::Many);
        let (key, _) = entry(&indexes, vertex(1), &Value::Int64(5));
        for (op, is_in) in [(CmpOp::Lt, false), (CmpOp::Le, true), (CmpOp::Gt, false)] {
            let sought = Sought::Compared(op, Value::Float64(5.0));
            let stretch = sought.stretch(id).unwrap();
            assert_eq!(stretch.start <= key && key < stretch.end, is_in, "{op:?}");
        }
    }

    #[test]
    fn an_entry_has_all_of_a_text_of_253_bytes_and_as_much_of_any_longer_one() {
        let (indexes, _) = indexed(Sharing::Many);
        let lengths = [252, 253, 254, 4000].map(|length| {
            let text = Value::Text("x".repeat(length));
            entry(&indexes, vertex(1), &text).0.len()
        });
        let [short, whole, cut, longer] = lengths;
        assert_eq!(whole, short + 1);
        assert_eq!(cut, whole + 32, "a hash is added");
        assert_eq!(longer, cut);
    }

    #[test]
    fn rows_with_a_null_in_a_key_are_as_many_as_there_are() {
        let two = Value::Int64(2).to_binary_bytes().unwrap();
        let of = |kept: [Option<&[u8]>; 2]| {
            let kept = kept.map(|kept| kept.map(Cow::Borrowed));
            let place = Place::of(IndexId::new(0), Layout::Whole(Sharing::One), &kept);
            place.unwrap().map(|place| place.sharing())
        };
        assert_eq!(of([Some(&two), Some(&two)]), Some(Sharing::One));
        assert_eq!(of([Some(&two), None]), Some(Sharing::Many));
        assert_eq!(of([None, Some(&two)]), None, "it is found by the first");
    }

    #[test]
    fn long_texts_are_told_apart_only_where_they_differ_early() {
        let (indexes, id) = indexed(Sharing::Many);
        let is_in = |op, than: &str, kept: &str| {
            let (key, _) = entry(&indexes, vertex(1), &Value::Text(kept.to_owned()));
            let sought = Sought::Compared(op, Value::Text(than.to_owned()));
            let stretch = sought.stretch(id).unwrap();
            stretch.start <= key && key < stretch.end
        };
        // An entry has all of a text of 253 bytes, and no more.
        let whole = "x".repeat(253);
        assert!(!is_in(CmpOp::Lt, &whole, &whole), "it is not less");
        assert!(is_in(CmpOp::Le, &whole, &whole));
        // The hashes of longer ones fall on either side of what follows.
        for number in 10..40 {
            let longer = format!("{whole}xx{number}");
            for (op, than) in [(CmpOp::Lt, "xx5"), (CmpOp::Ge, "xx1"), (CmpOp::Le, "xx5")] {
                let than = format!("{whole}{than}");
                assert!(is_in(op, &than, &longer), "{number}");
            }
            assert!(is_in(CmpOp::Eq, &longer, &longer));
            assert!(!is_in(CmpOp::Eq, &format!("{longer}0"), &longer));
        }
    }

    #[test]
    fn the_entry_of_a_vertex_follows_what_it_is() {
        let (indexes, id) = indexed(Sharing::One);
        let [one, same, two] = [Value::Int64(1), Value::Float64(1.0), Value::Int64(2)];
        let [first, equal, second, null] = [&one, &same, &two, &Value::Null].map(record);
        let nothing = Record::default();
        let at = |value: &Value| -> Vec<Place> {
            let kept = value.to_binary_bytes().unwrap();
            Place::of(
                id,
                Layout::Whole(Sharing::One),
                &[Some(Cow::Borrowed(&kept))],
            )
            .unwrap()
            .into_iter()
            .collect()
        };
        let lost = Upkeep {
            lost: at(&one),
            gained: Vec::new(),
        };
        let both = Upkeep {
            gained: at(&two),
            ..lost.clone()
        };
        let none = Upkeep::default();
        assert_eq!(
            [&lost, &both, &none].map(Upkeep::is_empty),
            [false, false, true]
        );
        let labels = [NodeLabel::new(0x8003), LABEL];
        let had = Some(Seen::Node(&labels, &first));
        for (after, expected, why) in [
            (Some(Seen::Node(&labels, &second)), &both, "another value"),
            (had, &none, "nothing changed"),
            (Some(Seen::Node(&labels, &equal)), &none, "it is as much"),
            (None, &lost, "the vertex goes"),
            (
                Some(Seen::Node(&labels[..1], &first)),
                &lost,
                "its label goes",
            ),
            (
                Some(Seen::Node(&labels, &nothing)),
                &lost,
                "the property goes",
            ),
            (
                Some(Seen::Node(&labels, &null)),
                &lost,
                "a null is no value",
            ),
        ] {
            assert_eq!(
                indexes.upkeep([had, after], &Nothing).as_ref(),
                Ok(expected),
                "{why}"
            );
        }
        let gained = indexes.upkeep([None, had], &Nothing).unwrap();
        assert_eq!((gained.lost, gained.gained), (Vec::new(), at(&one)));
        let mut later = indexes;
        for phase in [Phase::Ready, Phase::Leaving, Phase::Gone] {
            assert_eq!(
                later.upkeep([had, None], &Nothing),
                Ok(lost.clone()),
                "before {phase:?}"
            );
            later = later.advanced(id, phase).unwrap();
        }
        assert_eq!(later.upkeep([had, None], &Nothing), Ok(none), "not kept");
    }

    #[test]
    fn the_entry_of_an_edge_tells_which_it_is_and_its_ends() {
        let label = EdgeLabel::new(0x8000);
        let kept = Value::Int64(1).to_binary_bytes().unwrap();
        for (sharing, form) in [
            (Sharing::Many, Form::Numbered),
            (Sharing::One, Form::Numbered),
            (Sharing::Many, Form::Packed),
            (Sharing::One, Form::Packed),
        ] {
            let edge = |number| Numbered {
                ends: Ends::new(vertex(1), form.label(label).unwrap(), vertex(2)),
                number,
            };
            let name = Name::new("i").unwrap();
            let of = (label.into(), PROPERTY);
            let (indexes, id) = Indexes::default()
                .with((&name, Purpose::Asked), of, sharing)
                .unwrap();
            let place = Place::of(id, Layout::Whole(sharing), &[Some(Cow::Borrowed(&kept))]);
            let place = place.unwrap().unwrap();
            let entries = [7, 1 << 40].map(|number| place.edge_entry(edge(number)));
            let index = indexes.get(id).unwrap();
            let told = entries
                .each_ref()
                .map(|(key, value)| index.edge(key, value));
            assert_eq!(told, [7, 1 << 40].map(|number| Some(edge(number))));
            let [first, second] = entries;
            assert_eq!(first.0 == second.0, sharing == Sharing::One);
            assert_eq!(index.edge(b"key", b"value"), None);
        }
    }

    #[test]
    fn a_vertex_has_all_its_edges_in_the_order_of_their_values() {
        let label = EdgeLabel::new(0x8000);
        let name = Name::new("i").unwrap();
        let [ada, bob] = [1, u32::MAX].map(vertex);
        let edge = |form: Form, [from, to]: [_; 2], number| Numbered {
            ends: Ends::new(from, form.label(label).unwrap(), to),
            number,
        };
        for (end, ends) in [(End::From, [ada, bob]), (End::To, [bob, ada])] {
            let of = (Carriers::EdgesAt(end, label), PROPERTY);
            let (indexes, id) = Indexes::default()
                .with((&name, Purpose::Asked), of, Sharing::Many)
                .unwrap();
            let index = indexes.get(id).unwrap();
            let building = indexes.building(id).unwrap().unwrap();
            let entry = |between, number, has: Option<i64>| {
                let kept = has.map(|has| record(&Value::Int64(has)));
                let kept = kept.unwrap_or_default();
                let places = building.places(Seen::Edge(label, &kept), &Nothing);
                let place = places.unwrap().pop();
                let place = place.unwrap();
                assert_eq!(place.sharing(), Sharing::Many);
                let edges = [Form::Numbered, Form::Packed].map(|form| edge(form, between, number));
                let entries = edges.map(|told| place.edge_entry(told));
                let told = entries.each_ref();
                let told = told.map(|(key, value)| index.edge(key, value));
                assert_eq!(told, edges.map(Some));
                let [(key, _), _] = entries;
                key
            };
            let keys = [(9, None), (8, Some(-1)), (3, Some(2)), (7, Some(2))]
                .map(|(number, value)| entry(ends, number, value));
            assert!(keys.is_sorted());
            let of_other = entry([ends[1], ends[0]], 1, Some(1));
            let shelf = Shelf::at(id, ada);
            let lies = |stretch: Option<Stretch>| {
                let stretch = stretch.unwrap();
                let is_in = |key: &Vec<u8>| stretch.start <= *key && *key < stretch.end;
                assert!(!is_in(&of_other), "of the other vertex");
                keys.each_ref().map(is_in)
            };
            assert_eq!(lies(shelf.all()), [true; 4]);
            assert_eq!(lies(shelf.nulls()), [true, false, false, false]);
            assert_eq!(lies(shelf.valued()), [false, true, true, true]);
            let sought = |op, value| Sought::Compared(op, Value::Int64(value));
            let less = shelf.both(&[sought(CmpOp::Lt, 2)]);
            assert_eq!(lies(less), [false, true, false, false], "no null is less");
            let between = shelf.both(&[sought(CmpOp::Ge, 0), sought(CmpOp::Lt, 9)]);
            assert_eq!(lies(between), [false, false, true, true]);
            assert_eq!(shelf.both(&[]), None);
            let partitions = [ada.vgp(), bob.vgp()];
            let stretches = index.stretches(id, &partitions);
            assert_eq!(stretches.len(), 2);
            let holds = |key: &Vec<u8>| {
                let mut held = stretches.iter();
                let held = held.find(|(_, stretch)| stretch.start <= *key && *key < stretch.end);
                held.map(|(partition, _)| *partition)
            };
            assert_eq!(holds(&keys[0]), Some(ada.vgp()));
            assert_eq!(index.edge(&keys[0][..20], b""), None);
        }
    }

    #[test]
    fn a_value_without_an_order_is_refused_and_leaves_no_entry() {
        let (indexes, _) = indexed(Sharing::Many);
        let endless = record(&Value::Float64(f64::INFINITY));
        let seen = Some(Seen::Node(&[LABEL], &endless));
        assert_eq!(indexes.upkeep([None, seen], &Nothing), Err(Unordered));
        assert_eq!(
            indexes.upkeep([seen, None], &Nothing),
            Ok(Upkeep::default())
        );
    }

    #[test]
    fn what_an_entry_of_contents_is_of_is_the_end_of_its_key() {
        let key: Vec<u8> = (0..40).collect();
        let edges = EdgeLabel::new(0x8000);
        for (carriers, value, begins) in [
            (Carriers::Nodes(LABEL), &[][..], 32),
            (Carriers::Edges(edges), &[], 16),
            (Carriers::Edges(edges), &[1], 24),
            (Carriers::EdgesAt(End::From, edges), &[], 16),
            (Carriers::EdgesAt(End::From, edges), &[1], 24),
        ] {
            let told = whom(carriers, &key, value);
            assert_eq!(told.first(), Some(&begins), "{carriers:?} {value:?}");
            assert_eq!(told.last(), Some(&39));
        }
    }
}
