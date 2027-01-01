//! `SEARCH` in a vector index.

use std::collections::BTreeSet;
use std::sync::Arc;

use leaph_gql::ast;
use leaph_gql_planner::PlanOp;
use leaph_gql_planner::plan::{
    SearchExpandHops, SearchExpandPlan, SearchFusion, SearchOutputKind, SearchOutputPlan,
    SearchProviderPlan, SearchRerankPlan, Str, TextRetrieverPlan,
};
use oleaph_data::{Likeness, PropertyId, Reading};

use super::Refused;
use super::expr::Terms;
use super::names::Scope;
use crate::catalog::index::Nearing;
use crate::catalog::name::Name;
use crate::plan::expr::{Expr, reads_outside};
use crate::plan::looking::{Again, Candidates, Counts, Labeled, Nearest, Nearness, Onward, Wanted};
use crate::plan::{Listed, Slot, Step};

/// How `output` says how near something is that an index `reading` so finds, and that
/// counts beside what is `mixed` with it, if anything is.
fn nearness(
    output: &SearchOutputPlan,
    reading: Reading,
    mixed: Option<&str>,
) -> Result<Nearness, Refused> {
    let likeness = match reading {
        Reading::Vector(shape) => shape.likeness(),
        Reading::Meaning | Reading::Words => Likeness::Cosine,
    };
    match (output.kind, mixed) {
        (SearchOutputKind::Score, _) => Ok(Nearness::Score),
        (SearchOutputKind::Distance, Some(with)) => {
            Err(Refused::unsupported(format!("DISTANCE beside {with}")))
        }
        (SearchOutputKind::Distance, None) if likeness == Likeness::Dot => {
            let what = "DISTANCE in an index whose similarity is the dot product";
            Err(Refused::unsupported(what))
        }
        (SearchOutputKind::Distance, None) => Ok(Nearness::Distance(likeness)),
    }
}

/// The index that is `called` so, if it `is` one that tells how well vertices go with
/// something; what it is called, if not.
fn index_called(
    terms: &Terms<'_>,
    parts: &[Str],
    is: fn(Reading) -> bool,
) -> Result<Nearing, String> {
    let name = parts.join(".");
    let called = Name::new(&name).ok();
    let index = called.and_then(|called| {
        let (id, index) = terms.catalog().index_named(&called)?;
        index.nearing(id).filter(|index| is(index.reading))
    });
    index.ok_or(name)
}

/// What `text` asks for beside `index`, and which properties both of the indexes
/// have.
fn wanted(
    text: &TextRetrieverPlan,
    index: &Nearing,
    (terms, scope): (&mut Terms<'_>, &mut Scope),
) -> Result<(Wanted, Arc<[PropertyId]>), Refused> {
    let beside = index_called(terms, &text.index_name, |reading| reading == Reading::Words);
    let beside = beside.map_err(Refused::Wordless)?;
    if beside.label != index.label {
        let what = "a TEXT INDEX of nodes of another label than the VECTOR INDEX";
        return Err(Refused::unsupported(what));
    }
    let both = index.beside.iter().copied();
    let both = both.filter(|property| beside.beside.contains(property));
    let words = terms.expr(&text.query, scope)?;
    let mut weight = |weight: &Option<ast::Expr>| {
        let weight = weight.as_ref().map(|weight| terms.expr(weight, scope));
        weight.transpose()
    };
    let wanted = Wanted {
        index: beside.index,
        words,
        by: match text.fusion {
            None | Some(SearchFusion::Score) => Counts::Scores,
            Some(SearchFusion::Rank) => Counts::Places,
        },
        weights: (weight(&text.text_weight)?, weight(&text.vector_weight)?),
    };
    Ok((wanted, both.collect()))
}

/// What `rerank` looks for in the best of the vertices of `index`.
fn again(
    rerank: &SearchRerankPlan,
    index: &Nearing,
    (terms, scope): (&mut Terms<'_>, &mut Scope),
) -> Result<Again, Refused> {
    let property = terms.known_property(&rerank.property);
    let found =
        property.and_then(|property| terms.catalog().indexes().meant(index.label, property));
    let found = found.ok_or_else(|| {
        Refused::unsupported(format!(
            "RERANK ON {}, which has no vector index of texts that is ready,",
            rerank.property
        ))
    })?;
    let share = rerank.weight.as_ref();
    Ok(Again {
        index: found,
        to: terms.expr(&rerank.query, scope)?,
        share: share.map(|share| terms.expr(share, scope)).transpose()?,
    })
}

/// What `expand` looks for by way of the vertices that are found.
fn onward_of(
    expand: &SearchExpandPlan,
    (terms, scope): (&mut Terms<'_>, &mut Scope),
) -> Result<Onward, Refused> {
    let pulls = expand.weights.as_ref();
    Ok(Onward {
        most: terms.expr(&expand.limit, scope)?,
        pulls: pulls.map(|pulls| terms.expr(pulls, scope)).transpose()?,
        label: terms.known_node_label(&expand.label),
        reach: expand.hops.map(SearchExpandHops::count),
        vertex: scope.bind(&expand.binding),
    })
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
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "only these leave a scan where it can be taken from"
    )]
    fn of(
        steps: &[Step],
        slot: Slot,
        index: &Nearing,
        is_there: &impl Fn(Slot) -> bool,
    ) -> Option<Self> {
        let (last, before) = steps.split_last()?;
        let inner = |some: &[Step]| Self::of(some, slot, index, is_there);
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
                let mut kept = before.to_vec();
                // Nothing is left to pair where the scan was all there was of a side.
                if right.steps.is_empty() {
                    kept.extend(left.steps);
                } else if left.steps.is_empty() {
                    kept.extend(right.steps);
                } else {
                    let fills = fills.iter().copied().filter(|fill| *fill != slot);
                    let fills = fills.collect();
                    kept.push(Step::Pair { left, right, fills });
                }
                Some(Self { steps: kept, whose })
            }
            _ => None,
        }
    }
}

/// Adds the steps of `op`, a `SEARCH`, to `steps`.
pub(super) fn lower(
    op: &PlanOp,
    terms: &mut Terms<'_>,
    scope: &mut Scope,
    steps: &mut Vec<Step>,
) -> Result<(), Refused> {
    let PlanOp::Search {
        binding,
        provider,
        output,
    } = op
    else {
        return Ok(());
    };
    let SearchProviderPlan::VectorIndex {
        index_name,
        query,
        limit,
        filter,
        ..
    } = provider;
    let index = index_called(terms, index_name, |reading| reading != Reading::Words);
    let mut index = index.map_err(Refused::Unsearchable)?;
    let (text, rerank) = (provider.text(), provider.rerank());
    let mixed = text.map(|_| "a TEXT INDEX");
    let mixed = mixed.or_else(|| rerank.map(|_| "RERANK"));
    let mixed = mixed.or_else(|| provider.expand().map(|_| "EXPAND TO"));
    let nearness = nearness(output, index.reading, mixed)?;
    let vertex = scope.slot(binding);
    let vertex = vertex.ok_or_else(|| Refused::Unbound(binding.to_string()))?;
    let to = terms.expr(query, scope)?;
    let most = terms.expr(limit, scope)?;
    let whose = filter
        .as_ref()
        .map(|filter: &ast::Expr| terms.expr(filter, scope));
    let whose: Vec<_> = whose.transpose()?.into_iter().collect();
    let mut words = None;
    if let Some(text) = text {
        let (wanted, beside) = wanted(text, &index, (terms, scope))?;
        words = Some(wanted);
        index.beside = beside;
    }
    let again = rerank.map(|rerank| again(rerank, &index, (terms, scope)));
    let mut again = again.transpose()?;
    let onward = provider.expand();
    let onward = onward.map(|expand| onward_of(expand, (terms, scope)));
    let mut onward = onward.transpose()?;
    let more = words.iter_mut().flat_map(Wanted::exprs);
    let more = more.chain(again.iter_mut().flat_map(Again::exprs));
    let more = more.chain(onward.iter_mut().flat_map(Onward::exprs));
    let once = more.flat_map(|one| reads_outside(one));
    let once = once.chain([&to, &most].into_iter().flat_map(reads_outside));
    let once: BTreeSet<_> = once.collect();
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
        let all = unscanned.whose;
        let read: BTreeSet<_> = all.iter().flat_map(reads_outside).chain(once).collect();
        let labeled = Labeled {
            label: index.label,
            whose: all,
            beside: index.beside,
        };
        (Candidates::Labeled(labeled), read)
    } else if onward.is_some() {
        let what = "EXPAND TO of nodes that the query asks more of before its SEARCH";
        return Err(Refused::unsupported(what));
    } else {
        let read = whose.iter().flat_map(reads_outside).chain(once).collect();
        if !whose.is_empty() {
            steps.push(Step::Filter(whose));
        }
        (Candidates::Rows, read)
    };
    let by = read.into_iter();
    let by = by
        .filter(|slot| *slot != vertex && scope.is_named(*slot))
        .collect();
    steps.push(Step::Nearest(Box::new(Nearest {
        vertex,
        put: (scope.bind(&output.alias), nearness),
        index: index.index,
        reading: index.reading,
        to,
        words,
        again,
        most,
        by,
        among,
        onward,
    })));
    Ok(())
}
