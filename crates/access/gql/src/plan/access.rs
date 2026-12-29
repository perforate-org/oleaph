//! Ways to find the vertices of a place in a row, by what is true of them.

use std::cmp::Reverse;
use std::collections::BTreeSet;

use lara_graph::NodeLabel;
use leaph_gql::ast::CmpOp;
use oleaph_data::PropertyId;

use super::early::reads;
use super::expr::{Expr, Function, Labels};
use super::{Along, Hop, Landing, Listed, Lookup, Reach, Score, Slot, Step, Taken};
use crate::catalog::Catalog;
use crate::catalog::index::readable::Readable;
use crate::catalog::index::{Carriers, End, Sharing, Sought};

/// A way to find vertices.
#[derive(Debug, Clone)]
pub(super) enum Access {
    /// The one of an id.
    Id(Expr),
    /// Those that an index tells of.
    Lookup(NodeLabel, Lookup),
    /// Those whose text has some of the words of a score.
    Worded(Score),
    /// All of a list.
    Listed(Listed),
}

/// How many vertices or edges a way may find, the fewest first. No number is known of
/// any, so it goes by what is asked of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Extent {
    /// None.
    Nothing,
    /// The one that has an id, or none.
    Id,
    /// The one that has a value which only one may.
    One,
    /// Those that have a value.
    Alike,
    /// Those whose text has some words.
    Worded,
    /// Those between two values.
    Between,
    /// Those on one side of a value.
    Beyond,
    /// Those of a label.
    Labeled,
    /// All there are.
    Every,
}

impl Access {
    /// How many it may find.
    pub(super) fn extent(&self) -> Extent {
        match self {
            Self::Id(_) => Extent::Id,
            Self::Lookup(_, lookup) => extent(lookup),
            Self::Worded(_) => Extent::Worded,
            Self::Listed(Listed::Every) => Extent::Every,
            Self::Listed(Listed::With(_)) => Extent::Labeled,
            Self::Listed(Listed::None) => Extent::Nothing,
        }
    }
}

/// How many `lookup` may find.
pub(super) fn extent(lookup: &Lookup) -> Extent {
    let is = |wanted: &[CmpOp]| lookup.by.iter().any(|(op, _)| wanted.contains(op));
    let is_whole = lookup.alike.len() >= lookup.index.by().sorted().len();
    if is_whole && lookup.index.sharing() == Sharing::One {
        Extent::One
    } else if !lookup.alike.is_empty() {
        Extent::Alike
    } else if is(&[CmpOp::Lt, CmpOp::Le]) && is(&[CmpOp::Gt, CmpOp::Ge]) {
        Extent::Between
    } else {
        Extent::Beyond
    }
}

/// What there is to find a vertex by.
pub(super) struct Clues<'c> {
    /// What there is an index of.
    pub catalog: &'c Catalog,
    /// The places that a row has something in by then.
    pub held: &'c BTreeSet<Slot>,
    /// What is true of each row that is kept in the end.
    pub met: &'c [&'c Expr],
    /// The scores that these rows are given.
    pub scores: &'c [&'c Score],
}

impl Clues<'_> {
    /// The best way to the vertices in `slot`, which are among `listed`.
    pub(super) fn access(&self, slot: Slot, listed: Listed) -> Access {
        if listed == Listed::None {
            return Access::Listed(listed);
        }
        if let Some(id) = self.id(slot) {
            return Access::Id(id);
        }
        let labels = self.labels(slot);
        let own = listed.label();
        let all = own.into_iter().chain(labels.iter().copied());
        let lookups = all.clone().filter_map(|label| {
            let lookup = self.lookup(slot, label.into())?;
            Some(Access::Lookup(label, lookup))
        });
        let worded = self.worded(slot, all).map(Access::Worded);
        if let Some(access) = lookups.chain(worded).min_by_key(Access::extent) {
            return access;
        }
        let label = own.or_else(|| labels.first().copied());
        Access::Listed(label.map_or(Listed::Every, Listed::With))
    }

    /// The score of the vertex in `slot`, which has `labels`, that is to be more
    /// than of a text without any of the words, if that can be known by then.
    fn worded(&self, slot: Slot, labels: impl Iterator<Item = NodeLabel>) -> Option<Score> {
        let of = |score: &&&Score| score.of == Expr::Bound(slot) && self.is_held(&score.words);
        let mut scores = self.scores.iter().filter(of);
        let score = scores.find(|score| {
            let is_it = |expr: &Expr| (*expr == Expr::Bound(score.slot)).then_some(());
            let compared = self.compared(is_it);
            compared.iter().any(|((), op, with)| is_more(*op, with))
        })?;
        Some(score.among(labels))
    }

    /// The id that the vertex in `slot` has, if that is known by then.
    pub(super) fn id(&self, slot: Slot) -> Option<Expr> {
        let is_id = |expr: &Expr| is_id_of(expr, slot).then_some(());
        let mut ids = self.compared(is_id).into_iter();
        ids.find_map(|((), op, id)| (op == CmpOp::Eq).then_some(id))
    }

    /// The labels that the vertex in `slot` has.
    fn labels(&self, slot: Slot) -> Vec<NodeLabel> {
        let mut labels = Vec::new();
        for fact in self.facts() {
            if let Expr::Labeled(of, wanted) = fact
                && **of == Expr::Bound(slot)
            {
                carried(wanted, &mut labels);
            }
        }
        labels
    }

    /// The best look into an index of `carriers` for what is in `slot`.
    pub(super) fn lookup(&self, slot: Slot, carriers: Carriers) -> Option<Lookup> {
        let compared = self.compared(|expr| property_of(expr, slot));
        let indexes = self.catalog.readable(carriers);
        let lookups = indexes.filter_map(|index| look(index, &compared));
        lookups.min_by_key(|lookup| {
            let told = lookup.alike.len().saturating_add(lookup.by.len().min(1));
            let all = lookup.index.by().sorted().len();
            (extent(lookup), Reverse(told), all)
        })
    }

    /// The best look into what an index has of the edges of each vertex, for
    /// those that `hop` takes from one.
    pub(super) fn near(&self, hop: &Hop) -> Option<Lookup> {
        let (edge, carriers) = beside(hop)?;
        self.lookup(edge, carriers)
    }

    /// Each of the facts that says how something of `wanted` compares with
    /// what is known by then.
    fn compared<T>(&self, wanted: impl Fn(&Expr) -> Option<T>) -> Vec<(T, CmpOp, Expr)> {
        let facts = self.facts().into_iter();
        let compared = facts.flat_map(sides).filter_map(|(of, op, with)| {
            let of = wanted(of).filter(|_| self.is_held(with))?;
            Some((of, op, with.clone()))
        });
        compared.collect()
    }

    /// Whether `expr` is made of what a row has by then.
    fn is_held(&self, expr: &Expr) -> bool {
        let mut read = BTreeSet::new();
        reads(&mut expr.clone(), &mut read);
        read.is_subset(self.held)
    }

    /// All that is true, each by itself.
    fn facts(&self) -> Vec<&Expr> {
        let mut facts = Vec::new();
        let mut ahead: Vec<_> = self.met.iter().rev().copied().collect();
        while let Some(fact) = ahead.pop() {
            if let Expr::And(both) = fact {
                ahead.extend(both.iter().rev());
            } else {
                facts.push(fact);
            }
        }
        facts
    }
}

/// Whether what compares so `with` something is more than zero.
fn is_more(op: CmpOp, with: &Expr) -> bool {
    let Expr::Constant(value) = with else {
        return false;
    };
    let is = |more: fn(f64) -> bool| value.as_f64().is_some_and(more);
    match op {
        CmpOp::Gt => is(|least| least >= 0.0),
        CmpOp::Ge | CmpOp::Eq => is(|least| least > 0.0),
        CmpOp::Ne | CmpOp::Lt | CmpOp::Le => false,
    }
}

/// The look into `index` for what is `compared` so, by the properties that are;
/// `None` when that says nothing of the first.
fn look(index: Readable, compared: &[(PropertyId, CmpOp, Expr)]) -> Option<Lookup> {
    let mut alike = Vec::new();
    let mut by = Vec::new();
    for property in index.by().properties() {
        let said = compared.iter().filter(|(of, ..)| *of == property);
        by = said.map(|(_, op, value)| (*op, value.clone())).collect();
        by.retain(|(op, _)| *op != CmpOp::Ne);
        let Some(at) = by.iter().position(|(op, _)| *op == CmpOp::Eq) else {
            break;
        };
        let (_, value) = by.swap_remove(at);
        by.clear();
        alike.push(value);
    }
    let is_help = match index.sought() {
        Sought::Any | Sought::Seen => !alike.is_empty() || !by.is_empty(),
        Sought::One => alike.len() == index.by().sorted().len(),
    };
    is_help.then_some(Lookup { index, alike, by })
}

/// The place that `hop` puts the edge in, and what an index of the edges of the
/// vertex that it sets out from is of. `None` where no such index is a help.
pub(super) const fn beside(hop: &Hop) -> Option<(Slot, Carriers)> {
    let end = match hop.along {
        Along::Out => End::From,
        Along::In => End::To,
        Along::Either | Along::Neither => return None,
    };
    if let Hop {
        to: Landing::Fill(_),
        edge: Some(Landing::Fill(edge)),
        taken: Taken::Of(label),
        reach: Reach::One,
        ..
    } = hop
    {
        Some((*edge, Carriers::EdgesAt(end, *label)))
    } else {
        None
    }
}

/// Keeps the rows whose vertex in `slot` has `label`.
pub(super) fn labeled(slot: Slot, label: NodeLabel) -> Step {
    let labels = Labels::Is(Some(label), None);
    Step::Filter(vec![Expr::Labeled(Box::new(Expr::Bound(slot)), labels)])
}

/// Adds the labels that a vertex has which `wanted` fits to `labels`.
fn carried(wanted: &Labels, labels: &mut Vec<NodeLabel>) {
    match wanted {
        Labels::Is(label, _) => labels.extend(label),
        Labels::Both(both) => both.iter().for_each(|one| carried(one, labels)),
        Labels::Any | Labels::One(_) | Labels::Not(_) => {}
    }
}

/// The two sides of `fact`, if it compares something, either first.
fn sides(fact: &Expr) -> Vec<(&Expr, CmpOp, &Expr)> {
    if let Expr::Apply(Function::Compare(op), sides) = fact
        && let [one, other] = sides.as_slice()
    {
        vec![(one, *op, other), (other, flipped(*op), one)]
    } else {
        Vec::new()
    }
}

/// `op` with its sides the other way round.
const fn flipped(op: CmpOp) -> CmpOp {
    match op {
        CmpOp::Eq => CmpOp::Eq,
        CmpOp::Ne => CmpOp::Ne,
        CmpOp::Lt => CmpOp::Gt,
        CmpOp::Gt => CmpOp::Lt,
        CmpOp::Le => CmpOp::Ge,
        CmpOp::Ge => CmpOp::Le,
    }
}

/// Whether `expr` is the id of the vertex in `slot`.
fn is_id_of(expr: &Expr, slot: Slot) -> bool {
    matches!(expr, Expr::Apply(Function::ElementId, of) if *of == [Expr::Bound(slot)])
}

/// The property of what is in `slot` that `expr` is.
pub(super) fn property_of(expr: &Expr, slot: Slot) -> Option<PropertyId> {
    if let Expr::Property(of, property) = expr
        && **of == Expr::Bound(slot)
    {
        property.number
    } else {
        None
    }
}

#[cfg(test)]
pub(super) mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::CmpOp;
    use oleaph_data::PropertyId;

    use super::{Extent, extent};
    use crate::catalog::index::by::{By, Sorted};
    use crate::catalog::index::{Phase, Sharing};
    use crate::catalog::{Catalog, Named};
    use crate::plan::Lookup;
    use crate::plan::expr::Expr;

    /// The look into an index of `properties`, for what has the numbers `alike`
    /// under the first of them.
    pub(crate) fn look(properties: &[u16], sharing: Sharing, alike: &[i64]) -> Lookup {
        let person = Named::NodeLabel("Person".parse().unwrap());
        let known = Catalog::default().learn([&person]);
        let known = known.unwrap();
        let label = known.node_label(&"Person".parse().unwrap()).unwrap();
        let sorted = properties.iter().copied().map(PropertyId::new);
        let by = By::new(sorted.map(Sorted::from)).unwrap();
        let made = known.index(&"i".parse().unwrap(), (label, by), sharing);
        let (building, id) = made.unwrap();
        let ready = building.advance(id, Phase::Ready).unwrap();
        let alike = alike
            .iter()
            .map(|value| Expr::Constant(Value::Int64(*value)));
        Lookup {
            index: ready.readable(label).next().unwrap(),
            alike: alike.collect(),
            by: Vec::new(),
        }
    }

    #[test]
    fn an_index_finds_as_few_as_all_that_is_known_says() {
        let of = |sharing, alike: &[i64]| extent(&look(&[1, 2], sharing, alike));
        assert_eq!(of(Sharing::One, &[5, 5]), Extent::One);
        assert_eq!(of(Sharing::One, &[5]), Extent::Alike);
        assert_eq!(of(Sharing::Many, &[5, 5]), Extent::Alike);
        let by = |ops: &[CmpOp]| {
            let mut lookup = look(&[1, 2], Sharing::One, &[]);
            let five = || Expr::Constant(Value::Int64(5));
            lookup.by = ops.iter().map(|op| (*op, five())).collect();
            extent(&lookup)
        };
        assert_eq!(by(&[CmpOp::Gt, CmpOp::Le]), Extent::Between);
        assert_eq!(by(&[CmpOp::Gt, CmpOp::Ge]), Extent::Beyond);
        assert_eq!(by(&[CmpOp::Lt]), Extent::Beyond);
    }
}
