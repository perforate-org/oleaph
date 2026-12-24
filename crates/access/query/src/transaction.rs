//! Several queries, asked one by one, that come to pass at one moment.

use std::collections::BTreeMap;
use std::sync::Arc;

use oleaph_client::Error::Contended;
use oleaph_client::{Basis, Shards, Tries};
use oleaph_gql::{Answer, Catalog, Draft, Parsed, Text, Unfit, Value, Written};
use oleaph_shard::NamespaceId;

use crate::queries::Queries;
use crate::unanswered::{Broken, Unanswered};

/// A transaction of a namespace that is not over: each query sees what those
/// before it changed, nobody else does, and all of the changes are made in
/// the end or none.
///
/// It holds nothing that others wait for. What it read is looked at again
/// when it is over, and unless it all stands, as if every query had run just
/// then, nothing is changed: whoever asked begins it anew.
#[derive(Debug)]
pub struct Transaction<'shards, S> {
    queries: Queries<'shards, S>,
    basis: Basis<'shards, S>,
    tries: Tries,
    /// `None` once a query had no answer.
    so_far: Option<SoFar>,
}

/// How far a transaction got: what it may go back to.
#[derive(Debug, Clone, Default)]
pub struct SoFar(Option<Edits>);

/// What the queries of a transaction read and would change.
#[derive(Debug, Clone)]
struct Edits {
    written: Written,
    /// The names that they went by.
    catalog: Arc<Catalog>,
}

impl<'shards, S: Shards> Transaction<'shards, S> {
    /// One of `namespace` as it is now.
    pub(crate) fn new(queries: Queries<'shards, S>, namespace: NamespaceId) -> Self {
        Self {
            basis: queries.basis(namespace),
            queries,
            tries: Tries::default(),
            so_far: Some(SoFar::default()),
        }
    }

    /// The answer to `text`, whose parameters `$name` are the values of
    /// `parameters`. A vertex that is new has the id that it will have.
    ///
    /// Once one has none, neither has any other before [`Self::back`].
    ///
    /// # Errors
    ///
    /// [`Unanswered`], with [`Unanswered::Alone`] when it makes or drops
    /// indexes or tables, and with
    /// [`Error::Contended`](oleaph_client::Error::Contended) when the
    /// transaction is to be begun anew.
    pub async fn ask(
        &mut self,
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let so_far = self.so_far.take().ok_or(Unanswered::Undone)?;
        let parsed = match Parsed::of(text) {
            Err(Unfit::Indexing(_) | Unfit::Defining(_)) => return Err(Unanswered::Alone),
            parsed => parsed?,
        };
        let asked = [(parsed, parameters)];
        let namespace = self.basis.namespace();
        let (edits, mut catalog) = self.queries.edits(namespace, &asked).await?;
        let mut draft = match so_far.0 {
            // The entries that it keeps and the tables it is held against are
            // those of its first query.
            Some(before) if before.catalog.mark() != catalog.mark() => return Err(anew()),
            Some(before) => Draft::resumed(&self.basis, before.written),
            None => Draft::of(&self.basis, &catalog),
        };
        let mut answer = None;
        for edit in &edits {
            let step = self.queries.step(namespace, (edit, draft), &mut catalog);
            let (unplaced, edited) = step.await??;
            answer = Some(unplaced);
            draft = edited.into_draft();
        }
        let mut written = draft.into_written();
        let answer = match answer {
            Some(unplaced) if unplaced.is_awaiting() => {
                let changes = written.changes().map_err(Broken::from)?;
                let numbers = self.basis.number(&changes, &self.tries).await;
                let numbers = numbers.map_err(Broken::Unread)?;
                written.number(numbers.clone());
                unplaced.placed(&numbers)
            }
            Some(unplaced) => unplaced.placed(&BTreeMap::new()),
            None => Answer::default(),
        };
        self.so_far = Some(SoFar(Some(Edits { written, catalog })));
        Ok(answer)
    }

    /// How far it is; `None` once a query had no answer.
    #[must_use]
    pub fn so_far(&self) -> Option<SoFar> {
        self.so_far.clone()
    }

    /// Goes back to where it was at `so_far`, as if nothing had been asked
    /// since.
    pub fn back(&mut self, so_far: SoFar) {
        self.so_far = Some(so_far);
    }

    /// Makes all of its changes.
    ///
    /// # Errors
    ///
    /// [`Unanswered`], [`Unanswered::Undone`] once a query had no answer, and with
    /// [`Error::Contended`](oleaph_client::Error::Contended) when something
    /// that it read is no longer so, and none of them is made. After
    /// [`Error::Uncertain`](oleaph_client::Error::Uncertain) they may have
    /// been.
    pub async fn commit(self) -> Result<(), Unanswered> {
        let Some(edits) = self.so_far.ok_or(Unanswered::Undone)?.0 else {
            return Ok(());
        };
        let changes = edits.written.changes().map_err(Broken::from)?;
        let _numbers = self.basis.commit(&changes, &self.tries).await?;
        Ok(())
    }
}

/// Why a transaction is to be begun anew.
const fn anew() -> Unanswered {
    Unanswered::Broken(Broken::Unread(Contended))
}
