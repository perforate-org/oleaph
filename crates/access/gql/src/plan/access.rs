//! Ways to find the vertices of a place in a row, by what is true of them.

pub(crate) mod implied;
pub(crate) mod ranked;
pub(super) mod seek;
mod start;
mod told;
pub(super) mod toward;

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::sync::Arc;

use lara_graph::NodeLabel;
use leaph_gql::ast::CmpOp;
use oleaph_data::PropertyId;

use self::implied::is_implied;
use self::told::{Told, either};
use super::expr::reads;
use super::expr::{Expr, Function, Labels, Property};
use super::looking::{Alike, Asked, Holding, Labeled, Lookup, Way};
use super::{Along, Hop, Landing, Listed, Reach, Score, Slot, Step, Taken};
use crate::catalog::Catalog;
use crate::catalog::index::contents::Test;
use crate::catalog::index::part::Part;
use crate::catalog::index::readable::Readable;
use crate::catalog::index::{Carriers, Contents, End, Finds, Sharing, Sought};
use crate::catalog::source::Clause;

/// A way to find vertices.
#[derive(Debug, Clone)]
pub(super) enum Access {
    /// Those of some ids.
    Id(Alike),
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
    /// Those that have one of some such values.
    Few,
    /// Those that have a value.
    Alike,
    /// Those that have one of some values.
    Among,
    /// Those that have something in one.
    Holding,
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
            Self::Id(Alike::This(_)) => Extent::Id,
            Self::Id(Alike::Any(_) | Alike::In(_)) => Extent::Few,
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
    let each = lookup.ways.iter().map(|way| found_by(&lookup.index, way));
    let most = each.max().unwrap_or(Extent::Nothing);
    match most {
        Extent::One if lookup.ways.len() > 1 => Extent::Few,
        Extent::Alike if lookup.ways.len() > 1 => Extent::Among,
        Extent::Nothing
        | Extent::Id
        | Extent::One
        | Extent::Few
        | Extent::Alike
        | Extent::Among
        | Extent::Holding
        | Extent::Worded
        | Extent::Between
        | Extent::Beyond
        | Extent::Labeled
        | Extent::Every => most,
    }
}

/// How many a look into `index` in one `way` may find.
fn found_by(index: &Readable, way: &Way) -> Extent {
    let is = |wanted: &[CmpOp]| way.by.iter().any(|(op, _)| wanted.contains(op));
    if !way.holding.is_empty() {
        return Extent::Holding;
    }
    let is_whole = way.alike.len() >= index.by().sorted().len();
    if is_whole && index.sharing() != Sharing::Many {
        if way.alike.iter().all(|one| one.this().is_some()) {
            Extent::One
        } else {
            Extent::Few
        }
    } else if let Some(first) = way.alike.first() {
        if first.this().is_some() {
            Extent::Alike
        } else {
            Extent::Among
        }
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
            return Access::Id(Alike::This(id));
        }
        let labels = self.labels(slot);
        let own = listed.label();
        let carried = own.into_iter().chain(labels.iter().copied());
        let lookups = carried.clone().filter_map(|label| {
            let lookup = self.lookup(slot, label.into())?;
            Some(Access::Lookup(label, lookup))
        });
        let worded = self.worded(slot, carried).map(Access::Worded);
        let ids = self.ids(slot).map(Access::Id).into_iter();
        let all = ids.chain(lookups).chain(worded);
        if let Some(access) = all.min_by_key(Access::extent) {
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

    /// The ids of which the vertex in `slot` has one, if these are known by then.
    fn ids(&self, slot: Slot) -> Option<Alike> {
        let told = self.told(&self.facts());
        let mut among = told.among.into_iter();
        among.find_map(|(of, any)| is_id_of(&of, slot).then_some(any))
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
        let facts = self.facts();
        let whole = self.told(&facts);
        let several = facts.iter().filter_map(|fact| either(fact));
        let several = several.map(|each| {
            let each = each.into_iter().map(|one| self.told(&apart([one])));
            each.collect::<Vec<_>>()
        });
        let several: Vec<_> = several.collect();
        let (catalog, _) = self.indexes;
        let indexes = catalog.readable(carriers).chain(catalog.opened(carriers));
        let indexes = indexes.filter(|index| {
            let is_known = index.among(|only| self.is_true(only, slot));
            is_known.unwrap_or(true)
        });
        let lookups = indexes.flat_map(|index| {
            let way = |more: Option<&Told>| {
                let known = more.into_iter().chain([&whole]);
                way(&index, |part| self.said(part, slot, known.clone()))
            };
            let all = |each: &Vec<Told>| each.iter().map(|one| way(Some(one))).collect();
            let of = |ways: Vec<Way>| Lookup {
                index: index.clone(),
                ways,
            };
            let one = way(None).map(|way| of(vec![way]));
            let each = several.iter().filter_map(all).map(of);
            one.into_iter().chain(each).collect::<Vec<_>>()
        });
        lookups.min_by_key(|lookup| {
            let told = |way: &Way| {
                let alike = way.alike.len().saturating_add(way.holding.len());
                alike.saturating_add(way.by.len().min(1))
            };
            let told = lookup.ways.iter().map(told).min();
            let all = lookup.index.by().sorted().len();
            (extent(lookup), Reverse(told), all, lookup.ways.len())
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

    /// What is `told` of `part` of what is in `slot`.
    fn said<'t>(
        &self,
        part: &Part,
        slot: Slot,
        told: impl Iterator<Item = &'t Told> + Clone,
    ) -> Said {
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
        let compared = told.clone().flat_map(|told| &told.compared);
        let compared = compared.filter(|(of, ..)| is_it(of));
        let compared = compared.map(|(_, op, value)| (*op, value.clone()));
        let mut among = told.clone().flat_map(|told| &told.among);
        let among = among.find(|(of, _)| is_it(of));
        let holding = told.flat_map(|told| &told.holding);
        let holding = holding.filter(|(of, ..)| is_it(of));
        Said {
            compared: compared.collect(),
            among: among.map(|(_, any)| any.clone()),
            holding: holding
                .map(|(_, test, with)| (*test, with.clone()))
                .collect(),
        }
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
        let compared = facts.flat_map(told::sides).filter_map(|(of, op, with)| {
            let of = wanted(of).filter(|_| self.is_held(with))?;
            Some((of, op, with.clone()))
        });
        compared.collect()
    }

    /// What `facts` say of what there is, compared with what is known by then.
    fn told(&self, facts: &[&Expr]) -> Told {
        Told::by(facts, |expr| self.is_held(expr))
    }

    /// Whether `expr` is made of what a row has by then.
    fn is_held(&self, expr: &Expr) -> bool {
        let mut read = BTreeSet::new();
        reads(&mut expr.clone(), &mut read);
        read.is_subset(self.held)
    }

    /// All that is true, each by itself.
    fn facts(&self) -> Vec<&Expr> {
        apart(self.met.iter().copied())
    }
}

/// `facts`, each by itself.
pub(super) fn apart<'f>(facts: impl IntoIterator<Item = &'f Expr>) -> Vec<&'f Expr> {
    let mut each = Vec::new();
    let mut ahead: Vec<_> = facts.into_iter().collect();
    ahead.reverse();
    while let Some(fact) = ahead.pop() {
        if let Expr::And(both) = fact {
            ahead.extend(both.iter().rev());
        } else {
            each.push(fact);
        }
    }
    each
}

/// How the properties of what is in `slot` compare with what is the same for
/// every row, where each of `met` is true.
pub(crate) fn compared_with_fixed<'e>(
    met: impl Iterator<Item = &'e Expr>,
    slot: Slot,
) -> impl Iterator<Item = (PropertyId, CmpOp, &'e Expr)> {
    let compared = apart(met).into_iter().flat_map(told::sides);
    compared.filter_map(move |(of, op, with)| {
        let property = property_of(of, slot)?;
        let mut read = BTreeSet::new();
        reads(&mut with.clone(), &mut read);
        read.is_empty().then_some((property, op, with))
    })
}

/// What the conditions of `labeled` ask of the vertex in `slot`: how each compares a
/// property with what is the same whatever the vertex is. `None` where one of them
/// does not, or the index does not have the property.
pub(crate) fn compared_alone(labeled: &Labeled, slot: Slot) -> Option<Vec<Asked>> {
    let compared = apart(&labeled.whose).into_iter().map(|fact| {
        let sides = told::sides(fact).into_iter();
        let sides = sides.map(|(of, op, with)| (of, op, Alike::This(with.clone())));
        let among = told::among(fact).map(|(of, with)| (of, CmpOp::Eq, with));
        let mut told = sides.chain(among);
        told.find_map(|(of, op, mut with)| {
            let property = property_of(of, slot)?;
            let mut read = BTreeSet::new();
            for one in with.exprs() {
                reads(one, &mut read);
            }
            let is_told = labeled.beside.contains(&property) && !read.contains(&slot);
            is_told.then_some((property, op, with))
        })
    });
    compared.collect()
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

/// What is known of a value.
struct Said {
    /// How it compares, and with what.
    compared: Vec<(CmpOp, Expr)>,
    /// What it is one of.
    among: Option<Alike>,
    /// What it has in it.
    holding: Vec<(Test, Expr)>,
}

/// The way to look into `index`, which has such `contents`, for what is in the values
/// under any part of what it goes by, as `said` says of each.
fn open(index: &Readable, contents: Contents, said: impl Fn(&Part) -> Said) -> Option<Way> {
    let parts = (0..).zip(index.by().parts());
    let holding = parts.flat_map(|(part, of)| {
        let holding = said(of).holding.into_iter();
        holding.map(move |(test, with)| Holding { part, test, with })
    });
    let holding = holding.filter(|holding| holding.test.is_told_by(contents));
    let holding: Vec<_> = holding.collect();
    (!holding.is_empty()).then_some(Way {
        alike: Vec::new(),
        by: Vec::new(),
        holding,
    })
}

/// The way to look into `index` for what compares, or is one of others, as `said`
/// says of each part of what it goes by; `None` when that is nothing of the first.
fn way(index: &Readable, said: impl Fn(&Part) -> Said) -> Option<Way> {
    if let Finds::Contents(contents) = index.finds() {
        return open(index, contents, said);
    }
    let mut alike = Vec::new();
    let mut by = Vec::new();
    for part in index.by().parts() {
        let Said {
            compared, among, ..
        } = said(part);
        by = compared;
        by.retain(|(op, _)| *op != CmpOp::Ne);
        let same = by.iter().position(|(op, _)| *op == CmpOp::Eq);
        let same = same.map(|at| Alike::This(by.swap_remove(at).1));
        let Some(one) = same.or(among) else {
            break;
        };
        by.clear();
        alike.push(one);
    }
    let is_help = match index.sought() {
        Sought::Any | Sought::Seen => !alike.is_empty() || !by.is_empty(),
        Sought::One => alike.len() == index.by().sorted().len(),
    };
    is_help.then_some(Way {
        alike,
        by,
        holding: Vec::new(),
    })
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
pub(crate) mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::CmpOp;
    use oleaph_data::PropertyId;

    use super::{Extent, extent};
    use crate::catalog::index::by::{By, Sorted};
    use crate::catalog::index::{Phase, Sharing};
    use crate::catalog::{Catalog, Named};
    use crate::plan::expr::Expr;
    use crate::plan::looking::{Alike, Lookup, Way};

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
            ways: vec![Way {
                alike: alike.map(Alike::This).collect(),
                by: Vec::new(),
                holding: Vec::new(),
            }],
        }
    }

    #[test]
    fn an_index_finds_as_few_as_all_that_is_known_says() {
        let of = |sharing, alike: &[i64]| extent(&look(&[1, 2], sharing, alike));
        assert_eq!(of(Sharing::One, &[5, 5]), Extent::One);
        assert_eq!(of(Sharing::One, &[5]), Extent::Alike);
        assert_eq!(of(Sharing::Many, &[5, 5]), Extent::Alike);
        let five = || Expr::Constant(Value::Int64(5));
        let several = |sharing, alike: Vec<Vec<Alike>>| {
            let mut lookup = look(&[1, 2], sharing, &[]);
            let way = |each| Way {
                alike: each,
                by: Vec::new(),
                holding: Vec::new(),
            };
            lookup.ways = alike.into_iter().map(way).collect();
            extent(&lookup)
        };
        let this = || Alike::This(five());
        let any = || Alike::of(vec![five(), five()]);
        for sharing in [Sharing::One, Sharing::Many] {
            let is_one = sharing == Sharing::One;
            let few = if is_one { Extent::Few } else { Extent::Alike };
            assert_eq!(several(sharing, vec![vec![this(), any()]]), few);
            assert_eq!(several(sharing, vec![vec![any()]]), Extent::Among);
            assert_eq!(several(sharing, vec![vec![this()]; 2]), Extent::Among);
            let some = if is_one { Extent::Few } else { Extent::Among };
            assert_eq!(several(sharing, vec![vec![this(), this()]; 2]), some);
            assert_eq!(several(sharing, vec![vec![any(), any()]]), some);
        }
        let by = |ops: &[CmpOp]| {
            let mut lookup = look(&[1, 2], Sharing::One, &[]);
            for way in &mut lookup.ways {
                way.by = ops.iter().map(|op| (*op, five())).collect();
            }
            extent(&lookup)
        };
        assert_eq!(by(&[CmpOp::Gt, CmpOp::Le]), Extent::Between);
        assert_eq!(by(&[CmpOp::Gt, CmpOp::Ge]), Extent::Beyond);
        assert_eq!(by(&[CmpOp::Lt]), Extent::Beyond);
    }
}
