//! Asking a namespace a query.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use leaph_gql::ast::{Statement, StatementBlock};
use leaph_gql::{GqlError, Value, parser, validate};
use leaph_gql_planner::{PhysicalPlan, PlannerError, build_block_plan};
use oleaph_client::{Shards, Snapshot};
use oleaph_shard::NamespaceId;

use crate::answer::{self, Answer, Named};
use crate::catalog::Catalog;
use crate::catalogs::{Catalogs, Error};
use crate::lower::{self, Refused};
use crate::plan::Plan;
use crate::run::{Broken, Row, Run};

/// How often a query is begun again, at a new moment, when a shard no
/// longer knows the one it was asked for.
const TRIES: usize = 3;

/// The catalogs that queries have read, for the next ones.
///
/// A name never changes its number, so one that is known is right for good,
/// and a query reads a catalog again only for a name that is not in it.
#[derive(Debug, Default)]
pub struct Known(Mutex<BTreeMap<NamespaceId, Arc<Catalog>>>);

impl Known {
    fn get(&self, namespace: NamespaceId) -> Option<Arc<Catalog>> {
        let known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        known.get(&namespace).map(Arc::clone)
    }

    fn keep(&self, namespace: NamespaceId, catalog: &Arc<Catalog>) {
        let _older = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(namespace, Arc::clone(catalog));
    }
}

/// The queries of the namespaces on some shards.
#[derive(Debug)]
pub struct Queries<'shards, S> {
    shards: &'shards S,
    known: Arc<Known>,
}

/// Why a query has no answer.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unanswered {
    /// It is no GQL.
    #[error(transparent)]
    Invalid(#[from] GqlError),
    /// There is no plan for it.
    #[error(transparent)]
    Unplanned(#[from] PlannerError),
    /// It is more than a query, or asks for what is not supported yet.
    #[error(transparent)]
    Refused(#[from] Refused),
    /// The names of the namespace could not be read.
    #[error(transparent)]
    Catalog(#[from] Error),
    /// It came to nothing as it ran.
    #[error(transparent)]
    Broken(#[from] Broken),
}

impl<'shards, S: Shards> Queries<'shards, S> {
    /// Those of the namespaces on `shards`.
    #[must_use]
    pub fn new(shards: &'shards S) -> Self {
        Self::knowing(shards, Arc::default())
    }

    /// Those of the namespaces on `shards`, some of whose catalogs are
    /// `known` from earlier ones.
    #[must_use]
    pub const fn knowing(shards: &'shards S, known: Arc<Known>) -> Self {
        Self { shards, known }
    }

    /// The answer of `namespace` to the GQL query `text`, whose parameters
    /// `$name` are the values of `parameters`. It sees the namespace as of
    /// one moment, whichever shards hold it and wherever they move
    /// meanwhile.
    ///
    /// # Errors
    ///
    /// [`Unanswered`]. Nothing is read of a query that is invalid or
    /// refused but the names in it.
    pub async fn gql(
        &self,
        namespace: NamespaceId,
        text: &str,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let physical = plan(text)?;
        let mut catalog = self.catalog(namespace).await?;
        let mut lowered = lower::lower(&physical, &catalog, parameters)?;
        if !lowered.unknown.is_empty() {
            catalog = self.catalog_again(namespace).await?;
            lowered = lower::lower(&physical, &catalog, parameters)?;
        }
        drop(physical);
        for _ in 1..TRIES {
            match self.run(namespace, &lowered.plan, &catalog).await {
                Err(Unanswered::Broken(Broken::Client(oleaph_client::Error::Unsettled(_)))) => {}
                answered => return answered,
            }
        }
        self.run(namespace, &lowered.plan, &catalog).await
    }

    /// The answer of `namespace` to `plan` as it is now, by the names in
    /// `catalog` or a newer one.
    async fn run(
        &self,
        namespace: NamespaceId,
        plan: &Plan,
        catalog: &Catalog,
    ) -> Result<Answer, Unanswered> {
        let graph = Snapshot::now(self.shards, namespace);
        let mut run = Run::new(&graph);
        let rows = run.steps(&plan.steps, vec![Row::default()]).await?;
        match answer::answer(&mut run, &plan.columns, &rows, catalog).await? {
            Named::All(answer) => Ok(answer),
            Named::Some(_) => {
                let newer = self.catalog_again(namespace).await?;
                match answer::answer(&mut run, &plan.columns, &rows, &newer).await? {
                    Named::All(answer) | Named::Some(answer) => Ok(answer),
                }
            }
        }
    }

    /// The catalog of `namespace`, as it was read before if it was.
    async fn catalog(&self, namespace: NamespaceId) -> Result<Arc<Catalog>, Error> {
        match self.known.get(namespace) {
            Some(catalog) => Ok(catalog),
            None => self.catalog_again(namespace).await,
        }
    }

    /// The catalog of `namespace` as it is now.
    async fn catalog_again(&self, namespace: NamespaceId) -> Result<Arc<Catalog>, Error> {
        let catalog = Arc::new(Catalogs::new(self.shards).read(namespace).await?);
        self.known.keep(namespace, &catalog);
        Ok(catalog)
    }
}

/// The planner's plan of `text`.
fn plan(text: &str) -> Result<PhysicalPlan, Unanswered> {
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
    Ok(build_block_plan(&block, None)?)
}

/// Whether `block` puts results together after a `NEXT`: the planner does
/// not say which rows the second of them begins with.
fn is_set_after_next(block: &StatementBlock) -> bool {
    block
        .next
        .iter()
        .any(|next| matches!(&next.statement, Statement::Query(query) if !query.rest.is_empty()))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_shard::NamespaceId;

    use super::Known;

    #[test]
    fn a_catalog_is_known_once_it_was_read() {
        let known = Known::default();
        assert_eq!(known.get(NamespaceId::DEFAULT), None);
        let read = Arc::default();
        known.keep(NamespaceId::DEFAULT, &read);
        assert_eq!(known.get(NamespaceId::DEFAULT), Some(read));
    }
}
