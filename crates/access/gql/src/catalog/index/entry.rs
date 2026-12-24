//! The entries of indexes, and where a look for a value finds them.
//!
//! ```text
//! many to a value: 0xFF 0xFF | 'X' | index u32 | value | vertex u64 -> nothing
//! one to a value:  0xFF 0xFF | 'X' | index u32 | value              -> vertex u64
//! ```
//!
//! Integers are big-endian, and `value` sorts as GQL compares values. No
//! slot begins with these bytes ([`Slot`](oleaph_graph::Vgp)s end long
//! before), so a shard may split an index anywhere.

use lara_graph::NodeLabel;
use leaph_gql::ast::CmpOp;
use leaph_gql::{Value, range_bounds, text_prefix_range_bounds, value_to_index_key_bytes};
use oleaph_data::Record;
use oleaph_graph::GlobalVertexId;

use super::{Index, IndexId, Sharing};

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

/// What a transaction that changes a vertex does to the entries of indexes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Upkeep {
    /// The entry of a value the vertex has no more goes.
    Remove(Vec<u8>),
    /// An entry comes.
    Put {
        /// Its key.
        key: Vec<u8>,
        /// What it keeps there.
        value: Vec<u8>,
        /// How many vertices may have the value: with [`Sharing::One`],
        /// there must be nothing at the key.
        sharing: Sharing,
    },
}

/// A key and what is kept there.
pub(super) type Entry = (Vec<u8>, Vec<u8>);

/// What a vertex is to indexes: the labels it carries, and what it keeps.
pub type Seen<'v> = (&'v [NodeLabel], &'v Record);

/// The entry of `vertex` in `index`, whose number is `id`, for what it keeps
/// under the property; `None` for a null.
pub(super) fn entry(
    id: IndexId,
    index: &Index,
    kept: &[u8],
    vertex: GlobalVertexId,
) -> Result<Option<Entry>, Unordered> {
    let value = Value::from_binary_bytes(kept).map_err(|_| Unordered)?;
    let Some(value) = value_to_index_key_bytes(&value).map_err(|_| Unordered)? else {
        return Ok(None);
    };
    let mut key = place(id, &cut(value));
    let vertex = vertex.to_bits().to_be_bytes();
    Ok(Some(match index.sharing {
        Sharing::Many => {
            key.extend_from_slice(&vertex);
            (key, Vec::new())
        }
        Sharing::One => (key, vertex.to_vec()),
    }))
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
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stretch {
    /// The first key.
    pub start: Vec<u8>,
    /// The first key after it.
    pub end: Vec<u8>,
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

    use lara_graph::{NodeId, NodeLabel};
    use leaph_gql::Value;
    use leaph_gql::ast::CmpOp;
    use leaph_gql_eval::scalar::compare_property_values;
    use oleaph_data::{PropertyId, Record};
    use oleaph_graph::{GlobalVertexId, Vgp};
    use proptest::prelude::*;

    use super::{IndexId, Sharing, Sought, Unordered, Upkeep, all};
    use crate::catalog::index::{Indexes, Phase};
    use crate::catalog::name::Name;

    const LABEL: NodeLabel = NodeLabel::new(0x8000);
    const PROPERTY: PropertyId = PropertyId::new(0x8001);

    fn vertex(number: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(3), NodeId::new(number))
    }

    fn indexed(sharing: Sharing) -> (Indexes, IndexId) {
        let name = Name::new("i").unwrap();
        Indexes::default()
            .with(&name, (LABEL, PROPERTY), sharing)
            .unwrap()
    }

    fn record(value: &Value) -> Record {
        Record::of([(PROPERTY, value.to_binary_bytes().unwrap())]).unwrap()
    }

    /// The entry of `vertex` when it has `value`.
    fn entry(indexes: &Indexes, of: GlobalVertexId, has: &Value) -> (Vec<u8>, Vec<u8>) {
        let put = indexes.upkeep(of, None, Some((&[LABEL], &record(has))));
        match put.unwrap().as_slice() {
            [Upkeep::Put { key, value, .. }] => (key.clone(), value.clone()),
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
    fn the_entry_of_a_vertex_follows_what_it_is() {
        let (indexes, id) = indexed(Sharing::One);
        let [one, same, two] = [Value::Int64(1), Value::Float64(1.0), Value::Int64(2)];
        let of = vertex(7);
        let [first, equal, second, null] = [&one, &same, &two, &Value::Null].map(record);
        let nothing = Record::default();
        let upkeep = |before, after| indexes.upkeep(of, before, after).unwrap();
        let (key, _) = entry(&indexes, of, &one);
        let (other, kept) = entry(&indexes, of, &two);
        let put = Upkeep::Put {
            key: other,
            value: kept,
            sharing: Sharing::One,
        };
        let labels = [NodeLabel::new(0x8003), LABEL];
        let had = Some((labels.as_slice(), &first));
        let gone = [Upkeep::Remove(key)];
        assert_eq!(
            upkeep(had, Some((&labels, &second))),
            [gone.as_slice(), &[put]].concat()
        );
        assert_eq!(upkeep(had, had), [], "nothing changed");
        assert_eq!(upkeep(had, Some((&labels, &equal))), [], "it is as much");
        assert_eq!(upkeep(had, None), gone, "the vertex goes");
        assert_eq!(upkeep(had, Some((&labels[..1], &first))), gone);
        assert_eq!(upkeep(had, Some((&labels, &nothing))), gone);
        assert_eq!(upkeep(None, Some((&labels, &null))), [], "no value");
        let mut last = indexes;
        for phase in [Phase::Ready, Phase::Leaving, Phase::Gone] {
            assert_eq!(last.upkeep(of, had, None).unwrap().len(), 1, "{phase:?}");
            last = last.advanced(id, phase).unwrap();
        }
        assert_eq!(last.upkeep(of, had, None), Ok(Vec::new()), "not kept");
    }

    #[test]
    fn a_value_without_an_order_is_refused_and_leaves_no_entry() {
        let (indexes, _) = indexed(Sharing::Many);
        let endless = record(&Value::Float64(f64::INFINITY));
        let seen = Some(([LABEL].as_slice(), &endless));
        assert_eq!(indexes.upkeep(vertex(1), None, seen), Err(Unordered));
        assert_eq!(indexes.upkeep(vertex(1), seen, None), Ok(Vec::new()));
    }
}
