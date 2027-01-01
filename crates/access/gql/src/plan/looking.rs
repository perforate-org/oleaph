//! What a look into an index is for.

use std::sync::Arc;

use lara_graph::NodeLabel;
use leaph_gql::ast::CmpOp;
use oleaph_data::{Likeness, PropertyId, Reading as Read, Shape};

use super::Slot;
use super::expr::Expr;
use crate::catalog::index::IndexId;
use crate::catalog::index::contents::Test;
use crate::catalog::index::readable::Readable;

/// A look into an index, for what has such values there in one of some ways. It
/// may find a few others.
#[derive(Debug, Clone)]
pub(crate) struct Lookup {
    /// The index.
    pub index: Readable,
    /// The ways, one at least.
    pub ways: Vec<Way>,
}

/// A way in which the values of an index may be wanted.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Way {
    /// What the values are under the first properties of the index, one of each.
    pub alike: Vec<Alike>,
    /// What the value under the next one stands so to: `value op expr`.
    pub by: Vec<(CmpOp, Expr)>,
    /// What is in the values of an index of contents, which has nothing else to go by.
    pub holding: Vec<Holding>,
}

/// What is asked of a value of which an index has the contents.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Holding {
    /// Which of those that the index goes by the value is under.
    pub part: u8,
    /// What it is asked for.
    pub test: Test,
    /// And with what.
    pub with: Expr,
}

/// What a value is to be equal to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Alike {
    /// This.
    This(Expr),
    /// One of these.
    Any(Vec<Expr>),
    /// An entry of this list.
    In(Expr),
}

/// The entries of an index that lie together, for what has such values under the
/// first properties.
#[derive(Debug, Clone)]
pub(crate) struct Reading {
    /// The index.
    pub index: Readable,
    /// What the values are under the first properties of the index, one of each.
    pub alike: Vec<Expr>,
    /// What the value under the next one stands so to: `value op expr`.
    pub by: Vec<(CmpOp, Expr)>,
}

/// The vertices that are nearest to something, a few for each that is asked for.
#[derive(Debug, Clone)]
pub(crate) struct Nearest {
    /// The place of the vertex.
    pub vertex: Slot,
    /// Where goes how near it is, and how that is told.
    pub put: (Slot, Nearness),
    /// The index, and what it reads.
    pub index: IndexId,
    pub reading: Read,
    /// What they are to be near to.
    pub to: Expr,
    /// The words that their texts are to go with too, if any.
    pub words: Option<Wanted>,
    /// What the best of them are looked at again for, if anything.
    pub again: Option<Again>,
    /// How many of them there are to be at most.
    pub most: Expr,
    /// What is asked for once for all rows that have the same in these places.
    pub by: Vec<Slot>,
    /// Which vertices there are to choose from.
    pub among: Candidates,
    /// What is found by way of them, and instead of them, if anything is.
    pub onward: Option<Onward>,
}

/// Vertices that are linked to much of what a search found.
#[derive(Debug, Clone)]
pub(crate) struct Onward {
    /// The place of the vertex.
    pub vertex: Slot,
    /// The label that they have; `None` where none has it.
    pub label: Option<NodeLabel>,
    /// How many links they are away at most, where something says it.
    pub reach: Option<u8>,
    /// How many of them there are to be at most.
    pub most: Expr,
    /// How much their links count for, where something says it.
    pub pulls: Option<Expr>,
}

/// Words that what is near to something is to go with too.
#[derive(Debug, Clone)]
pub(crate) struct Wanted {
    /// The index of the texts.
    pub index: IndexId,
    /// The words.
    pub words: Expr,
    /// What of the two rankings counts.
    pub by: Counts,
    /// How much the words count for, and how near it is: each as it does by itself
    /// where nothing says it.
    pub weights: (Option<Expr>, Option<Expr>),
}

/// What of two rankings counts where they are put together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Counts {
    /// The scores.
    Scores,
    /// The places.
    Places,
}

/// What the best are looked at again for, more closely.
#[derive(Debug, Clone)]
pub(crate) struct Again {
    /// The index of what the texts mean.
    pub index: IndexId,
    /// What they are to answer.
    pub to: Expr,
    /// How much that counts for, where something says it.
    pub share: Option<Expr>,
}

/// How it is told how near something is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Nearness {
    /// By a number that is greater the nearer it is.
    Score,
    /// By [how far](crate::catalog::index::farness::distance) it is, by what they are near.
    Distance(Likeness),
}

/// Which vertices a few are chosen from.
#[derive(Debug, Clone)]
pub(crate) enum Candidates {
    /// Those that the rows have.
    Rows,
    /// All of a label, which no row has yet.
    Labeled(Labeled),
}

/// The vertices of a label, a few at a time, those first whose vectors are nearest to
/// something.
///
/// That is as an index has them, which is not quite the order of how far they are, and
/// without that. After them come all others, and among the first whatever the query
/// wrote, which the index does not have.
#[derive(Debug, Clone)]
pub(crate) struct Closest {
    /// The place of the vertex.
    pub vertex: Slot,
    /// The index, and what the vectors are like that it has.
    pub index: IndexId,
    pub shape: Shape,
    /// What they are to be near to.
    pub to: Expr,
    /// Which there are to choose from: the index tells all that is asked of them, and
    /// they are still to be seen to be so.
    pub among: Labeled,
    /// How many there are first.
    pub first: u32,
    /// Where the last row of those for a row says what comes after it, if anything
    /// may.
    pub rest: Slot,
}

/// The vertices of a label of which some conditions are true.
#[derive(Debug, Clone)]
pub(crate) struct Labeled {
    pub label: NodeLabel,
    /// The conditions.
    pub whose: Vec<Expr>,
    /// The properties that the index has of each.
    pub beside: Arc<[PropertyId]>,
}

/// What is asked of a property: to compare so with one of some values.
pub(crate) type Asked = (PropertyId, CmpOp, Alike);

impl Lookup {
    /// The expressions it is made of.
    pub(super) fn exprs(&mut self) -> Vec<&mut Expr> {
        self.ways.iter_mut().flat_map(Way::exprs).collect()
    }

    /// What it reads, if that lies together.
    pub(super) fn reading(&self) -> Option<Reading> {
        let [way] = self.ways.as_slice() else {
            return None;
        };
        if !way.holding.is_empty() {
            return None;
        }
        let alike = way.alike.iter().map(Alike::this);
        Some(Reading {
            index: self.index.clone(),
            alike: alike.map(Option::<&Expr>::cloned).collect::<Option<_>>()?,
            by: way.by.clone(),
        })
    }
}

impl Way {
    fn exprs(&mut self) -> Vec<&mut Expr> {
        let by = self.by.iter_mut().map(|(_, value)| value);
        let alike = self.alike.iter_mut().flat_map(Alike::exprs);
        let holding = self.holding.iter_mut().map(|holding| &mut holding.with);
        alike.chain(by).chain(holding).collect()
    }
}

impl Alike {
    /// One of `all`.
    pub(super) fn of(mut all: Vec<Expr>) -> Self {
        match (all.pop(), all.is_empty()) {
            (Some(one), true) => Self::This(one),
            (last, _) => Self::Any(all.into_iter().chain(last).collect()),
        }
    }

    /// The one that it is, if there is no other.
    pub(crate) const fn this(&self) -> Option<&Expr> {
        match self {
            Self::This(one) => Some(one),
            Self::Any(_) | Self::In(_) => None,
        }
    }

    /// The expressions it is made of.
    pub(super) fn exprs(&mut self) -> Vec<&mut Expr> {
        match self {
            Self::This(one) | Self::In(one) => vec![one],
            Self::Any(all) => all.iter_mut().collect(),
        }
    }
}

impl Reading {
    /// The expressions it is made of.
    pub(super) fn exprs(&mut self) -> Vec<&mut Expr> {
        let by = self.by.iter_mut().map(|(_, value)| value);
        self.alike.iter_mut().chain(by).collect()
    }
}

impl From<&Reading> for Lookup {
    fn from(reading: &Reading) -> Self {
        let way = Way {
            alike: reading.alike.iter().cloned().map(Alike::This).collect(),
            by: reading.by.clone(),
            holding: Vec::new(),
        };
        Self {
            index: reading.index.clone(),
            ways: vec![way],
        }
    }
}

impl Wanted {
    /// The expressions that it is made of.
    pub(super) fn exprs(&mut self) -> impl Iterator<Item = &mut Expr> {
        let (words, near) = &mut self.weights;
        let weights = words.iter_mut().chain(near);
        std::iter::once(&mut self.words).chain(weights)
    }
}

impl Again {
    /// The expressions that it is made of.
    pub(super) fn exprs(&mut self) -> impl Iterator<Item = &mut Expr> {
        std::iter::once(&mut self.to).chain(&mut self.share)
    }
}

impl Onward {
    /// The expressions that it is made of.
    pub(super) fn exprs(&mut self) -> impl Iterator<Item = &mut Expr> {
        std::iter::once(&mut self.most).chain(&mut self.pulls)
    }
}

impl Closest {
    /// The expressions it is made of.
    pub(crate) fn exprs(&mut self) -> Vec<&mut Expr> {
        let whose = self.among.whose.iter_mut();
        whose.chain([&mut self.to]).collect()
    }
}

impl Nearest {
    /// The expressions that it is made of.
    pub(super) fn exprs(&mut self) -> Vec<&mut Expr> {
        let whose = match &mut self.among {
            Candidates::Rows => &mut [][..],
            Candidates::Labeled(labeled) => &mut labeled.whose,
        };
        [&mut self.to, &mut self.most]
            .into_iter()
            .chain(self.words.iter_mut().flat_map(Wanted::exprs))
            .chain(self.again.iter_mut().flat_map(Again::exprs))
            .chain(self.onward.iter_mut().flat_map(Onward::exprs))
            .chain(whose)
            .collect()
    }

    /// The place of the vertices that rows have from then on.
    pub(crate) const fn found(&self) -> Slot {
        match &self.onward {
            Some(onward) => onward.vertex,
            None => self.vertex,
        }
    }

    /// The places that it reads besides, or fills.
    pub(super) fn places(&self) -> Vec<Slot> {
        let (put, _) = self.put;
        let by = self.by.iter().copied();
        by.chain([self.vertex, self.found(), put]).collect()
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::CmpOp;

    use oleaph_data::{Likeness, PropertyId, Reading as Read, Shape};

    use super::{
        Again, Candidates, Closest, Counts, IndexId, Labeled, Nearest, Nearness, NodeLabel, Onward,
        Reading, Slot, Wanted,
    };
    use crate::Catalog;
    use crate::catalog::table::alteration::tests::{PERSON, done, indexed};
    use crate::plan::Expr;

    #[test]
    fn all_that_an_index_is_looked_into_for_is_of_it() {
        let (people, rows) = done(&Catalog::default(), PERSON);
        let (people, _) = indexed(&people, "ages", rows, "age");
        let one = |number| Expr::Constant(Value::Int64(number));
        let mut reading = Reading {
            index: people.readable(rows.carriers()).next().unwrap(),
            alike: vec![one(1), one(2)],
            by: vec![(CmpOp::Gt, one(3))],
        };
        assert_eq!(reading.exprs(), [&one(1), &one(2), &one(3)]);
    }

    #[test]
    fn all_that_the_closest_are_found_by_is_of_it() {
        let one = |number| Expr::Constant(Value::Int64(number));
        let mut closest = Closest {
            vertex: Slot(0),
            index: IndexId::new(1),
            shape: Shape::new(2, Likeness::Cosine).unwrap(),
            to: one(1),
            among: Labeled {
                label: NodeLabel::new(1),
                whose: vec![one(2), one(3)],
                beside: [PropertyId::new(1)].into(),
            },
            first: 1,
            rest: Slot(1),
        };
        assert_eq!(closest.exprs(), [&one(2), &one(3), &one(1)]);
    }

    #[test]
    fn all_that_a_search_says_is_of_it() {
        let index = IndexId::new(1);
        let one = |number| Expr::Constant(Value::Int64(number));
        let mut nearest = Nearest {
            vertex: Slot(0),
            put: (Slot(1), Nearness::Score),
            index,
            reading: Read::Meaning,
            to: one(1),
            words: Some(Wanted {
                index,
                words: one(3),
                by: Counts::Scores,
                weights: (Some(one(4)), Some(one(5))),
            }),
            again: Some(Again {
                index,
                to: one(6),
                share: Some(one(7)),
            }),
            most: one(2),
            by: Vec::new(),
            among: Candidates::Labeled(Labeled {
                label: NodeLabel::new(1),
                whose: vec![one(8)],
                beside: [PropertyId::new(1)].into(),
            }),
            onward: None,
        };
        assert_eq!(nearest.places(), [Slot(0), Slot(0), Slot(1)]);
        nearest.onward = Some(Onward {
            vertex: Slot(2),
            label: None,
            reach: None,
            most: one(9),
            pulls: Some(one(10)),
        });
        assert_eq!(nearest.places(), [Slot(0), Slot(2), Slot(1)]);
        let mut all: Vec<_> = nearest
            .exprs()
            .into_iter()
            .map(|read| read.clone())
            .collect();
        all.sort_by_key(|read| format!("{read:?}"));
        assert_eq!(all, [1, 10, 2, 3, 4, 5, 6, 7, 8, 9].map(one));
    }
}
