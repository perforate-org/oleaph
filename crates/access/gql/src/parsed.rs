//! The text of a query, and its plan before its names mean anything.

use std::collections::BTreeMap;

use leaph_gql::ast::{Statement, StatementBlock};
use leaph_gql::{GqlError, Value, parser, validate};
use leaph_gql_planner::{PhysicalPlan, PlannerError, build_block_plan};

use crate::catalog::Catalog;
use crate::plan::lower::{self, Lowered, Refused};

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
pub struct Parsed {
    text: String,
    plan: PhysicalPlan,
}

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
        Ok(Self {
            text: text.to_owned(),
            plan: build_block_plan(&block, None)?,
        })
    }

    /// The text.
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// Its plan by the names in `catalog`, its parameters `$name` the values
    /// of `parameters`.
    pub(crate) fn lowered(
        &self,
        catalog: &Catalog,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Lowered, Refused> {
        lower::lower(&self.plan, catalog, parameters)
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
