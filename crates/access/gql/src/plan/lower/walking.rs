//! Hops of several edges: what a walk may come to again, which walks a search
//! chooses, and what is asked of each edge.

use leaph_gql::ast::{self, CmpOp, PathMode};
use leaph_gql_planner::plan::{PathEnds, PlanOp, ShortestMode, ShortestPathCost, Str, VarLenSpec};

use super::names::Scope;
use super::{Expansion, Lower, Refused, times_read};
use crate::plan::access::labeled;
use crate::plan::expr::{Expr, Function};
use crate::plan::{Asked, Chosen, Landing, Listed, Once, Reach, Slot, Step, Told, Walks};

/// The parts of the planner's operators for a hop of several edges.
pub(super) struct Walked<'q> {
    pub least: u64,
    pub most: Option<u64>,
    pub near: Option<&'q str>,
    pub far: Option<&'q str>,
    pub path: Option<&'q str>,
    pub once: Once,
    pub chosen: Chosen,
    pub told: Told,
    pub asked: Vec<Asking<'q>>,
}

/// What an operator asks of each edge.
pub(super) struct Asking<'q> {
    near: Option<&'q str>,
    edge: &'q str,
    far: Option<&'q str>,
    conditions: &'q [ast::Expr],
}

impl<'q> Walked<'q> {
    /// Walks of so many edges as `length` says, that go to what the first of the
    /// operators `rest` calls `edge`.
    pub(super) fn of(length: &VarLenSpec, edge: &str, rest: &'q [PlanOp]) -> Self {
        Self {
            least: length.min,
            most: length.max,
            near: None,
            far: None,
            path: None,
            once: once(edge, rest),
            chosen: Chosen::All,
            told: Told::Each,
            asked: asked(edge, rest),
        }
    }
}

/// Those of `rest` that are of what the first of them calls `edge`. The planner
/// may give another the same name later.
fn of_edge<'q>(edge: &str, rest: &'q [PlanOp]) -> impl Iterator<Item = &'q PlanOp> {
    let is_another = move |op: &&PlanOp| {
        if let PlanOp::Expand { edge: other, .. }
        | PlanOp::ExpandFilter { edge: other, .. }
        | PlanOp::ShortestPath { edge: other, .. } = op
        {
            **other == *edge
        } else if let PlanOp::WorstCaseOptimalJoin { edges, .. } = op {
            edges.iter().any(|other| *other.variable == *edge)
        } else {
            false
        }
    };
    rest.iter().skip(1).take_while(move |op| !is_another(op))
}

/// What the walks over `edge` may not come to twice, as an operator of `rest`
/// drops the rows whose walk does.
fn once(edge: &str, rest: &[PlanOp]) -> Once {
    let has = |edges: &[Str]| edges.iter().any(|name| **name == *edge);
    let mut found = Once::Nothing;
    for op in of_edge(edge, rest) {
        if let PlanOp::DistinctNodes { edges, ends, .. } = op
            && has(edges)
        {
            return Once::Vertices(*ends);
        }
        if let PlanOp::DistinctEdges { edges } = op
            && has(edges)
        {
            found = Once::Edges;
        }
    }
    found
}

/// What `rest` asks of each edge of the walks over `edge`.
fn asked<'q>(edge: &str, rest: &'q [PlanOp]) -> Vec<Asking<'q>> {
    let asked = of_edge(edge, rest).filter_map(|op| {
        let PlanOp::HopFilter {
            edge: of,
            hop,
            near,
            far,
            predicates,
        } = op
        else {
            return None;
        };
        (**of == *edge).then_some(Asking {
            near: near.as_deref(),
            edge: hop,
            far: far.as_deref(),
            conditions: predicates,
        })
    });
    asked.collect()
}

/// The step that drops the rows that have one of `edges` more than once.
pub(super) fn trail(edges: &[Str], scope: &Scope) -> Step {
    let slots = edges.iter().filter_map(|name| scope.slot(name));
    Step::DistinctEdges(slots.collect())
}

/// The step that drops the rows that come to a vertex more than once, if that is
/// what `op` does.
pub(super) fn apart(op: &PlanOp, scope: &Scope) -> Result<Option<Step>, Refused> {
    let PlanOp::DistinctNodes { start, edges, ends } = op else {
        return Ok(None);
    };
    let unbound = || Refused::Unbound(start.to_string());
    let start = scope.slot(start).ok_or_else(unbound)?;
    let slots = edges.iter().filter_map(|name| scope.slot(name));
    Ok(Some(Step::DistinctNodes(start, slots.collect(), *ends)))
}

/// A number of edges or of paths, as `number` says.
fn many(number: u64) -> Result<usize, Refused> {
    usize::try_from(number).map_err(|_| Refused::unsupported("a path of so many edges"))
}

impl Lower<'_> {
    /// The reach of `walked`, from a row that has in sight what `before` has.
    pub(super) fn reach(
        &mut self,
        walked: &Walked<'_>,
        before: &Scope,
        scope: &mut Scope,
    ) -> Result<Reach, Refused> {
        let most = walked.most.map(many).transpose()?;
        if (most, walked.once, walked.chosen) == (None, Once::Nothing, Chosen::All) {
            return Err(Refused::unsupported(
                "a path of any length that may repeat an edge",
            ));
        }
        let mut asked = Vec::new();
        for asking in &walked.asked {
            asked.push(self.asked(asking, before, scope)?);
        }
        let mut group = |name: Option<&str>| name.map(|name| scope.bind(name));
        Ok(Reach::Many(Box::new(Walks {
            least: many(walked.least)?,
            most,
            once: walked.once,
            chosen: walked.chosen,
            asked,
            told: walked.told,
            near: group(walked.near),
            far: group(walked.far),
            walk: group(walked.path),
        })))
    }

    /// `asking`, whose places no row of `scope` has anything in.
    fn asked(
        &mut self,
        asking: &Asking<'_>,
        before: &Scope,
        scope: &mut Scope,
    ) -> Result<Asked, Refused> {
        // `scope` has the hop's own names by now, which stand for all of a walk.
        let mut within = before.beside(scope).within();
        let near = asking.near.map(|name| within.bind(name));
        let edge = within.bind(asking.edge);
        let far = asking.far.map(|name| within.bind(name));
        let conditions = self.terms.exprs(asking.conditions, &mut within)?;
        within.owes_none("a repeated part of a path")?;
        scope.pass(&within);
        self.asked = self.asked.saturating_add(1);
        Ok(Asked {
            near,
            edge,
            far,
            conditions,
        })
    }

    /// Nothing, if what the next operator asks of each edge of a walk was
    /// [`asked`](Self::asked) as that was taken.
    pub(super) fn was_asked(&mut self) -> Result<(), Refused> {
        let left = self.asked.checked_sub(1);
        self.asked = left.ok_or_else(|| Refused::unsupported("a condition of each edge"))?;
        Ok(())
    }

    /// Adds the steps of the first of `rest`, a search for a path, to `steps`.
    pub(super) fn search(
        &mut self,
        rest: &[PlanOp],
        scope: &mut Scope,
        steps: &mut Vec<Step>,
    ) -> Result<(), Refused> {
        let Some(PlanOp::ShortestPath {
            src,
            dst,
            edge,
            path_var,
            emit_edge_binding,
            emit_path_binding,
            mode,
            direction,
            label,
            label_expr,
            var_len,
            cost: ShortestPathCost::HopCount,
            path_mode,
            near_group_var,
            far_group_var,
        }) = rest.first()
        else {
            return Err(Refused::unsupported("a path at a cost"));
        };
        let one = VarLenSpec {
            min: 1,
            max: Some(1),
        };
        let walked = Walked {
            near: near_group_var.as_deref(),
            far: far_group_var.as_deref(),
            path: path_var.as_deref().filter(|_| *emit_path_binding),
            once: match path_mode {
                PathMode::Walk => Once::Nothing,
                PathMode::Trail => Once::Edges,
                PathMode::Simple => Once::Vertices(PathEnds::MayMeet),
                PathMode::Acyclic => Once::Vertices(PathEnds::Apart),
            },
            chosen: match mode {
                ShortestMode::AnyShortest => Chosen::Paths(1),
                ShortestMode::AllShortest => Chosen::Lengths(1),
                ShortestMode::ShortestK(paths) => Chosen::Paths(many(*paths)?),
                ShortestMode::ShortestKGroup(lengths) => Chosen::Lengths(many(*lengths)?),
            },
            told: if var_len.is_some() {
                Told::Each
            } else {
                Told::One
            },
            ..Walked::of(var_len.as_ref().unwrap_or(&one), edge, rest)
        };
        let mut hop = self.hop(
            &Expansion {
                src,
                edge: emit_edge_binding.then_some(edge.as_ref()),
                dst,
                met: scope.slot(dst),
                direction: *direction,
                label: label.as_ref(),
                label_expr: label_expr.as_ref(),
                walks: Some(walked),
            },
            scope,
        )?;
        let after = found_by(&mut hop.to, hop.from, steps);
        steps.push(Step::Hop(hop));
        steps.extend(after);
        Ok(())
    }
}

/// Has a search from the vertex in `from` find the one in `to`, if the last of
/// `steps` list all that this may be for each row, which is every pair of
/// vertices: the steps to take after that instead.
///
/// One that is equal to something may be the only one, and the search ends once
/// it is there.
fn found_by(to: &mut Landing, from: Slot, steps: &mut Vec<Step>) -> Vec<Step> {
    let Landing::Meet(slot) = *to else {
        return Vec::new();
    };
    let scans = |step: &Step| matches!(step, Step::Scan(scanned, _) if *scanned == slot);
    let Some(at) = steps.iter().rposition(scans).filter(|_| slot != from) else {
        return Vec::new();
    };
    let reads = |condition: &mut Expr| times_read(slot, condition) > 0;
    let mut after = steps.split_off(at);
    let mut asks = after.iter_mut().skip(1);
    let is_open = asks.all(|step| {
        let Step::Filter(conditions) = step else {
            return false;
        };
        !conditions.iter_mut().any(|one| is_equal(one) && reads(one))
    });
    if !is_open || matches!(after.first(), Some(Step::Scan(_, Listed::None))) {
        steps.append(&mut after);
        return after;
    }
    *to = Landing::Fill(slot);
    let mut later = Vec::new();
    for step in after {
        if let Step::Scan(_, Listed::With(label)) = step {
            later.push(labeled(slot, label));
        } else if let Step::Filter(conditions) = step {
            let (of_it, others): (Vec<_>, Vec<_>) = conditions
                .into_iter()
                .partition(|one| reads(&mut one.clone()));
            steps.extend((!others.is_empty()).then_some(Step::Filter(others)));
            later.extend((!of_it.is_empty()).then_some(Step::Filter(of_it)));
        }
    }
    later
}

/// Whether `condition` is that something is equal to something.
const fn is_equal(condition: &Expr) -> bool {
    matches!(condition, Expr::Apply(Function::Compare(CmpOp::Eq), _))
}

#[cfg(test)]
mod tests {
    use leaph_gql::types::EdgeDirection;
    use leaph_gql_planner::plan::{PlanOp, WcojEdge};

    use super::once;
    use crate::plan::Once;

    /// An operator that drops the rows that have one of the edges `e` twice.
    fn drops() -> PlanOp {
        PlanOp::DistinctEdges {
            edges: vec!["e".into()],
        }
    }

    /// What closes a cycle by the edge `variable`.
    fn cycle(variable: &str) -> PlanOp {
        PlanOp::WorstCaseOptimalJoin {
            variables: Vec::new(),
            edges: vec![WcojEdge {
                src: "a".into(),
                dst: "b".into(),
                variable: variable.into(),
                label: None,
                label_expr: None,
                direction: EdgeDirection::PointingRight,
                var_len: None,
                indexed_edge_equality: None,
                dst_filter: Vec::new(),
                hop_aux_binding: None,
            }],
        }
    }

    #[test]
    fn what_is_said_of_an_edge_after_another_has_its_name_is_not_of_it() {
        let walk = || cycle("e");
        assert_eq!(once("e", &[walk(), cycle("f"), drops()]), Once::Edges);
        assert_eq!(once("e", &[walk(), cycle("e"), drops()]), Once::Nothing);
    }
}
