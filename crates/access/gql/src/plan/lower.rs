//! From the planner's operators to the steps this crate carries out.
//!
//! What it does not carry out is refused here, before anything is read,
//! never skipped: a query is answered as it is written or not at all.

mod change;
mod closing;
mod declared;
mod drawing;
mod expr;
mod names;
pub(crate) mod narrow;
mod told;
mod window;

use std::collections::{BTreeMap, BTreeSet};
use std::slice;

use lara_graph::EdgeLabel;
use leaph_gql::Value;
use leaph_gql::ast;
use leaph_gql::ast::SetOp;
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::types::{EdgeDirection, LabelExpr};
use leaph_gql_eval::postgres::eval_postgres_function;
use leaph_gql_planner::PhysicalPlan;
use leaph_gql_planner::output_schema::derive_output_schema;
use leaph_gql_planner::plan::{
    AggregateSpec, EdgeLabelRef, FixpointRows, GroupingSet, InlineProcedureScope, MergeBy, PlanOp,
    ProjectColumn, ShortestMode, ShortestPathCost, VarLenSpec, WcojEdge,
};

use self::closing::closing;
use self::declared::{Declared, declared};
use self::drawing::Draws;
pub(crate) use self::expr::{Filler, clause, preset, unseen_presets};
use self::expr::{Hearing, Terms};
use self::names::Scope;
use self::narrow::{counting_rows, narrow};
pub(crate) use self::told::Call;
use crate::catalog::layout::Layouts;
use crate::catalog::mark::Mark;
use crate::catalog::name::Name;
use crate::catalog::table::reference::timing::Untimed;
use crate::catalog::table::sequence::Sequence;
use crate::catalog::table::sequence::Unsequenced;
use crate::catalog::{Catalog, Named};
use crate::plan::access::Reads;
use crate::plan::access::seek::seek;
use crate::plan::access::toward::toward;
use crate::plan::beside::beside;
use crate::plan::early::early;
use crate::plan::expr::{Expr, Function, Labels};
use crate::plan::ranked::ranked;
use crate::plan::told::Told;
use crate::plan::{
    Along, Aside, Branch, Chosen, Fixpoint, Hop, Landing, Listed, Plan, Reach, Repeats, Sets, Slot,
    Step, Taken, Unmatched, Unnested, Walks,
};

/// Why a query is not one this crate answers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refused {
    /// It asks for what is not there yet.
    #[error("{0} is not supported yet")]
    Unsupported(String),
    /// It names a parameter that has no value.
    #[error("no value was given for the parameter ${0}")]
    Parameter(String),
    /// It names a variable that nothing binds.
    #[error("nothing binds the variable {0}")]
    Unbound(String),
    /// It gives a value to a column that numbers rows itself.
    #[error("the column {0} takes no value but its own")]
    Given(String),
    /// It writes names that the catalog has no number for yet. It can be
    /// asked again once they are [learned](Catalog::learn).
    #[error("{} names are to be learned first", .0.len())]
    Unlearned(Vec<Named>),
    /// It counts by a sequence that is not there, unless the catalog is an
    /// old one.
    #[error(transparent)]
    NoSequence(Unsequenced),
    /// It says when something is checked that is not there or never waits.
    #[error(transparent)]
    Untimed(Untimed),
}

impl Refused {
    /// The refusal of `what`.
    fn unsupported(what: impl Into<String>) -> Self {
        Self::Unsupported(what.into())
    }
}

/// A plan, and whether the catalog had every name in it.
#[derive(Debug)]
pub(crate) struct Lowered {
    /// The plan.
    pub plan: Plan,
    /// How the edges that it meets have their properties with them.
    pub layouts: Layouts,
    /// The labels of edges that it says, by their names.
    pub edges: Vec<(EdgeLabel, Name)>,
    /// The sequences that it counts by, or asks how far they came.
    pub sequences: BTreeSet<Sequence>,
    /// What it goes by that the tables say.
    pub told: BTreeSet<Told>,
    /// The mark from which on a graph is as the tables say there.
    pub sure: Mark,
    /// The names of it that the catalog has a number for.
    pub known: BTreeSet<Name>,
    /// The parameters whose values it is made by, and those: it is a plan for no others.
    pub settled: BTreeMap<String, Option<Value>>,
    /// Names the catalog has no number for. Nothing goes by them, unless
    /// the catalog is an old one.
    pub unknown: Vec<String>,
}

impl Lowered {
    /// Whether the edges that it says go by the same numbers in `newer`,
    /// it has the sequences that this counts by, and its tables say what this
    /// goes by.
    pub(crate) fn holds_by(&self, newer: &Catalog) -> bool {
        let is_there =
            |sequence: &Sequence| newer.sequence_told(&sequence.name()) == Some(*sequence);
        if !self.sequences.iter().all(is_there) || Told::all_since(&self.told, newer).is_none() {
            return false;
        }
        let mut edges = self.edges.iter();
        edges.all(|(label, name)| newer.edge_label(name) == Some(*label))
    }
}

/// What a plan is carried out for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// What it finds. A plan that changes anything is refused.
    Read(Ending),
    /// What it changes, and what it finds after that.
    Change(Ending),
}

/// How a query ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ending {
    /// With what it returns.
    Result,
    /// With anything else, so it returns nothing.
    Silent,
    /// With as many rows as are to be counted, and returns nothing.
    Counted,
}

/// What a query is written in, and of what.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Speech {
    /// GQL. A list within a list is no entry of the type that a cast says.
    Gql,
    /// SQL of a graph. The type of an array does not say how many dimensions
    /// there are, so a list within a list is one more. What functions of the
    /// system say is given to it, as a [`Call`] has it.
    Sql,
    /// SQL of the system, which such functions are asked of as it runs.
    System,
}

/// The functions of the system that `plan`, of SQL, calls for `purpose` and whose
/// answers `parameters` do not say. One that is called with what another says
/// is found once that is said.
pub(crate) fn calls(
    plan: &PhysicalPlan,
    purpose: Purpose,
    catalog: &Catalog,
    parameters: &BTreeMap<String, Value>,
) -> Result<Vec<Call>, Refused> {
    let mut lower = Lower {
        terms: Terms::new(catalog, parameters)?.speaking(Speech::Sql),
        purpose,
        sequences: BTreeSet::new(),
    };
    let lowered = lower.steps(plan.ops(), &mut Scope::default());
    let calls = lower.terms.into_calls();
    // What they say may be what is refused for want of it.
    if calls.is_empty() {
        let _steps = lowered?;
    }
    Ok(calls)
}

/// The steps of `plan`, for `purpose`, its names read in `catalog` and its parameters in
/// `parameters`.
///
/// # Errors
///
/// [`Refused`].
pub(crate) fn lower(
    plan: &PhysicalPlan,
    (purpose, speech): (Purpose, Speech),
    catalog: &Catalog,
    parameters: &BTreeMap<String, Value>,
) -> Result<Lowered, Refused> {
    let mut lower = Lower {
        terms: Terms::new(catalog, parameters)?
            .speaking(speech)
            .heard(match purpose {
                Purpose::Read(_) => Hearing::Later,
                Purpose::Change(_) => Hearing::Now,
            }),
        purpose,
        sequences: BTreeSet::new(),
    };
    let mut scope = Scope::default();
    let indexes: (_, Reads) = (catalog, |of| clause(of).ok());
    let mut steps = lower.steps(plan.ops(), &mut scope)?;
    lower.terms.settle_conditions(&mut steps);
    steps = beside(seek(steps, indexes));
    steps = toward(steps, indexes, scope.free());
    lower.terms.learned()?;
    if steps.iter_mut().any(nests_change) {
        return Err(Refused::unsupported("a change within a query"));
    }
    let columns = match purpose {
        Purpose::Read(ending) | Purpose::Change(ending) => match ending {
            Ending::Silent | Ending::Counted => Vec::new(),
            Ending::Result => scope.visible(),
        },
    };
    let sequences = std::mem::take(&mut lower.sequences);
    let (known, unknown, settled) = lower.terms.into_parts();
    let Declared { steps, told } = match purpose {
        Purpose::Read(_) => {
            let slots: Vec<_> = columns.iter().map(|(_, slot)| *slot).collect();
            let Declared { steps, told } = declared(steps, catalog);
            Declared {
                steps: closing(ranked(
                    narrow(early(counting_rows(steps), &slots), catalog),
                    catalog,
                )),
                told,
            }
        }
        // They would keep for later what a change makes untrue.
        Purpose::Change(_) => Declared {
            steps,
            told: BTreeSet::new(),
        },
    };
    Ok(Lowered {
        plan: Plan {
            steps,
            columns,
            ending: match purpose {
                Purpose::Read(ending) | Purpose::Change(ending) => ending,
            },
        },
        layouts: catalog.layouts(),
        sequences,
        sure: Told::all_since(&told, catalog).unwrap_or_default(),
        told,
        edges: known
            .iter()
            .filter_map(|name| Some((catalog.edge_label(name)?, name.clone())))
            .collect(),
        known,
        settled,
        unknown,
    })
}

/// Whether a list of steps within `step`, one of the outermost, changes
/// anything that it may not: those that stand beside the others may.
fn nests_change(step: &mut Step) -> bool {
    if let Step::Aside(aside) = step {
        return aside.steps.iter_mut().any(changes_within);
    }
    changes_within(step)
}

/// Whether `op`, which the planner takes for one that reads, changes the graph.
pub(crate) fn changes(op: &PlanOp) -> bool {
    change::is_call(op)
}

/// Whether a list of steps within `step` changes anything.
fn changes_within(step: &mut Step) -> bool {
    let mut within = step.within().into_iter().flatten();
    within.any(|inner| inner.changes() || changes_within(inner))
}

/// The way from operators to steps, of one query.
struct Lower<'q> {
    purpose: Purpose,
    terms: Terms<'q>,
    sequences: BTreeSet<Sequence>,
}

/// The parts of the planner's two operators for a hop, but for what an
/// index would answer.
struct Expansion<'q> {
    src: &'q str,
    edge: Option<&'q str>,
    dst: &'q str,
    direction: EdgeDirection,
    label: Option<&'q EdgeLabelRef>,
    label_expr: Option<&'q LabelExpr>,
    walks: Option<Walked<'q>>,
}

/// The parts for a hop of several edges.
struct Walked<'q> {
    length: &'q VarLenSpec,
    near: Option<&'q str>,
    far: Option<&'q str>,
    path: Option<&'q str>,
}

/// The groupings `sets` by those of the keys `by`, each of them a place.
fn several(by: &[Expr], sets: &[GroupingSet]) -> Result<Sets, Refused> {
    let keys = by.iter().map(|key| {
        if let Expr::Bound(slot) = key {
            return Some(*slot);
        }
        None
    });
    let keys = keys.collect::<Option<_>>();
    let keys = keys.ok_or_else(|| Refused::unsupported("grouping sets of no variables"))?;
    let each = sets.iter().map(|set| {
        let places = set.items.iter().map(|place| usize::try_from(*place));
        places.filter_map(Result::ok).collect()
    });
    Ok(Sets {
        keys,
        each: each.collect(),
    })
}

impl<'q> Lower<'q> {
    /// What lowers a call of a procedure that draws.
    const fn draws(&mut self) -> Draws<'_, 'q> {
        Draws::new(self.purpose, &mut self.terms, &mut self.sequences)
    }

    /// The steps of `ops`, one after another, from a row of `scope`.
    fn steps(&mut self, ops: &[PlanOp], scope: &mut Scope) -> Result<Vec<Step>, Refused> {
        let began = scope.clone();
        let mut steps = Vec::new();
        for (at, op) in ops.iter().enumerate() {
            if let PlanOp::SetOperation { op: how, right } = op {
                steps.push(self.combine(*how, right, (scope, began.clone()))?);
            } else {
                let rest = ops.get(at..).unwrap_or_default();
                let from = steps.len();
                self.step(op, rest, scope, &mut steps)?;
                scope.pay(from, &mut steps)?;
            }
        }
        scope.close(&mut steps);
        Ok(steps)
    }

    /// Adds a hop for each of `edges`, which `rest` begins with, to `steps`.
    fn sides(
        &mut self,
        edges: &[WcojEdge],
        rest: &[PlanOp],
        scope: &mut Scope,
        steps: &mut Vec<Step>,
    ) -> Result<(), Refused> {
        for edge in edges {
            steps.push(Step::Hop(self.side(edge, rest, scope)?));
            self.filter(&edge.dst_filter, scope, steps)?;
        }
        Ok(())
    }

    /// Adds the steps of `op`, the first of `rest`, to `steps`.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "an operator not named here, or one added later, is refused"
    )]
    fn step(
        &mut self,
        op: &PlanOp,
        rest: &[PlanOp],
        scope: &mut Scope,
        steps: &mut Vec<Step>,
    ) -> Result<(), Refused> {
        match op {
            PlanOp::NodeScan {
                variable, label, ..
            } => {
                let label = label.as_ref().map(AsRef::as_ref);
                steps.push(self.scan(scope, variable, label));
            }
            PlanOp::Expand { .. } | PlanOp::ExpandFilter { .. } | PlanOp::ShortestPath { .. } => {
                self.expand(op, rest, scope, steps)?;
            }
            PlanOp::WorstCaseOptimalJoin { edges, .. } => self.sides(edges, rest, scope, steps)?,
            PlanOp::PropertyFilter { predicates, .. } => self.filter(predicates, scope, steps)?,
            PlanOp::Filter { condition } => {
                self.filter(slice::from_ref(condition), scope, steps)?;
            }
            PlanOp::Let { bindings } => {
                for binding in bindings {
                    let value = self.terms.expr(&binding.value, scope)?;
                    steps.push(Step::Let(scope.bind(&binding.variable), value));
                }
            }
            PlanOp::CallProcedure { .. } => self.call(op, scope, steps)?,
            PlanOp::For { .. } => steps.push(self.unnest(op, scope)?),
            PlanOp::DistinctEdges { edges } => {
                let slots = edges.iter().filter_map(|name| scope.slot(name));
                steps.push(Step::DistinctEdges(slots.collect()));
            }
            PlanOp::KeepBindings { bindings } => scope.keep(bindings),
            PlanOp::OptionalMatch { sub_plan } => {
                steps.push(Step::Optional(self.branch(sub_plan, scope)?));
            }
            PlanOp::CartesianProduct { left, right } => {
                steps.push(self.pair(left, right, scope)?);
            }
            PlanOp::InlineProcedureCall {
                sub_plan,
                scope: sees,
                optional,
            } => {
                let unmatched = if *optional {
                    Unmatched::Kept
                } else {
                    Unmatched::Dropped
                };
                steps.push(self.each(sub_plan, sees, unmatched, scope)?);
            }
            PlanOp::Fixpoint {
                first,
                newest,
                step,
                kept,
            } => {
                steps.push(self.fixpoint([first, step], newest, *kept, scope)?);
            }
            PlanOp::Aside { variable, body } => {
                steps.push(self.aside(body.ops(), variable, scope)?);
            }
            PlanOp::Current => steps.push(Step::Current),
            PlanOp::Aggregate {
                group_by,
                sets,
                aggregates,
            } => self.group((group_by, sets), aggregates, scope, steps)?,
            PlanOp::Project { columns, distinct } | PlanOp::Materialize { columns, distinct } => {
                let columns = self.columns(op, columns, scope)?;
                scope.close(steps);
                steps.push(project(columns, (*distinct).into(), scope));
            }
            PlanOp::Window { window, first } => {
                let window = (&**window, first.as_ref());
                steps.push(window::window(&mut self.terms, window, scope)?);
            }
            PlanOp::Sort { order_by } => steps.push(Step::Sort(self.terms.order(order_by, scope)?)),
            PlanOp::TopK {
                order_by,
                k,
                offset,
            } => {
                steps.push(Step::Sort(self.terms.order(order_by, scope)?));
                steps.push(self.slice(offset.as_ref(), Some(k), scope)?);
            }
            PlanOp::Limit { count, offset } => {
                steps.push(self.slice(offset.as_ref(), count.as_ref(), scope)?);
            }
            PlanOp::Merge {
                by,
                matcher,
                on_match,
                on_create,
            } if !matches!(self.purpose, Purpose::Read(_)) => {
                scope.close(steps);
                steps.push(self.merge((by, matcher), [on_match, on_create], scope)?);
            }
            other if other.is_dml() && !matches!(self.purpose, Purpose::Read(_)) => {
                scope.close(steps);
                change::change(&mut self.terms, other, scope, steps)?;
            }
            other => return Err(refused(other)),
        }
        Ok(())
    }

    /// Calls the procedure that `op` names.
    fn call(
        &mut self,
        op: &PlanOp,
        scope: &mut Scope,
        steps: &mut Vec<Step>,
    ) -> Result<(), Refused> {
        if change::is_call(op) && matches!(self.purpose, Purpose::Change(_)) {
            scope.close(steps);
            return change::call(&mut self.terms, op, scope, steps);
        }
        steps.extend(self.draws().steps(op, scope)?);
        Ok(())
    }

    /// The rows before a set operation and those of `right`, which begins
    /// in the second scope of `scopes` where the rows before end in the
    /// first.
    fn combine(
        &mut self,
        how: SetOp,
        right: &PhysicalPlan,
        (scope, mut there): (&Scope, Scope),
    ) -> Result<Step, Refused> {
        let with = self.steps(right.ops(), &mut there)?;
        let mut others = there.visible();
        let columns = scope.visible().into_iter().map(|(name, here)| {
            let at = others.iter().position(|(other, _)| *other == name);
            let beside = at.map(|at| others.remove(at).1);
            Ok((here, beside.ok_or(Refused::Unbound(name))?))
        });
        Ok(Step::Combine {
            how,
            with,
            columns: columns.collect::<Result<_, _>>()?,
        })
    }

    /// The hop for `edge`, a side of a cycle.
    fn side(
        &mut self,
        edge: &WcojEdge,
        rest: &[PlanOp],
        scope: &mut Scope,
    ) -> Result<Hop, Refused> {
        let wants = [
            edge.indexed_edge_equality.is_some(),
            edge.hop_aux_binding.is_some(),
        ];
        if wants.contains(&true) {
            return Err(Refused::unsupported("a property of an edge"));
        }
        let expansion = Expansion {
            src: &edge.src,
            edge: Some(&edge.variable),
            dst: &edge.dst,
            direction: edge.direction,
            label: edge.label.as_ref(),
            label_expr: edge.label_expr.as_ref(),
            walks: edge.var_len.as_ref().map(|length| Walked {
                length,
                near: None,
                far: None,
                path: None,
            }),
        };
        self.hop(&expansion, rest, scope)
    }

    /// A row for each entry of the list of `op`, a `FOR`.
    fn unnest(&mut self, op: &PlanOp, scope: &mut Scope) -> Result<Step, Refused> {
        let PlanOp::For {
            variable,
            list,
            ordinality,
            offset_keyword,
        } = op
        else {
            return Err(refused(op));
        };
        let list = self.terms.expr(list, scope)?;
        let first = i64::from(!*offset_keyword);
        Ok(Step::Unnest {
            entry: scope.bind(variable),
            list,
            number: ordinality.as_ref().map(|name| (scope.bind(name), first)),
            unnested: Unnested::Kept,
        })
    }

    /// Adds the grouping of the rows by `keys`, whose aggregates are filled
    /// in when the scope closes.
    fn group(
        &mut self,
        (keys, sets): (&[ast::Expr], &[GroupingSet]),
        aggregates: &[AggregateSpec],
        scope: &mut Scope,
        steps: &mut Vec<Step>,
    ) -> Result<(), Refused> {
        scope.close(steps);
        let by = self.terms.exprs(keys, scope)?;
        let sets = (!sets.is_empty()).then(|| several(&by, sets)).transpose()?;
        let mut folds = Vec::new();
        for aggregate in aggregates {
            let fold = self.terms.fold(&expr::Aggregate::from(aggregate), scope)?;
            folds.push((scope.fresh(), fold));
        }
        scope.fold(steps.len(), folds);
        steps.push(Step::Fold {
            by,
            sets,
            folds: Vec::new(),
            times: scope.fresh(),
        });
        Ok(())
    }

    /// A scan for `variable`, or a look at the vertex it is already.
    fn scan(&mut self, scope: &mut Scope, variable: &str, wanted: Option<&str>) -> Step {
        let numbered = wanted.map(|name| self.terms.label(name));
        match scope.land(variable) {
            Landing::Meet(slot) => {
                let bound = Expr::Bound(slot);
                Step::Filter(vec![match numbered {
                    Some(label) => Expr::Labeled(Box::new(bound), label),
                    None => Expr::Apply(
                        Function::Not,
                        vec![Expr::Apply(Function::IsNull, vec![bound])],
                    ),
                }])
            }
            Landing::Fill(slot) => {
                let listed = match numbered {
                    None => Listed::Every,
                    Some(Labels::Is(Some(label), _)) => Listed::With(label),
                    Some(_) => Listed::None,
                };
                Step::Scan(slot, listed)
            }
        }
    }

    /// Adds the steps of `op`, a hop, and of what it filters.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "only the operators for a hop come here"
    )]
    fn expand(
        &mut self,
        op: &PlanOp,
        rest: &[PlanOp],
        scope: &mut Scope,
        steps: &mut Vec<Step>,
    ) -> Result<(), Refused> {
        if matches!(op, PlanOp::ShortestPath { .. }) {
            steps.push(self.shortest(op, scope)?);
            return Ok(());
        }
        let (PlanOp::Expand {
            src,
            edge,
            dst,
            direction,
            label,
            label_expr,
            var_len,
            indexed_edge_equality,
            edge_inline_property_predicate,
            edge_inline_vector_predicate,
            hop_aux_binding,
            emit_edge_binding,
            near_group_var,
            far_group_var,
            path_var,
            emit_path_binding,
            ..
        }
        | PlanOp::ExpandFilter {
            src,
            edge,
            dst,
            direction,
            label,
            label_expr,
            var_len,
            indexed_edge_equality,
            edge_inline_property_predicate,
            edge_inline_vector_predicate,
            hop_aux_binding,
            emit_edge_binding,
            near_group_var,
            far_group_var,
            path_var,
            emit_path_binding,
            ..
        }) = op
        else {
            return Err(refused(op));
        };
        let wants = [
            indexed_edge_equality.is_some(),
            edge_inline_property_predicate.is_some(),
            edge_inline_vector_predicate.is_some(),
            hop_aux_binding.is_some(),
        ];
        if wants.contains(&true) {
            return Err(Refused::unsupported("a property of an edge"));
        }
        let path = path_var.as_deref().filter(|_| *emit_path_binding);
        if path.is_some() && var_len.is_none() {
            return Err(Refused::unsupported("a path of one edge"));
        }
        let hop = self.hop(
            &Expansion {
                src,
                edge: emit_edge_binding.then_some(edge.as_ref()),
                dst,
                direction: *direction,
                label: label.as_ref(),
                label_expr: label_expr.as_ref(),
                walks: var_len.as_ref().map(|length| Walked {
                    length,
                    near: near_group_var.as_deref(),
                    far: far_group_var.as_deref(),
                    path,
                }),
            },
            rest,
            scope,
        )?;
        steps.push(Step::Hop(hop));
        match op {
            PlanOp::ExpandFilter { dst_filter, .. } => self.filter(dst_filter, scope, steps),
            _ => Ok(()),
        }
    }

    /// The step of `op`, a search for shortest paths between two vertices that
    /// are found already.
    fn shortest(&mut self, op: &PlanOp, scope: &mut Scope) -> Result<Step, Refused> {
        let PlanOp::ShortestPath {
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
            cost,
        } = op
        else {
            return Err(refused(op));
        };
        if *cost != ShortestPathCost::HopCount {
            return Err(Refused::unsupported("a path of the least cost"));
        }
        let Some(length) = var_len else {
            return Err(Refused::unsupported("a shortest path of one edge"));
        };
        let bound = |name: &str| {
            let slot = scope.slot(name);
            slot.ok_or_else(|| Refused::Unbound(name.to_owned()))
        };
        let (from, to) = (bound(src)?, Landing::Meet(bound(dst)?));
        let walked = Walked {
            length,
            near: None,
            far: None,
            path: path_var.as_deref().filter(|_| *emit_path_binding),
        };
        let walks = walks(&walked, Repeats::Dropped, scope)?;
        let chosen = chosen(*mode)?;
        // Those that are not simply the shortest are found among all.
        let is_listed = walks.least > 1 || matches!(chosen, Chosen::First(_) | Chosen::Lengths(_));
        if is_listed && walks.most.is_none() {
            return Err(Refused::unsupported(
                "several shortest paths, or ones of at least two edges, without a most",
            ));
        }
        Ok(Step::Hop(Hop {
            from,
            to,
            edge: emit_edge_binding.then(|| scope.land(edge)),
            along: along(*direction),
            taken: self.taken(label.as_ref(), label_expr.as_ref()),
            toward: None,
            reach: Reach::Shortest(walks, chosen),
            closing: Vec::new(),
        }))
    }

    /// The edges that a hop takes that names `label`, or wants `labels`.
    fn taken(&mut self, label: Option<&EdgeLabelRef>, labels: Option<&LabelExpr>) -> Taken {
        match (label, labels) {
            (Some(label), _) => match self.terms.label(label) {
                Labels::Is(_, Some(label)) => Taken::Of(label),
                // A name comes to nothing but `Is`.
                Labels::Is(_, None)
                | Labels::Any
                | Labels::Both(_)
                | Labels::One(_)
                | Labels::Not(_) => Taken::None,
            },
            (None, Some(labels)) => Taken::Fitting(self.terms.labels(labels)),
            (None, None) => Taken::Fitting(Labels::Any),
        }
    }

    /// The hop `expansion`, which the operators `rest` follow.
    fn hop(
        &mut self,
        expansion: &Expansion<'_>,
        rest: &[PlanOp],
        scope: &mut Scope,
    ) -> Result<Hop, Refused> {
        let from = scope
            .slot(expansion.src)
            .ok_or_else(|| Refused::Unbound(expansion.src.to_owned()))?;
        let taken = self.taken(expansion.label, expansion.label_expr);
        // The hop's own names are bound only after the one it sets out from
        // is read, and the edge first: `(a)-[a]->(b)` is refused before.
        let edge = expansion.edge.map(|name| scope.land(name));
        let reach = match &expansion.walks {
            None => Reach::One,
            Some(walked) => {
                let edges = repeats(expansion.edge, walked, rest)?;
                Reach::Many(walks(walked, edges, scope)?)
            }
        };
        Ok(Hop {
            from,
            to: scope.land(expansion.dst),
            edge,
            along: along(expansion.direction),
            taken,
            reach,
            closing: Vec::new(),
            toward: None,
        })
    }

    /// Adds a filter for `conditions`, if there are any.
    fn filter(
        &mut self,
        conditions: &[ast::Expr],
        scope: &mut Scope,
        steps: &mut Vec<Step>,
    ) -> Result<(), Refused> {
        let conditions = self.terms.exprs(conditions, scope)?;
        if !conditions.is_empty() {
            steps.push(Step::Filter(conditions));
        }
        Ok(())
    }

    /// The branch of `ops`, which binds what it finds in `scope`.
    fn branch(&mut self, ops: &[PlanOp], scope: &mut Scope) -> Result<Branch, Refused> {
        let mark = scope.fresh();
        let mut within = scope.within();
        let steps = self.steps(ops, &mut within)?;
        scope.adopt(within);
        if steps.iter().all(Step::is_by_row) {
            Ok(Branch { mark, steps })
        } else {
            Err(Refused::unsupported("a result within a pattern"))
        }
    }

    /// The pairs of what `left` and `right` find, which share no variable
    /// but those bound before.
    fn pair(
        &mut self,
        left: &[PlanOp],
        right: &[PlanOp],
        scope: &mut Scope,
    ) -> Result<Step, Refused> {
        let outer = scope.clone();
        let left = self.branch(left, scope)?;
        let mut there = outer.beside(scope);
        let right = self.branch(right, &mut there)?;
        let fills = scope.join(&there, &outer)?;
        Ok(Step::Pair { left, right, fills })
    }

    /// The query `plan` for each row, seeing what `sees` lets it.
    fn each(
        &mut self,
        plan: &PhysicalPlan,
        sees: &InlineProcedureScope,
        unmatched: Unmatched,
        scope: &mut Scope,
    ) -> Result<Step, Refused> {
        let mut within = scope.apart();
        if let Some(seen) = sees.explicit_vars() {
            within.keep(seen);
        }
        let outer = within.clone();
        let steps = self.steps(plan.ops(), &mut within)?;
        Ok(Step::Each {
            steps,
            fills: scope.join(&within, &outer)?,
            unmatched,
        })
    }

    /// The rows of the first of `plans`, and those that the second makes of
    /// the ones before it, which it reads by the name `newest`.
    fn fixpoint(
        &mut self,
        [first, step]: [&PhysicalPlan; 2],
        newest: &str,
        kept: FixpointRows,
        scope: &mut Scope,
    ) -> Result<Step, Refused> {
        let outer = scope.apart();
        let mut began = outer.clone();
        let first = self.steps(first.ops(), &mut began)?;
        let mut within = outer.beside(&began);
        let newest = within.bind(newest);
        let mut within = within.apart();
        let mut step = self.steps(step.ops(), &mut within)?;
        spend(newest, &mut step);
        let mut found = within.visible();
        let columns = began.visible().into_iter().map(|(name, from)| {
            let at = found.iter().position(|(other, _)| *other == name);
            let to = at.map(|at| found.remove(at).1);
            let to = to.ok_or_else(|| Refused::Unbound(name.clone()))?;
            Ok((name, [from, to]))
        });
        let columns = columns.collect::<Result<_, Refused>>()?;
        let _filled = scope.join(&within, &outer)?;
        Ok(Step::Fixpoint(Box::new(Fixpoint {
            first,
            newest,
            step,
            columns,
            repeats: match kept {
                FixpointRows::Every => Repeats::Kept,
                FixpointRows::Distinct => Repeats::Dropped,
            },
        })))
    }

    /// What finds the pattern `matcher`, and what is changed for the rows that
    /// it finds and for the others.
    fn merge(
        &mut self,
        (by, matcher): (&MergeBy, &[PlanOp]),
        [on_match, on_create]: [&[PlanOp]; 2],
        scope: &mut Scope,
    ) -> Result<Step, Refused> {
        let before = scope.clone();
        let matcher = self.branch(matcher, scope)?;
        let made = (on_create, before);
        let merge = change::merge(&mut self.terms, (by, on_match), made, scope)?;
        Ok(Step::Merge(matcher, Box::new(merge)))
    }

    /// The change that `ops` make beside the others, what they return being a
    /// list by the name `variable`.
    fn aside(
        &mut self,
        ops: &[PlanOp],
        variable: &str,
        scope: &mut Scope,
    ) -> Result<Step, Refused> {
        let mut within = scope.apart();
        let steps = self.steps(ops, &mut within)?;
        let returns = derive_output_schema(ops).columns;
        Ok(Step::Aside(Box::new(Aside {
            steps,
            columns: if returns.is_empty() {
                Vec::new()
            } else {
                within.visible()
            },
            rows: scope.bind(variable),
        })))
    }

    /// The names and values of `columns`, those of `op`; every variable in
    /// sight when there are none.
    fn columns(
        &mut self,
        op: &PlanOp,
        columns: &[ProjectColumn],
        scope: &mut Scope,
    ) -> Result<Vec<(String, Expr)>, Refused> {
        if columns.is_empty() {
            let visible = scope.visible().into_iter();
            return Ok(visible
                .map(|(name, slot)| (name, Expr::Bound(slot)))
                .collect());
        }
        let named = derive_output_schema(slice::from_ref(op)).columns;
        let mut out = Vec::with_capacity(columns.len());
        for (column, output) in columns.iter().zip(named) {
            out.push((
                output.name.to_string(),
                self.terms.expr(&column.expr, scope)?,
            ));
        }
        Ok(out)
    }

    /// The rows after `skip`, as many as `most`.
    fn slice(
        &mut self,
        skip: Option<&ast::Expr>,
        most: Option<&ast::Expr>,
        scope: &mut Scope,
    ) -> Result<Step, Refused> {
        let mut number = |given: Option<&ast::Expr>| {
            let number = given.map(|given| self.terms.expr(given, scope));
            let mut number = number.transpose()?;
            if let Some(number) = &mut number {
                self.terms.settle(number);
            }
            Ok(number.map(at_once))
        };
        Ok(Step::Slice {
            skip: number(skip)?,
            most: number(most)?,
        })
    }
}

/// `number`, already worked out if it is the greatest of values that are given:
/// so the planner says that a number of rows is not less than none.
fn at_once(number: Expr) -> Expr {
    let of = if let Expr::Local(_, of) = &number {
        of
    } else {
        &number
    };
    let Expr::Apply(Function::Postgres(greatest @ PostgresFunction::Greatest), of) = of else {
        return number;
    };
    let given = of.iter().map(|value| {
        if let Expr::Constant(value) = value {
            Some(value.clone())
        } else {
            None
        }
    });
    let given: Option<Vec<_>> = given.collect();
    let greatest = given.and_then(|given| eval_postgres_function(*greatest, &given).ok());
    greatest.map_or(number, Expr::Constant)
}

/// Has the step among `steps` that gives a row for each entry of the list in
/// `slot` leave it behind, if nothing else reads it: each row would have all
/// of it with it.
fn spend(slot: Slot, steps: &mut [Step]) {
    let mut all = 0_usize;
    each_step(steps, &mut |step| {
        for expr in step.exprs() {
            all = all.saturating_add(times_read(slot, expr));
        }
    });
    if all == 1 {
        each_step(steps, &mut |step| {
            if let Step::Unnest { list, unnested, .. } = step
                && matches!(list, Expr::Bound(read) if *read == slot)
            {
                *unnested = Unnested::Spent(slot);
            }
        });
    }
}

/// Has `told` see each of `steps`, and those within them.
fn each_step(steps: &mut [Step], told: &mut dyn FnMut(&mut Step)) {
    for step in steps {
        told(step);
        for within in step.within() {
            each_step(within, told);
        }
    }
}

/// How often `expr` reads what is in `slot`.
fn times_read(slot: Slot, expr: &mut Expr) -> usize {
    let own = usize::from(matches!(expr, Expr::Bound(read) if *read == slot));
    let within = expr.children().into_iter();
    within
        .map(|child| times_read(slot, child))
        .fold(own, usize::saturating_add)
}

/// Rows of `columns` alone, which are all that `scope` has after.
fn project(columns: Vec<(String, Expr)>, repeats: Repeats, scope: &mut Scope) -> Step {
    let mut after = scope.renewed();
    let mut projected = Vec::with_capacity(columns.len());
    for (name, value) in columns {
        projected.push((after.show(&name), value));
    }
    *scope = after;
    Step::Project(projected, repeats)
}

/// The walks `walked` asks for, whose edges repeat as `edges` lets them.
fn walks(walked: &Walked<'_>, edges: Repeats, scope: &mut Scope) -> Result<Walks, Refused> {
    let length = |hops: u64| {
        usize::try_from(hops).map_err(|_| Refused::unsupported("a path of so many edges"))
    };
    let mut group = |name: Option<&str>| name.map(|name| scope.bind(name));
    Ok(Walks {
        least: length(walked.length.min)?,
        most: walked.length.max.map(length).transpose()?,
        edges,
        near: group(walked.near),
        far: group(walked.far),
        walk: group(walked.path),
    })
}

/// Whether a walk of `walked` over `edge` may take an edge again: not when
/// an operator of `rest` drops the rows whose walk does.
fn repeats(edge: Option<&str>, walked: &Walked<'_>, rest: &[PlanOp]) -> Result<Repeats, Refused> {
    let is_trail = |op: &PlanOp| matches!(op, PlanOp::DistinctEdges { edges } if edges.iter().any(|name| Some(&**name) == edge));
    if rest.iter().any(is_trail) {
        Ok(Repeats::Dropped)
    } else if walked.length.max.is_some() {
        Ok(Repeats::Kept)
    } else {
        Err(Refused::unsupported(
            "a path of any length that may repeat an edge",
        ))
    }
}

/// Which walks `mode` keeps.
fn chosen(mode: ShortestMode) -> Result<Chosen, Refused> {
    let count =
        |count: u64| usize::try_from(count).map_err(|_| Refused::unsupported("so many paths"));
    Ok(match mode {
        ShortestMode::AnyShortest | ShortestMode::ShortestK(1) => Chosen::One,
        ShortestMode::AllShortest | ShortestMode::ShortestKGroup(1) => Chosen::All,
        ShortestMode::ShortestK(most) => Chosen::First(count(most)?),
        ShortestMode::ShortestKGroup(most) => Chosen::Lengths(count(most)?),
    })
}

/// The way a hop of `direction` takes edges, all of which are directed.
const fn along(direction: EdgeDirection) -> Along {
    match direction {
        EdgeDirection::PointingRight | EdgeDirection::UndirectedOrRight => Along::Out,
        EdgeDirection::PointingLeft | EdgeDirection::LeftOrUndirected => Along::In,
        EdgeDirection::LeftOrRight | EdgeDirection::AnyDirection => Along::Either,
        EdgeDirection::Undirected => Along::Neither,
    }
}

/// The refusal of `op`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "what has no words of its own is refused all the same"
)]
fn refused(op: &PlanOp) -> Refused {
    Refused::unsupported(match op {
        PlanOp::Search { .. } | PlanOp::TextScan { .. } => "SEARCH",
        PlanOp::CallProcedure { .. } => "a call of a procedure",
        PlanOp::UseGraph { .. } => "USE",
        PlanOp::Merge { .. }
        | PlanOp::InsertVertex { .. }
        | PlanOp::InsertEdge { .. }
        | PlanOp::SetProperties { .. }
        | PlanOp::RemoveProperties { .. }
        | PlanOp::DeleteVertex { .. }
        | PlanOp::DetachDeleteVertex { .. }
        | PlanOp::DeleteEdge { .. } => "a change",
        _ => "this way to read the graph",
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use leaph_gql::Value;
    use leaph_gql::parser;
    use leaph_gql::type_check::NoSchema;
    use leaph_gql_planner::build_block_plan;

    use super::{Ending, Purpose, Speech, each_step, lower};
    use crate::catalog::{Catalog, Named};
    use crate::plan::ranked::sliced;
    use crate::plan::{Slot, Step, Unnested};

    /// The places of the columns that `query` comes to.
    fn places(query: &str) -> Vec<Slot> {
        let program = parser::parse(query).unwrap();
        let block = program.transaction_activity.unwrap().body.unwrap();
        let plan = build_block_plan(&block, None).unwrap();
        let lowered = lower(
            &plan,
            (Purpose::Read(Ending::Result), Speech::Sql),
            &Catalog::default(),
            &BTreeMap::new(),
        )
        .unwrap();
        let columns = lowered.plan.columns.into_iter();
        columns.map(|(_, slot)| slot).collect()
    }

    #[test]
    fn a_long_query_has_rows_as_wide_as_a_short_one() {
        let first = "MATCH (a) RETURN a";
        let more = " NEXT MATCH (a)-[:KNOWS]->(b) RETURN b AS a GROUP BY b";
        assert_eq!(places(&(first.to_owned() + &more.repeat(9))), places(first));
    }

    #[test]
    fn only_a_name_that_the_catalog_has_nowhere_is_unknown() {
        let names = [
            Named::NodeLabel("Person".parse().unwrap()),
            Named::EdgeLabel("KNOWS".parse().unwrap()),
        ];
        let catalog = Catalog::default().learn(&names).unwrap();
        let program = parser::parse("MATCH (a:Person)-[:KNOWS]->(b:Ghost) RETURN b").unwrap();
        let block = program.transaction_activity.unwrap().body.unwrap();
        let plan = build_block_plan(&block, None).unwrap();
        let lowered = lower(
            &plan,
            (Purpose::Read(Ending::Result), Speech::Sql),
            &catalog,
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(lowered.unknown, ["Ghost"]);
    }

    #[test]
    fn a_row_leaves_the_newest_rows_behind_once_it_has_one_of_them() {
        let query = "WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 5) \
                     SELECT n FROM t";
        let plan = leaph_sql::plan(query, &NoSchema, None).unwrap();
        let mut lowered = lower(
            &plan,
            (Purpose::Read(Ending::Result), Speech::Sql),
            &Catalog::default(),
            &BTreeMap::new(),
        )
        .unwrap();
        let (mut newest, mut left) = (Vec::new(), Vec::new());
        each_step(&mut lowered.plan.steps, &mut |step| {
            if let Step::Fixpoint(fixpoint) = step {
                newest.push(Unnested::Spent(fixpoint.newest));
            } else if let Step::Unnest { unnested, .. } = step {
                left.push(*unnested);
            }
        });
        assert_eq!(newest.len(), 1);
        assert_eq!(left, newest);
    }

    #[test]
    fn a_number_of_rows_that_is_given_is_worked_out_at_once() {
        let query = "SELECT n FROM (SELECT n, row_number() OVER (ORDER BY n) AS r \
                     FROM generate_series(1, 9) AS n) AS t WHERE r <= $1";
        let plan = leaph_sql::plan(query, &NoSchema, None).unwrap();
        let numbers = [-1, 4].map(|most| {
            let given = BTreeMap::from([("1".to_owned(), Value::Int64(most))]);
            let mut lowered = lower(
                &plan,
                (Purpose::Read(Ending::Result), Speech::Sql),
                &Catalog::default(),
                &given,
            )
            .unwrap();
            let mut numbers = Vec::new();
            each_step(&mut lowered.plan.steps, &mut |step| {
                numbers.extend(sliced(step));
            });
            numbers
        });
        assert_eq!(numbers, [[0], [4]]);
    }
}
