//! Ways to find the vertices of a place in a row, by what is true of them.

pub(crate) mod implied;
pub(super) mod seek;
mod start;
pub(super) mod toward;

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::sync::Arc;

use lara_graph::NodeLabel;
use leaph_gql::ast::CmpOp;
use oleaph_data::PropertyId;

use self::implied::is_implied;
use super::early::reads;
use super::expr::{Expr, Function, Labels, Property};
use super::{Along, Hop, Landing, Listed, Lookup, Reach, Score, Slot, Step, Taken};
use crate::catalog::Catalog;
use crate::catalog::index::Sharing;
use crate::catalog::index::part::Part;
use crate::catalog::index::readable::Readable;
use crate::catalog::index::{Carriers, End, Sought};
use crate::catalog::source::Clause;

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
    if is_whole && lookup.index.sharing() != Sharing::Many {
        Extent::One
    } else if !lookup.alike.is_empty() {
        Extent::Alike
    } else if is(&[CmpOp::Lt, CmpOp::Le]) && is(&[CmpOp::Gt, CmpOp::Ge]) {
        Extent::Between
    } else {
        Extent::Beyond
    }
}

/// What says what a clause is of a row that has the value of each of its columns in
/// the place beside the property of that, if anything can.
pub(super) type Reads = fn(&Clause) -> Option<(Expr, Vec<(PropertyId, Slot)>)>;

/// What there is to find a vertex by.
pub(super) struct Clues<'c> {
    /// What there is an index of, and what reads what indexes go by.
    pub indexes: (&'c Catalog, Reads),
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
        let compared = self.compared(|expr| Some(expr.clone()));
        let (catalog, _) = self.indexes;
        let indexes = catalog.readable(carriers);
        let indexes = indexes.filter(|index| {
            let is_known = index.among(|only| self.is_true(only, slot));
            is_known.unwrap_or(true)
        });
        let lookups =
            indexes.filter_map(|index| look(index, |part| self.said(part, slot, &compared)));
        lookups.min_by_key(|lookup| {
            let told = lookup.alike.len().saturating_add(lookup.by.len().min(1));
            let all = lookup.index.by().sorted().len();
            (extent(lookup), Reverse(told), all)
        })
    }

    /// Whether `clause` is true of what is in `slot`.
    fn is_true(&self, clause: &Clause, slot: Slot) -> bool {
        let facts: Vec<_> = self.facts().into_iter().map(unnamed).collect();
        let wanted = self.of(clause, slot);
        wanted.is_some_and(|wanted| is_implied(&facts, &wanted))
    }

    /// What `clause` says of what is in `slot`.
    fn of(&self, clause: &Clause, slot: Slot) -> Option<Expr> {
        let (_, reads) = self.indexes;
        let (mut says, reads) = reads(clause)?;
        put(&mut says, &reads, slot);
        Some(says)
    }

    /// Those of what is `compared` that are of `part` of what is in `slot`.
    fn said(
        &self,
        part: &Part,
        slot: Slot,
        compared: &[(Expr, CmpOp, Expr)],
    ) -> Vec<(CmpOp, Expr)> {
        let computed = match part {
            Part::Property(_) => None,
            Part::Computed(clause) => self.of(clause, slot),
        };
        let is_it = |expr: &Expr| {
            part.property().map_or_else(
                || computed.as_ref() == Some(&unnamed(expr)),
                |property| property_of(expr, slot) == Some(property),
            )
        };
        let said = compared.iter().filter(|(of, ..)| is_it(of));
        said.map(|(_, op, value)| (*op, value.clone())).collect()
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
        facts(self.met.iter().copied())
    }
}

/// All that is true where each of `met` is, each by itself.
fn facts<'e>(met: impl Iterator<Item = &'e Expr>) -> Vec<&'e Expr> {
    let mut facts = Vec::new();
    let mut ahead: Vec<_> = met.collect();
    ahead.reverse();
    while let Some(fact) = ahead.pop() {
        if let Expr::And(both) = fact {
            ahead.extend(both.iter().rev());
        } else {
            facts.push(fact);
        }
    }
    facts
}

/// How the properties of what is in `slot` compare with what is the same for
/// every row, where each of `met` is true.
pub(crate) fn compared_with_fixed<'e>(
    met: impl Iterator<Item = &'e Expr>,
    slot: Slot,
) -> impl Iterator<Item = (PropertyId, CmpOp, &'e Expr)> {
    let compared = facts(met).into_iter().flat_map(sides);
    compared.filter_map(move |(of, op, with)| {
        let property = property_of(of, slot)?;
        let mut read = BTreeSet::new();
        reads(&mut with.clone(), &mut read);
        read.is_empty().then_some((property, op, with))
    })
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

/// `expr`, where no property goes by its name if it has a number.
fn unnamed(expr: &Expr) -> Expr {
    fn within(expr: &mut Expr) {
        if let Expr::Property(_, property) = expr
            && property.number.is_some()
        {
            property.name = Arc::from("");
        }
        expr.children().into_iter().for_each(within);
    }
    let mut expr = expr.clone();
    within(&mut expr);
    expr
}

/// Has `expr` read from what is in `slot` what it reads from the places in `reads`,
/// each the property beside it.
fn put(expr: &mut Expr, reads: &[(PropertyId, Slot)], slot: Slot) {
    if let Expr::Bound(place) = expr
        && let Some((property, _)) = reads.iter().find(|(_, of)| of == place)
    {
        let property = Property {
            name: Arc::from(""),
            number: Some(*property),
        };
        *expr = Expr::Property(Box::new(Expr::Bound(slot)), property);
        return;
    }
    for child in expr.children() {
        put(child, reads, slot);
    }
}

/// The look into `index` for what compares as `said` says of each part of what it
/// goes by; `None` when that is nothing of the first.
fn look(index: Readable, said: impl Fn(&Part) -> Vec<(CmpOp, Expr)>) -> Option<Lookup> {
    let mut alike = Vec::new();
    let mut by = Vec::new();
    for part in index.by().parts() {
        by = said(part);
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
    use crate::catalog::by::{By, Sorted};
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
        let by: By = By::new(sorted.map(Sorted::from)).unwrap();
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
