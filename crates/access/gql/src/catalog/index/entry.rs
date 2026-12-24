//! The entries of indexes, and where a look for a value finds them.
//!
//! ```text
//! many to a value: 0xFF 0xFF | 'X' | index u32 | value | vertex u64 -> nothing
//! one to a value:  0xFF 0xFF | 'X' | index u32 | value              -> vertex u64
//! edges:           0xFF 0xFF | 'X' | index u32 | value | from u64 | number u64 -> to u64
//! one to a value:  0xFF 0xFF | 'X' | index u32 | value -> from u64 | number u64 | to u64
//! ```
//!
//! Integers are big-endian, and `value` sorts as GQL compares values. No
//! slot begins with these bytes ([`Slot`](oleaph_graph::Vgp)s end long
//! before), so a shard may split an index anywhere.

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::ast::CmpOp;
use leaph_gql::{Value, range_bounds, text_prefix_range_bounds, value_to_index_key_bytes};
use oleaph_data::Record;
use oleaph_graph::{Ends, GlobalVertexId};

use super::{IndexId, Sharing};

/// What the keys of every index begin with: past the last slot, where no
/// name's key is.
const INDEXED: [u8; 3] = [0xFF, 0xFF, b'X'];

/// How many bytes of a value an entry has: those of a longer one that begins
/// alike lie together, told apart by a hash of the whole.
const LONGEST: usize = 256;

/// What the hash is of.
const WHOLE: &str = "oleaph 2026-12 the whole of an indexed value";

/// Why a value cannot be told of by an index: it is not finite, or is of a
/// kind that has no order. A vertex of the index may not have it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("an index cannot order the value")]
#[non_exhaustive]
pub struct Unordered;

/// Where an index has a value, whatever has it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    key: Vec<u8>,
    sharing: Sharing,
}

impl Place {
    /// That of the value that is kept as `kept`, in an index of such
    /// `sharing` whose number is `id`; `None` for a null.
    pub(super) fn of(
        id: IndexId,
        sharing: Sharing,
        kept: &[u8],
    ) -> Result<Option<Self>, Unordered> {
        let value = Value::from_binary_bytes(kept).map_err(|_| Unordered)?;
        let value = value_to_index_key_bytes(&value).map_err(|_| Unordered)?;
        Ok(value.map(|value| Self {
            key: place(id, &cut(value)),
            sharing,
        }))
    }

    /// How many may have the value: with [`Sharing::One`], there
    /// must be nothing yet where an entry goes.
    #[must_use]
    pub const fn sharing(&self) -> Sharing {
        self.sharing
    }

    /// The entry there that tells of `vertex`: its key, and what it keeps.
    #[must_use]
    pub fn entry(&self, vertex: GlobalVertexId) -> (Vec<u8>, Vec<u8>) {
        let mut key = self.key.clone();
        let vertex = vertex.to_bits().to_be_bytes();
        match self.sharing {
            Sharing::Many => {
                key.extend_from_slice(&vertex);
                (key, Vec::new())
            }
            Sharing::One => (key, vertex.to_vec()),
        }
    }

    /// The entry there that tells of `edge`.
    #[must_use]
    pub fn edge_entry(&self, edge: Numbered) -> (Vec<u8>, Vec<u8>) {
        let (mut key, mut value) = (self.key.clone(), Vec::new());
        let which = match self.sharing {
            Sharing::Many => &mut key,
            Sharing::One => &mut value,
        };
        which.extend_from_slice(&edge.ends.from().to_bits().to_be_bytes());
        which.extend_from_slice(&edge.number.to_be_bytes());
        value.extend_from_slice(&edge.ends.to().to_bits().to_be_bytes());
        (key, value)
    }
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

/// An edge that has properties: its ends, with the label of such edges, and
/// the number that it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_structs, reason = "that says which it is")]
pub struct Numbered {
    /// Its ends.
    pub ends: Ends,
    /// Its number, which no other edge that leaves the same vertex has.
    pub number: u64,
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
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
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

    /// What is in both, which may be nothing.
    pub(crate) fn and(self, other: Self) -> Self {
        Self {
            start: self.start.max(other.start),
            end: self.end.min(other.end),
        }
    }

    /// Whether nothing is in it.
    pub(crate) fn is_empty(&self) -> bool {
        self.start >= self.end
    }
}

impl Sought {
    /// Where the entries of it lie in index `id`: none lies elsewhere.
    /// `None` when an index is no help.
    #[must_use]
    pub fn stretch(&self, id: IndexId) -> Option<Stretch> {
        if let Self::Compared(CmpOp::Eq, value) = self {
            let start = place(id, &cut(value_to_index_key_bytes(value).ok()??));
            let end = after(&start)?;
            return Some(Stretch { start, end });
        }
        let (low, high) = bounds(self)?;
        let low = low.get(..LONGEST).unwrap_or(&low);
        let high = match high.get(..LONGEST) {
            // Entries that begin so may be of values below it.
            Some(begun) if high.len() > LONGEST => after(begun)?,
            _ => high,
        };
        Some(Stretch {
            start: place(id, low),
            end: place(id, &high),
        })
    }
}

/// The vertex that the entry at `key`, which keeps `value`, tells of in an
/// index of such `sharing`.
pub(super) fn vertex(sharing: Sharing, key: &[u8], value: &[u8]) -> Option<GlobalVertexId> {
    let vertex = match sharing {
        Sharing::Many => key.last_chunk::<8>(),
        Sharing::One => value.first_chunk::<8>(),
    };
    GlobalVertexId::from_bits(u64::from_be_bytes(*vertex?))
}

/// The edge, of those with properties of `label`, that the entry at `key`,
/// which keeps `value`, tells of in an index of such `sharing`.
pub(super) fn edge(
    label: EdgeLabel,
    sharing: Sharing,
    key: &[u8],
    value: &[u8],
) -> Option<Numbered> {
    let (which, to) = value.split_last_chunk::<8>()?;
    let which = match sharing {
        Sharing::Many => key,
        Sharing::One => which,
    };
    let (from, number) = which.split_last_chunk::<8>()?;
    let end = |bytes: &[u8; 8]| GlobalVertexId::from_bits(u64::from_be_bytes(*bytes));
    let [from, to] = [from.last_chunk::<8>()?, to].map(end);
    Some(Numbered {
        ends: Ends::new(from?, label, to?),
        number: u64::from_be_bytes(*number),
    })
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

/// The key of `value` in index `id`.
fn place(id: IndexId, value: &[u8]) -> Vec<u8> {
    let mut key = Vec::with_capacity(value.len().saturating_add(15));
    key.extend_from_slice(&INDEXED);
    key.extend_from_slice(&id.0.to_be_bytes());
    key.extend_from_slice(value);
    key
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

/// All the keys of index `id`.
#[must_use]
pub fn all(id: IndexId) -> Option<Stretch> {
    let start = place(id, &[]);
    let end = after(&start)?;
    Some(Stretch { start, end })
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use lara_graph::{EdgeLabel, NodeId, NodeLabel};
    use leaph_gql::Value;
    use leaph_gql::ast::CmpOp;
    use leaph_gql_eval::scalar::compare_property_values;
    use oleaph_data::{PropertyId, Record};
    use oleaph_graph::{Ends, GlobalVertexId, Vgp};
    use proptest::prelude::*;

    use super::{IndexId, Numbered, Place, Seen, Sharing, Sought, Stretch, Unordered, Upkeep, all};
    use crate::catalog::index::{Indexes, Phase};
    use crate::catalog::name::Name;
    use crate::catalog::numbers::with_properties;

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

    const LABEL: NodeLabel = NodeLabel::new(0x8000);
    const PROPERTY: PropertyId = PropertyId::new(0x8001);

    fn vertex(number: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(3), NodeId::new(number))
    }

    fn indexed(sharing: Sharing) -> (Indexes, IndexId) {
        let name = Name::new("i").unwrap();
        Indexes::default()
            .with(&name, (LABEL.into(), PROPERTY), sharing)
            .unwrap()
    }

    fn record(value: &Value) -> Record {
        Record::of([(PROPERTY, value.to_binary_bytes().unwrap())]).unwrap()
    }

    /// The entry of `vertex` when it has `value`.
    fn entry(indexes: &Indexes, of: GlobalVertexId, has: &Value) -> (Vec<u8>, Vec<u8>) {
        let upkeep = indexes.upkeep(None, Some(Seen::Node(&[LABEL], &record(has))));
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
            let whole = all(id).unwrap();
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
            Place::of(id, Sharing::One, &kept)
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
            assert_eq!(indexes.upkeep(had, after).as_ref(), Ok(expected), "{why}");
        }
        let gained = indexes.upkeep(None, had).unwrap();
        assert_eq!((gained.lost, gained.gained), (Vec::new(), at(&one)));
        let mut later = indexes;
        for phase in [Phase::Ready, Phase::Leaving, Phase::Gone] {
            assert_eq!(
                later.upkeep(had, None),
                Ok(lost.clone()),
                "before {phase:?}"
            );
            later = later.advanced(id, phase).unwrap();
        }
        assert_eq!(later.upkeep(had, None), Ok(none), "not kept");
    }

    #[test]
    fn the_entry_of_an_edge_tells_which_it_is_and_its_ends() {
        let label = EdgeLabel::new(0x8000);
        let edge = |number| Numbered {
            ends: Ends::new(vertex(1), with_properties(label).unwrap(), vertex(2)),
            number,
        };
        let kept = Value::Int64(1).to_binary_bytes().unwrap();
        for sharing in [Sharing::Many, Sharing::One] {
            let name = Name::new("i").unwrap();
            let of = (label.into(), PROPERTY);
            let (indexes, id) = Indexes::default().with(&name, of, sharing).unwrap();
            let place = Place::of(id, sharing, &kept).unwrap().unwrap();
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
    fn a_value_without_an_order_is_refused_and_leaves_no_entry() {
        let (indexes, _) = indexed(Sharing::Many);
        let endless = record(&Value::Float64(f64::INFINITY));
        let seen = Some(Seen::Node(&[LABEL], &endless));
        assert_eq!(indexes.upkeep(None, seen), Err(Unordered));
        assert_eq!(indexes.upkeep(seen, None), Ok(Upkeep::default()));
    }
}
