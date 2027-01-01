//! A search among the paths of several parts.

pub(crate) mod later;

use std::collections::BTreeSet;

use oleaph_paths::parted::{self, Read};

use self::later::Later;
use super::expr::Expr;
use super::expr::reads;
use super::{Asked, Chosen, Hop, Once, Reach, Slot};

/// Paths of several parts, of which some are taken for every two vertices that
/// they lie between: which are the shortest is told of all parts together.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Search {
    parts: Vec<Part>,
    once: Once,
    chosen: Chosen,
    walk: Option<Slot>,
}

/// A part of a path.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Part {
    /// The walks it may be, each part from where the one before it leads.
    pub hop: Hop,
    /// Whether two paths that differ in where it ends are two.
    pub told: parted::Told,
    /// What is true of the vertex that it leads to. They read the places of those
    /// before it too.
    pub conditions: Vec<Expr>,
}

/// What is asked of a vertex for a part to end there.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Arrival {
    /// What is true of it.
    pub conditions: Vec<Expr>,
    /// The place that has it already.
    pub same: Option<Slot>,
    /// What later parts read of it.
    pub later: Later,
}

impl Search {
    /// The `chosen` of the paths of `parts` that come `once` to some things.
    pub(crate) const fn of(parts: Vec<Part>, once: Once, chosen: Chosen) -> Self {
        Self {
            parts,
            once,
            chosen,
            walk: None,
        }
    }

    /// It, with the path itself in `walk`.
    pub(crate) fn with_walk(self, walk: Option<Slot>) -> Self {
        Self { walk, ..self }
    }

    pub(crate) fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// The last part, to change where it leads.
    pub(crate) fn last_mut(&mut self) -> Option<&mut Part> {
        self.parts.last_mut()
    }

    pub(crate) const fn once(&self) -> Once {
        self.once
    }

    pub(crate) const fn chosen(&self) -> Chosen {
        self.chosen
    }

    /// The place of the path.
    pub(crate) const fn walk(&self) -> Option<Slot> {
        self.walk
    }

    /// What it computes on the way.
    pub(crate) fn exprs(&mut self) -> impl Iterator<Item = &mut Expr> {
        self.parts.iter_mut().flat_map(|part| {
            let of_edges = part.hop.exprs();
            of_edges.into_iter().chain(&mut part.conditions)
        })
    }

    /// The places that it reads or fills, but for its [`Self::exprs`].
    pub(crate) fn places(&self) -> impl Iterator<Item = Slot> {
        let places = self.parts.iter().flat_map(|part| part.hop.places());
        places.chain(self.walk)
    }

    /// The places that it reads of the rows before it, besides where the paths
    /// begin and end.
    pub(crate) fn reads(&self) -> BTreeSet<Slot> {
        let mut own = BTreeSet::new();
        let mut all = BTreeSet::new();
        for (part, read) in self.parts.iter().zip(self.each_reads()) {
            all.extend(read.difference(&own));
            own.extend(part.hop.to.filled());
        }
        all
    }

    /// Its parts, as a search for the paths goes by them.
    pub(crate) fn shape(&self) -> Vec<parted::Part> {
        let read: Vec<_> = self.each_reads().collect();
        let parts = self.parts.iter().enumerate();
        let parts = parts.map(|(nth, part)| {
            let (least, most) = part.lengths();
            let asked = if part.conditions.is_empty() && self.same(nth).is_none() {
                parted::Asked::Nothing
            } else {
                parted::Asked::Something
            };
            let shape = parted::Part::of(least, most).ending(part.told, asked);
            let reader = part.hop.to.filled();
            let reader = reader.and_then(|slot| read.iter().rposition(|read| read.contains(&slot)));
            reader.map_or(shape, |until| shape.kept_until(until))
        });
        parts.collect()
    }

    /// What is asked of the vertex that ends the part `nth`, as far as it is to be
    /// `read`.
    pub(crate) fn ending(&self, nth: usize, read: Read) -> Arrival {
        let conditions = self.parts.get(nth).map(|part| part.conditions.iter());
        let conditions = conditions.into_iter().flatten();
        let conditions = conditions.filter(|one| self.is_read(one, nth, read));
        let is_same_read = read == Read::All || !self.is_same_across(nth);
        Arrival {
            conditions: conditions.cloned().collect(),
            same: self.same(nth).filter(|_| is_same_read),
            later: match read {
                Read::All => self.later(nth),
                Read::Here => Later::NOTHING,
            },
        }
    }

    /// The conditions on each edge of the part `nth`, as far as they are to be `read`.
    pub(crate) fn of_edges(&self, nth: usize, read: Read) -> Vec<(&Asked, &Expr)> {
        let asked = self.parts.get(nth).map(Part::of_edges);
        let asked = asked.into_iter().flatten();
        asked
            .filter(|(_, one)| self.is_read(one, nth, read))
            .collect()
    }

    /// Whether `expr`, which the part `nth` asks, is among what is to be `read`.
    fn is_read(&self, expr: &Expr, nth: usize, read: Read) -> bool {
        read == Read::All || !self.is_across(expr, nth)
    }

    /// What the parts after the part `nth` read of the vertex that ends it.
    fn later(&self, nth: usize) -> Later {
        let slot = self.parts.get(nth).and_then(|part| part.hop.to.filled());
        let Some(slot) = slot else {
            return Later::NOTHING;
        };
        let after = nth.saturating_add(1);
        if (after..self.parts.len()).any(|later| self.same(later) == Some(slot)) {
            return Later::All;
        }
        let parts = self.parts.iter().skip(after);
        Later::of(slot, parts.flat_map(Part::conditions))
    }

    /// Whether `expr`, which a part asks, reads where another part ended.
    fn is_across(&self, expr: &Expr, nth: usize) -> bool {
        let mut read = BTreeSet::new();
        reads(&mut expr.clone(), &mut read);
        let before = self.parts.iter().take(nth);
        let mut ends = before.filter_map(|part| part.hop.to.filled());
        ends.any(|slot| read.contains(&slot))
    }

    /// Whether the part `nth` leads to where an earlier one did.
    fn is_same_across(&self, nth: usize) -> bool {
        let mut before = self.parts.iter().take(nth);
        let same = self.same(nth);
        same.is_some_and(|slot| before.any(|part| part.hop.to.filled() == Some(slot)))
    }

    /// The place that has the vertex already to which the part `nth` is to lead,
    /// if it is not the last: that goes where the paths do.
    fn same(&self, nth: usize) -> Option<Slot> {
        let (_, inner) = self.parts.split_last()?;
        inner.get(nth)?.hop.to.met()
    }

    /// The places that each part reads of what is there before it.
    fn each_reads(&self) -> impl Iterator<Item = BTreeSet<Slot>> {
        let parts = self.parts.iter().enumerate();
        parts.map(|(nth, part)| {
            let mut read = part.reads();
            read.extend(self.same(nth));
            read
        })
    }
}

impl Part {
    /// The fewest edges it has, and the most.
    fn lengths(&self) -> (usize, Option<usize>) {
        match &self.hop.reach {
            Reach::One => (1, Some(1)),
            Reach::Many(walks) => (walks.least, walks.most),
        }
    }

    /// The conditions on each of its edges.
    fn of_edges(&self) -> impl Iterator<Item = (&Asked, &Expr)> {
        let walks = match &self.hop.reach {
            Reach::One => None,
            Reach::Many(walks) => Some(walks),
        };
        let asked = walks.into_iter().flat_map(|walks| &walks.asked);
        asked.flat_map(|asked| asked.conditions.iter().map(move |one| (asked, one)))
    }

    /// All that is asked of its edges and of the vertex that it leads to.
    fn conditions(&self) -> impl Iterator<Item = &Expr> {
        self.of_edges().map(|(_, one)| one).chain(&self.conditions)
    }

    /// The places that its conditions read of what is there before it.
    fn reads(&self) -> BTreeSet<Slot> {
        let mut read = BTreeSet::new();
        for condition in &self.conditions {
            reads(&mut condition.clone(), &mut read);
        }
        if let Some(slot) = self.hop.to.filled() {
            let _was = read.remove(&slot);
        }
        if let Reach::Many(walks) = &self.hop.reach {
            read.extend(walks.reads());
        }
        read
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::ast::CmpOp;
    use oleaph_paths::parted::{Read, Told};

    use super::later::{Better, Later};
    use super::{Asked, Part, Search};
    use crate::plan::expr::{Expr, Function, Property};
    use crate::plan::{
        self, Along, Chosen, Hop, Landing, Measure, Once, Reach, Slot, Taken, Walks,
    };

    fn age(slot: Slot) -> Expr {
        let property = Property {
            name: "age".into(),
            number: None,
        };
        Expr::Property(Box::new(Expr::Bound(slot)), property)
    }

    fn less(one: Slot, other: Slot) -> Expr {
        let sides = [one, other].map(age).to_vec();
        Expr::Apply(Function::Compare(CmpOp::Lt), sides)
    }

    fn part([from, to]: [Landing; 2], reach: Reach, conditions: Vec<Expr>) -> Part {
        let (Landing::Fill(from) | Landing::Meet(from)) = from;
        let hop = Hop {
            from,
            to,
            edge: None,
            along: Along::Out,
            taken: Taken::None,
            reach,
            closing: Vec::new(),
            toward: None,
        };
        Part {
            hop,
            told: Told::Apart,
            conditions,
        }
    }

    #[test]
    fn what_reads_where_an_earlier_part_ended_is_left_out_of_what_is_read_here() {
        let mut slots = std::iter::successors(Some(Slot::FIRST), |slot| Some(slot.next()));
        let [a, one, two, edge, far, z] = std::array::from_fn(|_| slots.next().unwrap());
        let walks = Walks {
            least: 1,
            most: None,
            once: Once::Nothing,
            chosen: Chosen::All,
            measure: Measure::Length,
            asked: vec![Asked {
                near: None,
                edge,
                far: Some(far),
                conditions: vec![less(two, far), less(a, far)],
            }],
            told: plan::Told::Each,
            near: None,
            far: None,
            walk: None,
        };
        let [first, second] = [one, two].map(Landing::Fill);
        let [begun, again, end] = [a, one, z].map(Landing::Meet);
        let parts = vec![
            part([begun, first], Reach::One, Vec::new()),
            part(
                [first, second],
                Reach::One,
                vec![less(two, one), less(two, a)],
            ),
            part([second, again], Reach::One, Vec::new()),
            part([again, begun], Reach::One, Vec::new()),
            part([begun, end], Reach::Many(Box::new(walks)), Vec::new()),
        ];
        let mut search = Search::of(parts, Once::Nothing, Chosen::Paths(1));
        assert_eq!(search.exprs().count(), 4);

        let [all, here] = [Read::All, Read::Here].map(|read| search.ending(1, read));
        assert_eq!(all.conditions, [less(two, one), less(two, a)]);
        assert_eq!(here.conditions, [less(two, a)]);
        assert_eq!(all.later, Later::Some(vec![(age(two), Better::Less)]));
        assert_eq!(here.later, Later::NOTHING);
        assert_eq!(search.ending(0, Read::All).later, Later::All);

        let same = |nth| [Read::All, Read::Here].map(|read| search.ending(nth, read).same);
        assert_eq!(same(1), [None; 2]);
        assert_eq!(same(2), [Some(one), None]);
        assert_eq!(same(3), [Some(a); 2]);
        assert_eq!(same(4), [None; 2], "the last goes where the paths do");

        let conditions = |read| {
            let of_edges = search.of_edges(4, read).into_iter();
            of_edges
                .map(|(_, condition)| condition.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(conditions(Read::All), [less(two, far), less(a, far)]);
        assert_eq!(conditions(Read::Here), [less(a, far)]);
    }
}
