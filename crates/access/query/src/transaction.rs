//! Several queries, asked one by one, that come to pass at one moment.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use oleaph_client::Error::Contended;
use oleaph_client::{Basis, Shards, Tries};
use oleaph_gql::{Answer, Catalog, Draft, Parsed, Text, Unfit, Unplaced, Value, Written};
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
    /// What time it began, which it is to all of its queries.
    now: Duration,
    /// `None` once a query had no answer.
    so_far: Option<SoFar>,
    /// How far it was at each [`Saved`] after the beginning.
    saves: Vec<Option<SoFar>>,
}

/// Where a transaction may go back to: its beginning, unless
/// [`Transaction::save`] gave it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Saved(usize);

/// How far a transaction got.
#[derive(Debug, Clone, Default)]
struct SoFar(Option<Edits>);

/// What the queries of a transaction read and would change.
#[derive(Debug, Clone)]
struct Edits {
    written: Written,
    /// The names that they went by.
    catalog: Arc<Catalog>,
}

impl<'shards, S: Shards> Transaction<'shards, S> {
    /// One of `namespace` as it is now, asked by `queries`.
    #[must_use]
    pub fn new(queries: &Queries<'shards, S>, namespace: NamespaceId) -> Self {
        Self {
            basis: queries.basis(namespace),
            queries: queries.again(),
            tries: Tries::default(),
            now: queries.now(),
            so_far: Some(SoFar::default()),
            saves: Vec::new(),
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
        let parameters = parsed.timed(parameters, || self.now);
        let asked = [(parsed, &*parameters)];
        let namespace = self.basis.namespace();
        let edits = Box::pin(self.queries.edits(namespace, &asked)).await;
        let (edits, mut catalog) = match edits {
            Err(unanswered @ Unanswered::Unfit(Unfit::System(_))) => {
                let queries = &self.queries;
                let answer = queries.or_system(namespace, Err(unanswered), &parameters);
                let answer = answer.await?;
                // It read nothing that others may change.
                self.so_far = Some(so_far);
                return Ok(answer);
            }
            edits => edits?,
        };
        let graph = self.queries.numbering(&self.basis);
        let mut draft = match so_far.0 {
            // The entries that it keeps and the tables it is held against are
            // those of its first query.
            Some(before) if before.catalog.mark() != catalog.mark() => return Err(anew()),
            Some(before) => Draft::resumed(&graph, before.written),
            None => Draft::of(&graph, &catalog),
        };
        let mut answer = None;
        for edit in &edits {
            let step = self.queries.step(namespace, (edit, draft), &mut catalog);
            let (unplaced, edited) = Box::pin(step).await??;
            answer = Some(unplaced);
            draft = edited.into_draft();
        }
        let mut written = draft.into_written();
        let answer = match answer {
            Some(unplaced) => self.placed(unplaced, &mut written).await?,
            None => Answer::default(),
        };
        self.so_far = Some(SoFar(Some(Edits { written, catalog })));
        Ok(answer)
    }

    /// `unplaced` with the ids that the new vertices are to have, as they have
    /// in what is `written` from here on, if it tells of any.
    async fn placed(
        &self,
        unplaced: Unplaced,
        written: &mut Written,
    ) -> Result<Answer, Unanswered> {
        if !unplaced.is_awaiting() {
            return Ok(unplaced.placed(&BTreeMap::new()));
        }
        let changes = written.changes().map_err(Broken::from)?;
        let numbers = Box::pin(self.basis.number(&changes, &self.tries)).await;
        let numbers = numbers.map_err(Broken::Unread)?;
        written.number(numbers.clone());
        Ok(unplaced.placed(&numbers))
    }

    /// Where it is now, to go [back](Self::back) to.
    pub fn save(&mut self) -> Saved {
        self.saves.push(self.so_far.clone());
        Saved(self.saves.len())
    }

    /// Goes back to where it was at `saved`, as if nothing had been asked
    /// since. What was saved later is gone.
    pub fn back(&mut self, saved: Saved) {
        self.saves.truncate(saved.0);
        self.so_far = match saved.0.checked_sub(1) {
            None => Some(SoFar::default()),
            Some(place) => self.saves.get(place).cloned().flatten(),
        };
    }

    /// Forgets `saved` and what was saved later: it never goes back there.
    pub fn release(&mut self, saved: Saved) {
        self.saves.truncate(saved.0.saturating_sub(1));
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
        let Edits { written, catalog } = edits;
        let graph = self.queries.numbering(&self.basis);
        let draft = Draft::resumed(&graph, written);
        let namespace = self.basis.namespace();
        let concluded = self.queries.conclude(namespace, draft, &catalog);
        let changes = Box::pin(concluded).await??;
        let made = Box::pin(self.basis.commit(&changes, &self.tries)).await;
        if made.is_err() {
            // It may have gone by tables or indexes that are there no more,
            // and the next one is not to.
            let _newer = self.queries.catalog(namespace).await;
        }
        let _numbers = made?;
        Ok(())
    }
}

/// Why a transaction is to be begun anew.
const fn anew() -> Unanswered {
    Unanswered::Broken(Broken::Unread(Contended))
}
