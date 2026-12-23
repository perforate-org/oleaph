//! A query on its way from its text to its answer.

use std::collections::BTreeMap;

use leaph_gql::ast::{Statement, StatementBlock};
use leaph_gql::{GqlError, Value, parser, validate};
use leaph_gql_planner::{PhysicalPlan, PlannerError, build_block_plan};

use crate::answer::{self, Answered};
use crate::catalog::Catalog;
use crate::graph::Graph;
use crate::lower::{self, Lowered, Refused};
use crate::plan::Slot;
use crate::run::{Broken, Row, Run};

/// Why a text cannot be asked. Nothing was read for it.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unfit {
    /// It is no GQL.
    #[error(transparent)]
    Invalid(#[from] GqlError),
    /// There is no plan for it.
    #[error(transparent)]
    Unplanned(#[from] PlannerError),
    /// It is more than a query, or asks for what is not supported yet.
    #[error(transparent)]
    Refused(#[from] Refused),
}

/// A query that has a plan, whose names may mean anything yet.
#[derive(Debug)]
pub struct Parsed(PhysicalPlan);

impl Parsed {
    /// The query that `text` is.
    ///
    /// # Errors
    ///
    /// [`Unfit`].
    pub fn of(text: &str) -> Result<Self, Unfit> {
        let program = parser::parse(text)?;
        validate::validate(&program)?;
        let refuse = |what: &str| Refused::Unsupported(what.to_owned());
        if !program.session_activity.is_empty() {
            return Err(refuse("a change of the session").into());
        }
        let body = match program.transaction_activity {
            Some(activity) if activity.start.is_some() || activity.end.is_some() => {
                return Err(refuse("a transaction of several queries").into());
            }
            Some(activity) => activity.body,
            None => None,
        };
        let block = body.ok_or_else(|| refuse("an empty query"))?;
        if is_set_after_next(&block) {
            return Err(refuse("a set operation after NEXT").into());
        }
        Ok(Self(build_block_plan(&block, None)?))
    }

    /// The query by the names in `catalog`, its parameters `$name` the
    /// values of `parameters`.
    ///
    /// # Errors
    ///
    /// [`Unfit::Refused`].
    pub fn resolve(
        &self,
        catalog: &Catalog,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Query, Unfit> {
        Ok(Query(lower::lower(&self.0, catalog, parameters)?))
    }
}

/// Whether `block` puts results together after a `NEXT`: the planner does
/// not say which rows the second of them begins with.
fn is_set_after_next(block: &StatementBlock) -> bool {
    block
        .next
        .iter()
        .any(|next| matches!(&next.statement, Statement::Query(query) if !query.rest.is_empty()))
}

/// A query that can run.
#[derive(Debug)]
pub struct Query(Lowered);

impl Query {
    /// The names in it that the catalog has no number for. Nothing goes by
    /// them, unless the catalog is an old one.
    #[must_use]
    pub fn unknown(&self) -> &[String] {
        &self.0.unknown
    }

    /// What it finds in `graph`.
    ///
    /// # Errors
    ///
    /// [`Broken`].
    pub async fn run<'q, G: Graph>(
        &'q self,
        graph: &'q G,
    ) -> Result<Found<'q, G>, Broken<G::Error>> {
        let plan = &self.0.plan;
        let mut run = Run::new(graph);
        let rows = run.steps(&plan.steps, vec![Row::default()]).await?;
        Ok(Found {
            run,
            columns: &plan.columns,
            rows,
        })
    }
}

/// What a query found: rows that still hold vertices and edges.
#[derive(Debug)]
pub struct Found<'q, G> {
    run: Run<'q, G>,
    columns: &'q [(String, Slot)],
    rows: Vec<Row>,
}

impl<G: Graph> Found<'_, G> {
    /// It as an answer, the graph shown by the names in `catalog`.
    ///
    /// # Errors
    ///
    /// [`Broken`].
    pub async fn answer(&mut self, catalog: &Catalog) -> Result<Answered, Broken<G::Error>> {
        answer::answer(&mut self.run, self.columns, &self.rows, catalog).await
    }
}
