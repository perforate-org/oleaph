//! The text of a query, and its plan before its names mean anything.

pub(crate) mod indexing;
mod kept;

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use leaph_gql::ast::{
    ResultStatement, Statement, StatementBlock, TransactionAccessMode, TransactionActivity,
    TransactionEnd,
};
use leaph_gql::{GqlError, Value, parser, validate};
use leaph_gql_planner::{PhysicalPlan, PlannerError, build_block_plan};

use self::indexing::IndexChange;
use self::kept::Kept;
use crate::catalog::Catalog;
use crate::plan::lower::{self, Ending, Lowered, Purpose, Refused};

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
    /// It is no query: it makes or drops indexes. That is no part of a
    /// transaction, and nothing for one who may only read.
    #[error("a text that makes or drops an index goes by itself, from one who may write")]
    Indexing(Vec<IndexChange>),
}

/// The queries that were asked last. A panic leaves it whole.
static KEPT: RwLock<Kept<Parsed>> = RwLock::new(Kept::new());

/// A query that has a plan, whose names may mean anything yet.
#[derive(Debug, Clone)]
pub struct Parsed(Arc<Planned>);

/// A text and what it comes to.
#[derive(Debug)]
struct Planned {
    text: String,
    plan: PhysicalPlan,
    ending: Ending,
}

impl Parsed {
    /// The query that `text` is. One asked before is likely at hand.
    ///
    /// # Errors
    ///
    /// [`Unfit`].
    pub fn of(text: &str) -> Result<Self, Unfit> {
        let old = {
            let kept = KEPT.read().unwrap_or_else(PoisonError::into_inner);
            if let Some(young) = kept.young(text) {
                return Ok(young);
            }
            kept.old(text)
        };
        let parsed = old.map_or_else(
            || Planned::of(text).map(|planned| Self(Arc::new(planned))),
            Ok,
        )?;
        KEPT.write()
            .unwrap_or_else(PoisonError::into_inner)
            .keep(text, parsed.clone());
        Ok(parsed)
    }

    /// The text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.0.text
    }

    /// Whether it changes the graph, so that it is an [`Edit`](crate::Edit)
    /// and no [`Query`](crate::Query).
    #[must_use]
    pub fn is_edit(&self) -> bool {
        self.0.plan.has_dml()
    }

    /// How it ends.
    pub(crate) fn ending(&self) -> Ending {
        self.0.ending
    }

    /// Its plan for `purpose` by the names in `catalog`, its parameters `$name` the values
    /// of `parameters`.
    pub(crate) fn lowered(
        &self,
        purpose: Purpose,
        catalog: &Catalog,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Lowered, Refused> {
        lower::lower(&self.0.plan, purpose, catalog, parameters)
    }
}

impl Planned {
    /// What `text` comes to.
    fn of(text: &str) -> Result<Self, Unfit> {
        let program = parser::parse(text).map_err(|error| match indexing::changes(text) {
            Some(Ok(changes)) => Unfit::Indexing(changes),
            Some(Err(unfit)) => unfit,
            None => error.into(),
        })?;
        validate::validate(&program)?;
        let refuse = |what: &str| Refused::Unsupported(what.to_owned());
        if !program.session_activity.is_empty() {
            return Err(refuse("a change of the session").into());
        }
        let mut is_read_only = false;
        let body = match program.transaction_activity {
            Some(TransactionActivity {
                start: Some(start),
                body,
                end: Some(TransactionEnd::Commit),
                ..
            }) => {
                is_read_only = start
                    .access_modes
                    .contains(&TransactionAccessMode::ReadOnly);
                body
            }
            Some(activity) if activity.start.is_some() || activity.end.is_some() => {
                return Err(refuse("a transaction of several requests").into());
            }
            Some(activity) => activity.body,
            None => None,
        };
        let block = body.ok_or_else(|| refuse("an empty query"))?;
        if is_set_after_next(&block) {
            return Err(refuse("a set operation after NEXT").into());
        }
        let plan = build_block_plan(&block, None)?;
        if is_read_only && plan.has_dml() {
            return Err(refuse("a change in a READ ONLY transaction").into());
        }
        Ok(Self {
            text: text.to_owned(),
            plan,
            ending: ending(&block),
        })
    }
}

/// How `block` ends.
fn ending(block: &StatementBlock) -> Ending {
    let last = block.next.last();
    let last = last.map_or(&block.first, |next| &next.statement);
    let returns = |result: &ResultStatement| !matches!(result, ResultStatement::Finish);
    let is_returned = matches!(last, Statement::Query(query)
        if query.left.result.as_ref().is_some_and(returns));
    if is_returned {
        Ending::Result
    } else {
        Ending::Silent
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
