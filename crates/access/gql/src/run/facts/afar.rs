//! The neighbors of vertices that other parts of the graph hold, as those told
//! of them.
//!
//! A hop leads only to the ends that later hops want, where the neighbors of
//! what these lead back to are at hand. Where another part has them, it tells
//! of them beside the rows that leave it, and they go wherever the rows do.
//!
//! ```text
//! afar  = count u32 (u64(vertex) along u16(label) u32(until) count u32 end*)*
//! along = 0 out | 1 in | 2 either
//! end   = u64(vertex)
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;

use lara_graph::EdgeLabel;
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_graph::GlobalVertexId;

use crate::plan::{Along, Closing};
use crate::row::Row;

const OUT: u8 = 0;
const IN: u8 = 1;
const EITHER: u8 = 2;

/// How many neighbors one hears of at most, of all vertices together: 8 MB of
/// them.
const MOST_HEARD: usize = 1 << 20;

/// How many neighbors of a vertex are told for each row that has a use for
/// them, at most. A row leads to several places, and each that is left out for
/// them is a row less to be sent to and fro, ten times as long as a neighbor.
pub(crate) const MOST_FOR_A_ROW: usize = 1 << 6;

/// Some edges of a vertex.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Side {
    pub vertex: GlobalVertexId,
    /// Which way they are taken from there.
    pub along: Along,
    /// Their label.
    pub label: EdgeLabel,
}

impl Side {
    /// The one that `closing` wants of `vertex`.
    pub(crate) const fn of(closing: &Closing, vertex: GlobalVertexId) -> Self {
        Self {
            vertex,
            along: closing.along,
            label: closing.label,
        }
    }
}

/// Where the edges of a side lead.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Told {
    /// The last step that wants to know.
    until: u32,
    /// Their other ends, ascending.
    ends: Arc<[GlobalVertexId]>,
}

/// What is known of the edges of vertices elsewhere.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Afar(BTreeMap<Side, Told>);

impl Afar {
    /// Whether nothing is.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether it is known where the edges of `side` lead.
    pub(crate) fn has(&self, side: &Side) -> bool {
        self.0.contains_key(side)
    }

    /// The other ends of the edges of `side`, ascending, if they are known.
    pub(crate) fn ends(&self, side: &Side) -> Option<&[GlobalVertexId]> {
        self.0.get(side).map(|told| &*told.ends)
    }

    /// Knows that the edges of `side` lead to `ends`, ascending, which no step
    /// after `until` wants to know.
    pub(crate) fn add(&mut self, side: Side, until: u32, ends: Vec<GlobalVertexId>) {
        let ends = ends.into();
        let _before = self.0.insert(side, Told { until, ends });
    }

    /// Knows what `other` does too, unless that is too much.
    pub(crate) fn extend(&mut self, other: Self) {
        let mut heard = self.len();
        for (side, told) in other.0 {
            heard = heard.saturating_add(told.ends.len());
            if heard > MOST_HEARD {
                return;
            }
            let _before = self.0.insert(side, told);
        }
    }

    /// How many ends are known.
    fn len(&self) -> usize {
        let ends = self.0.values().map(|told| told.ends.len());
        ends.fold(0, usize::saturating_add)
    }

    /// What is worth telling where `rows` go, each with the step it is at, that
    /// is not at hand there: what enough of them have a use for.
    pub(crate) fn worth_telling<'r>(
        &self,
        rows: impl Iterator<Item = (u32, &'r Row)>,
        is_at_hand: impl Fn(GlobalVertexId) -> bool,
    ) -> Self {
        if self.is_empty() {
            return Self::default();
        }
        let vertices: BTreeSet<_> = self.0.keys().map(|side| side.vertex).collect();
        let mut going: BTreeMap<(GlobalVertexId, u32), usize> = BTreeMap::new();
        for (step, row) in rows {
            let there = row.filled().filter_map(|(_, held)| held.vertex());
            for vertex in there.filter(|vertex| vertices.contains(vertex)) {
                let count = going.entry((vertex, step)).or_default();
                *count = count.saturating_add(1);
            }
        }
        let told = self.0.iter().filter(|(side, told)| {
            let counts = going.range((side.vertex, 0)..=(side.vertex, told.until));
            let count = counts.fold(0, |sum: usize, (_, count)| sum.saturating_add(*count));
            count > 0
                && told.ends.len() <= count.saturating_mul(MOST_FOR_A_ROW)
                && !is_at_hand(side.vertex)
        });
        Self(told.map(|(side, told)| (*side, told.clone())).collect())
    }

    /// Appends it.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.0.len())?;
        for (side, told) in &self.0 {
            out.extend_from_slice(&side.vertex.to_bits().to_le_bytes());
            out.push(match side.along {
                Along::Out => OUT,
                Along::In => IN,
                Along::Either => EITHER,
                Along::Neither => return Err(io::ErrorKind::InvalidInput.into()),
            });
            out.extend_from_slice(&side.label.id().to_le_bytes());
            out.extend_from_slice(&told.until.to_le_bytes());
            put_count(out, told.ends.len())?;
            out.extend(told.ends.iter().flat_map(|end| end.to_bits().to_le_bytes()));
        }
        Ok(())
    }

    /// Reads what [`Self::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let all = (0..reader.read::<u32>()?).map(|_| {
            let vertex = GlobalVertexId::decode(reader)?;
            let along = match reader.read::<u8>()? {
                OUT => Along::Out,
                IN => Along::In,
                EITHER => Along::Either,
                other => return Err(DecodeError::Tag(other)),
            };
            let label = EdgeLabel::new(reader.read()?);
            let until = reader.read()?;
            let ends = (0..reader.read::<u32>()?).map(|_| GlobalVertexId::decode(reader));
            let ends: Vec<_> = ends.collect::<Result<_, _>>()?;
            // They are searched as if they were.
            if !ends.is_sorted() {
                return Err(DecodeError::Invalid);
            }
            let side = Side {
                vertex,
                along,
                label,
            };
            let ends = ends.into();
            Ok((side, Told { until, ends }))
        });
        all.collect::<Result<_, _>>().map(Self)
    }
}

#[cfg(test)]
mod tests {
    use std::iter::once;

    use lara_graph::EdgeLabel;
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_graph::GlobalVertexId;

    use super::{Afar, MOST_FOR_A_ROW, MOST_HEARD, Side};
    use crate::plan::{Along, Slot};
    use crate::row::Row;
    use crate::row::element::Element;

    fn vertex(at: usize) -> GlobalVertexId {
        GlobalVertexId::from_bits(at.try_into().unwrap()).unwrap()
    }

    fn side(at: usize, along: Along) -> Side {
        Side {
            vertex: vertex(at),
            along,
            label: EdgeLabel::new(7),
        }
    }

    /// Of the vertex `at`, that the edges into it come from so many others,
    /// until the third step.
    fn told(at: usize, ends: usize) -> Afar {
        let mut afar = Afar::default();
        afar.add(side(at, Along::In), 3, (0..ends).map(vertex).collect());
        afar
    }

    fn bytes(afar: &Afar) -> Vec<u8> {
        let mut bytes = Vec::new();
        afar.encode(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn what_is_told_comes_back_as_it_was() {
        let mut afar = told(1, 3);
        for (along, until) in [(Along::Out, 1), (Along::Either, 2)] {
            afar.add(side(2, along), until, vec![vertex(5), vertex(5), vertex(9)]);
        }
        let bytes = bytes(&afar);
        let mut reader = Reader::new(&bytes);
        assert_eq!(Afar::decode(&mut reader), Ok(afar));
        assert_eq!(reader.finish(), Ok(()));
        let mut none = Afar::default();
        none.add(side(1, Along::Neither), 1, Vec::new());
        assert!(none.encode(&mut Vec::new()).is_err());
    }

    #[test]
    fn ends_in_no_order_and_ways_that_are_none_are_not_told() {
        let mut afar = Afar::default();
        afar.add(side(1, Along::In), 1, vec![vertex(2), vertex(1)]);
        let mut bytes = bytes(&afar);
        let read = |told: &[u8]| Afar::decode(&mut Reader::new(told));
        assert_eq!(read(&bytes), Err(DecodeError::Invalid));
        // Past the count and the vertex.
        bytes[12] = 3;
        assert_eq!(read(&bytes), Err(DecodeError::Tag(3)));
    }

    #[test]
    fn rows_hear_only_what_they_have_a_use_for() {
        let row = |at| Row::of([(Slot::FIRST, Element::Node(vertex(at)))]);
        let (rows, other) = ([row(1), row(1)], row(2));
        let is_told = |ends, steps: [u32; 2], here: Option<usize>| {
            let afar = told(1, ends);
            let going = steps.into_iter().zip(&rows).chain([(0, &other)]);
            let told = afar.worth_telling(going, |of| here.map(vertex) == Some(of));
            assert!(told.is_empty() || told == afar);
            !told.is_empty()
        };
        let most = MOST_FOR_A_ROW;
        assert!(is_told(2 * most, [2, 3], None));
        assert!(is_told(2 * most, [2, 3], Some(2)));
        assert!(!is_told(2 * most + 1, [2, 3], None), "it is too much");
        assert!(!is_told(2 * most, [2, 3], Some(1)), "it is there");
        assert!(is_told(most, [3, 4], None));
        assert!(!is_told(most + 1, [3, 4], None), "one is past its use");
        assert!(!is_told(0, [4, 4], None), "both are");
        let afar = told(3, 0);
        assert!(afar.worth_telling(once((0, &other)), |_| false).is_empty());
    }

    #[test]
    fn no_more_is_heard_than_one_can_hold() {
        let mut afar = told(1, 1);
        afar.extend(told(2, MOST_HEARD - 1));
        let sides = [1, 2, 3].map(|at| side(at, Along::In));
        assert_eq!(sides.map(|side| afar.has(&side)), [true, true, false]);
        afar.extend(told(3, 1));
        assert_eq!(sides.map(|side| afar.has(&side)), [true, true, false]);
        assert_eq!(afar.ends(&sides[0]), Some([vertex(0)].as_slice()));
        assert_eq!(afar.ends(&sides[2]), None);
    }
}
