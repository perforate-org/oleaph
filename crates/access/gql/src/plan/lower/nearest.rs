//! `SEARCH` in a vector index.

use std::collections::BTreeSet;

use leaph_gql::ast;
use leaph_gql_planner::plan::{SearchOutputKind, SearchOutputPlan, SearchProviderPlan};
use oleaph_data::{Likeness, Reading};

use super::Refused;
use super::expr::Terms;
use super::names::Scope;
use crate::catalog::index::Nearing;
use crate::catalog::name::Name;
use crate::plan::expr::{Expr, reads_outside};
use crate::plan::nearest::{Candidates, Labeled, Nearest, Nearness};
use crate::plan::{Listed, Slot, Step};

/// A `SEARCH` as the planner has it.
pub(super) struct Asked<'q> {
    /// The variable of the vertices.
    pub binding: &'q str,
    /// Where they are looked for, and by what.
    pub provider: &'q SearchProviderPlan,
    /// What tells how near each is.
    pub output: &'q SearchOutputPlan,
}

/// What a `SEARCH` asks for that no index of vectors does.
fn unsupported(provider: &SearchProviderPlan) -> Result<(), Refused> {
    let more = [
        (provider.text().is_some(), "a TEXT INDEX in a SEARCH"),
        (provider.rerank().is_some(), "RERANK in a SEARCH"),
        (provider.expand().is_some(), "EXPAND TO in a SEARCH"),
    ];
    let first = more.into_iter().find(|(is_there, _)| *is_there);
    first.map_or(Ok(()), |(_, what)| Err(Refused::unsupported(what)))
}

/// How `output` says how near something is that an index `reading` so finds.
fn nearness(output: &SearchOutputPlan, reading: Reading) -> Result<Nearness, Refused> {
    let is_by_angle = match reading {
        Reading::Vector(shape) => shape.likeness() == Likeness::Cosine,
        Reading::Meaning | Reading::Words => true,
    };
    match output.kind {
        SearchOutputKind::Score => Ok(Nearness::Score),
        SearchOutputKind::Distance if is_by_angle => Ok(Nearness::Distance),
        SearchOutputKind::Distance => Err(Refused::unsupported(
            "DISTANCE in an index whose similarity is the dot product",
        )),
    }
}

/// Steps without the scan for the vertices that are searched, which an index tells of.
struct Unscanned {
    /// Those that are left.
    steps: Vec<Step>,
    /// What they said of the vertices.
    whose: Vec<Expr>,
}

impl Unscanned {
    /// `steps` without the scan for the vertices of `slot`, which comes last of them or
    /// of what the last of them pairs: `None` where there is no such scan, where `index`
    /// does not have all that it finds, or where a condition of the vertices reads a
    /// place for which `is_there` does not hold.
    fn of(
        steps: &[Step],
        slot: Slot,
        index: &Nearing,
        is_there: &impl Fn(Slot) -> bool,
    ) -> Option<Self> {
        let (last, before) = steps.split_last()?;
        let inner = |steps: &[Step]| Self::of(steps, slot, index, is_there);
        match last {
            Step::Scan(of, listed) => {
                let has_all = match listed {
                    Listed::Every => true,
                    Listed::With(label) => *label == index.label,
                    Listed::None => false,
                };
                (*of == slot && has_all).then(|| Self {
                    steps: before.to_vec(),
                    whose: Vec::new(),
                })
            }
            Step::Filter(conditions) => {
                let conditions = conditions.iter().cloned();
                let (whose, others): (Vec<_>, Vec<_>) =
                    conditions.partition(|condition| reads_outside(condition).contains(&slot));
                let mut read = whose.iter().flat_map(reads_outside);
                if !read.all(|of| of == slot || is_there(of)) {
                    return None;
                }
                let mut left = inner(before)?;
                left.whose.extend(whose);
                if !others.is_empty() {
                    left.steps.push(Step::Filter(others));
                }
                Some(left)
            }
            Step::Pair { left, right, fills } => {
                let [mut left, mut right] = [left.clone(), right.clone()];
                let whose = if let Some(found) = inner(&right.steps) {
                    right.steps = found.steps;
                    found.whose
                } else {
                    let found = inner(&left.steps)?;
                    left.steps = found.steps;
                    found.whose
                };
                let mut steps = before.to_vec();
                // Nothing is left to pair where the scan was all there was of a side.
                if right.steps.is_empty() {
                    steps.extend(left.steps);
                } else if left.steps.is_empty() {
                    steps.extend(right.steps);
                } else {
                    let fills = fills.iter().copied().filter(|fill| *fill != slot);
                    let fills = fills.collect();
                    steps.push(Step::Pair { left, right, fills });
                }
                Some(Self { steps, whose })
            }
            _ => None,
        }
    }
}

impl Asked<'_> {
    /// Adds its steps to `steps`.
    pub(super) fn lower(
        &self,
        terms: &mut Terms<'_>,
        scope: &mut Scope,
        steps: &mut Vec<Step>,
    ) -> Result<(), Refused> {
        unsupported(self.provider)?;
        let SearchProviderPlan::VectorIndex {
            index_name,
            query,
            limit,
            filter,
            ..
        } = self.provider;
        let name = index_name.join(".");
        let index = Name::new(&name).ok();
        let index = index.and_then(|name| terms.catalog().nearing(&name));
        let index = index.ok_or(Refused::Unsearchable(name))?;
        let nearness = nearness(self.output, index.reading)?;
        let vertex = scope.slot(self.binding);
        let vertex = vertex.ok_or_else(|| Refused::Unbound(self.binding.to_owned()))?;
        let to = terms.expr(query, scope)?;
        let most = terms.expr(limit, scope)?;
        let whose = filter
            .as_ref()
            .map(|filter: &ast::Expr| terms.expr(filter, scope));
        let whose: Vec<_> = whose.transpose()?.into_iter().collect();
        let once: BTreeSet<_> = [&to, &most].into_iter().flat_map(reads_outside).collect();
        if once.contains(&vertex) {
            let what = "SEARCH for what the searched nodes have themselves";
            return Err(Refused::unsupported(what));
        }
        // What else is read is worked out of each row, and so after the vertices.
        let is_there = |slot| scope.is_named(slot);
        let asked = whose.iter().flat_map(reads_outside).chain(once.clone());
        let is_all_there = asked.into_iter().all(is_there);
        let unscanned = is_all_there.then(|| Unscanned::of(steps, vertex, &index, &is_there));
        let (among, read) = if let Some(mut unscanned) = unscanned.flatten() {
            unscanned.whose.extend(whose);
            *steps = unscanned.steps;
            let whose = unscanned.whose;
            let read: BTreeSet<_> = whose.iter().flat_map(reads_outside).chain(once).collect();
            let labeled = Labeled {
                label: index.label,
                whose,
                beside: index.beside,
            };
            (Candidates::Labeled(labeled), read)
        } else {
            let read = whose.iter().flat_map(reads_outside).chain(once).collect();
            if !whose.is_empty() {
                steps.push(Step::Filter(whose));
            }
            (Candidates::Rows, read)
        };
        let by = read.into_iter();
        let by = by.filter(|slot| *slot != vertex && scope.is_named(*slot));
        let by = by.collect();
        steps.push(Step::Nearest(Box::new(Nearest {
            vertex,
            put: (scope.bind(&self.output.alias), nearness),
            index: index.index,
            reading: index.reading,
            to,
            most,
            by,
            among,
        })));
        Ok(())
    }
}
