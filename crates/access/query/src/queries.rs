//! Asking a namespace a query.

use std::collections::BTreeMap;
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::{Either, join, select};
use oleaph_client::Error::{self, Contended, Uncertain};
use oleaph_client::{Basis, Errand, Fate, Moment, Returned, Shards, Tries, Unmade};
use oleaph_gql::{
    Answer, Answered, Catalog, Changes, Draft, Edit, Fault, IndexChange, Mark, Named, Parsed,
    Query, Refused, Statement, Text, Unfit, Unplaced, Value, numbered,
};
use oleaph_graph::GlobalVertexId;
use oleaph_meta::Assurance;
use oleaph_shard::NamespaceId;
use oleaph_storage::Deadline;

use crate::catalogs::{self, Catalogs};
use crate::indexing::Indexing;
use crate::sent::{self, Asked, Report};
use crate::tabling::Tabling;
use crate::unanswered::{Broken, Unanswered};

/// How often a query is begun again, at a new moment, when a shard no
/// longer knows the one it was asked for.
const TRIES: usize = 3;

/// How long a node runs queries that were sent to it, before it changes
/// anything: the rest of what a client waits for an answer, three seconds,
/// is for that. Queries that take longer run where they were asked.
const PATIENCE: Duration = Duration::from_secs(2);

/// The catalogs that queries have read, for the next ones.
///
/// A name never changes its number, so one that is known is right for good,
/// and a query reads a catalog again only for a name that is not in it.
#[derive(Debug, Default)]
pub struct Known(Mutex<BTreeMap<NamespaceId, Arc<Catalog>>>);

impl Known {
    /// The names known of `namespace`, which are none at first.
    fn get(&self, namespace: NamespaceId) -> Arc<Catalog> {
        let known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        known.get(&namespace).map(Arc::clone).unwrap_or_default()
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
    /// One that changes the graph makes all its changes at one moment, as if
    /// it ran then, or none. Names that it writes and the namespace does not
    /// have yet are given numbers first, for good.
    ///
    /// One that makes or drops indexes or tables answers nothing, once they are whole
    /// or gone. Everyone reads and writes meanwhile, and whoever asks again
    /// goes on with what was left half done.
    ///
    /// # Errors
    ///
    /// [`Unanswered`]. Nothing is read of a query that is invalid or
    /// refused but the names in it. After
    /// [`Error::Uncertain`](oleaph_client::Error::Uncertain) its changes
    /// may have been made, and after [`Unanswered::Unheard`] they were.
    pub async fn gql(
        &self,
        namespace: NamespaceId,
        text: &str,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        self.ask(namespace, Text::gql(text), parameters).await
    }

    /// The answer of `namespace` to the statement `text` in SQL, whose
    /// parameter `$1` is the first of `parameters`: as [`Self::gql`], over a
    /// table for each label, whose rows are the vertices or the edges that
    /// carry it.
    ///
    /// # Errors
    ///
    /// As [`Self::gql`].
    pub async fn sql(
        &self,
        namespace: NamespaceId,
        text: &str,
        parameters: &[Value],
    ) -> Result<Answer, Unanswered> {
        let parameters = numbered(parameters.iter().cloned());
        self.ask(namespace, Text::sql(text), &parameters).await
    }

    /// The answer of `namespace` to `statement`: as [`Self::ask`], at one
    /// moment.
    ///
    /// Only a node to remove that has too many edges to go at once, 16,384,
    /// loses some first, in transactions of their own: whoever reads it then
    /// finds the rest, and if this fails part way they stay, for another
    /// call to remove.
    ///
    /// # Errors
    ///
    /// As [`Self::gql`], and as [`Statement::answered`] when nothing was
    /// changed as a node is not there.
    pub async fn answer(
        &self,
        namespace: NamespaceId,
        statement: &Statement,
    ) -> Result<Answer, Unanswered> {
        loop {
            let answer = self.once(namespace, statement).await;
            let is_crowded = answer.as_ref().is_err_and(Unanswered::is_crowded);
            let Some(thinning) = statement.thinning().filter(|_| is_crowded) else {
                return answer;
            };
            match self.once(namespace, &thinning).await {
                // How many went is all that was lost.
                Ok(_) | Err(Unanswered::Unheard) => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// The answer of `namespace` to `statement`, at one moment or not at all.
    async fn once(
        &self,
        namespace: NamespaceId,
        statement: &Statement,
    ) -> Result<Answer, Unanswered> {
        let ask = |text, parameters| self.ask(namespace, text, parameters);
        statement.answered(ask).await
    }

    /// The answer of `namespace` to `text`, in the language that it is in:
    /// as [`Self::gql`], also of [`numbered`] parameters.
    ///
    /// # Errors
    ///
    /// As [`Self::gql`].
    pub async fn ask(
        &self,
        namespace: NamespaceId,
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let parsed = match Parsed::of(text) {
            Err(Unfit::Indexing(changes)) => {
                return Box::pin(self.index(namespace, changes)).await;
            }
            Err(Unfit::Defining(defining)) => {
                let tabling = Tabling::new(self.shards, namespace);
                Box::pin(tabling.change(&defining)).await?;
                let _newer = self.catalog(namespace).await?;
                return Ok(Answer::default());
            }
            parsed => parsed?,
        };
        if parsed.is_edit() {
            let mut answers = Box::pin(self.edit(namespace, &[(parsed, parameters)])).await?;
            Ok(answers.pop().unwrap_or_default())
        } else {
            Box::pin(self.look(namespace, &parsed, parameters)).await
        }
    }

    /// The answers of `namespace` to several queries, each a text and its
    /// parameters, as one transaction: they run one after another at one
    /// moment, each on what those before it changed, and all of their
    /// changes are made or none.
    ///
    /// # Errors
    ///
    /// As [`Self::gql`], for the first that has no answer.
    pub async fn all(
        &self,
        namespace: NamespaceId,
        queries: &[(Text, &BTreeMap<String, Value>)],
    ) -> Result<Vec<Answer>, Unanswered> {
        let parsed = queries
            .iter()
            .map(|(text, parameters)| Ok((Parsed::of(text.clone())?, *parameters)));
        let parsed: Vec<_> = parsed.collect::<Result<_, Unfit>>()?;
        Box::pin(self.edit(namespace, &parsed)).await
    }

    /// As [`Self::gql`], for whoever may read the namespace but not change
    /// it: a query that would is refused.
    ///
    /// # Errors
    ///
    /// As [`Self::gql`], and [`Refused`] for one that changes the graph.
    pub async fn read(
        &self,
        namespace: NamespaceId,
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let parsed = Parsed::of(text)?;
        Box::pin(self.look(namespace, &parsed, parameters)).await
    }

    /// As [`Self::read`], of `namespace` as it was at `moment`: each query of
    /// one moment sees the same, whatever changes meanwhile.
    ///
    /// # Errors
    ///
    /// As [`Self::read`], and with
    /// [`Error::Unsettled`](oleaph_client::Error::Unsettled) when a shard
    /// no longer knows the moment.
    pub async fn read_at(
        &self,
        (namespace, moment): (NamespaceId, Deadline),
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let parsed = Parsed::of(text)?;
        let (query, catalog) = self.query(namespace, &parsed, parameters).await?;
        let graph = Moment::at(self.shards, namespace, moment);
        Box::pin(self.run((namespace, graph), &query, &catalog)).await
    }

    /// Makes `changes` to the indexes of `namespace`, one after another.
    async fn index(
        &self,
        namespace: NamespaceId,
        changes: Vec<IndexChange>,
    ) -> Result<Answer, Unanswered> {
        let indexing = Indexing::new(self.shards, namespace);
        for change in &changes {
            indexing.change(change).await?;
        }
        let _newer = self.catalog(namespace).await?;
        Ok(Answer::default())
    }

    /// The answer of `namespace` to `parsed`, which changes nothing.
    async fn look(
        &self,
        namespace: NamespaceId,
        parsed: &Parsed,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let asked = (parsed, parameters);
        let known = self.known.get(namespace);
        let Ok(query) = Query::new(parsed, &known, parameters) else {
            // It may be right by what was declared since.
            let newer = self.catalog(namespace).await?;
            let query = Query::new(parsed, &newer, parameters)?;
            return self.now(namespace, asked, (query, newer)).await;
        };
        if query.unknown().is_empty() {
            return self.now(namespace, asked, (query, known)).await;
        }
        // It may be the field of a record or a name that nothing has, and
        // then the answer stands.
        let unknown = query.unknown().to_vec();
        let (answer, newer) = join(
            self.now(namespace, asked, (query, Arc::clone(&known))),
            self.catalog(namespace),
        )
        .await;
        let newer = newer?;
        let again = Query::new(parsed, &newer, parameters)?;
        if again.unknown() == unknown {
            answer
        } else {
            self.now(namespace, asked, (again, newer)).await
        }
    }

    /// The answer of `namespace`, as it is now, to `parsed` with `parameters`:
    /// it is `query` by the names in `catalog`. None if whatever it met was
    /// newer each time.
    async fn now(
        &self,
        namespace: NamespaceId,
        (parsed, parameters): (&Parsed, &BTreeMap<String, Value>),
        (mut query, mut catalog): (Query, Arc<Catalog>),
    ) -> Result<Answer, Unanswered> {
        let now = || (namespace, Moment::now(self.shards, namespace));
        for _ in 0..TRIES {
            let answered = self.run(now(), &query, &catalog).await;
            // What a statement in SQL means is for the tables to say, and it
            // met something of newer ones.
            let newest = self.known.get(namespace);
            if parsed.text().is_sql() && newest.mark() > catalog.mark() {
                query = Query::new(parsed, &newest, parameters)?;
                catalog = newest;
            } else if !matches!(
                answered,
                Err(Unanswered::Broken(Broken::Unread(Error::Unsettled(_))))
            ) {
                return answered;
            }
        }
        Err(Broken::Unread(Contended).into())
    }

    /// `parsed` by the names of `namespace`, and the names.
    async fn query(
        &self,
        namespace: NamespaceId,
        parsed: &Parsed,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<(Query, Arc<Catalog>), Unanswered> {
        let mut catalog = self.known.get(namespace);
        let mut query = Query::new(parsed, &catalog, parameters);
        // One that is refused may be right by what was declared since.
        if query
            .as_ref()
            .map_or(true, |query| !query.unknown().is_empty())
        {
            catalog = self.catalog(namespace).await?;
            query = Query::new(parsed, &catalog, parameters);
        }
        Ok((query?, catalog))
    }

    /// The answer of `graph`, that of `namespace`, to `query`, by the names in
    /// `catalog` or a newer one.
    async fn run(
        &self,
        (namespace, graph): (NamespaceId, Moment<'_, S>),
        query: &Query,
        catalog: &Catalog,
    ) -> Result<Answer, Unanswered> {
        let mut found = Box::pin(query.spread(&graph)).await?;
        self.heed(namespace, found.mark(), catalog).await;
        match Box::pin(found.answer(catalog)).await? {
            Answered::Named(answer) => Ok(answer),
            Answered::Numbered(_) => {
                let newer = self.catalog(namespace).await?;
                match Box::pin(found.answer(&newer)).await? {
                    Answered::Named(answer) | Answered::Numbered(answer) => Ok(answer),
                }
            }
        }
    }

    /// The answers of `namespace` to `asked`, which may change its graph,
    /// one after another.
    async fn edit(
        &self,
        namespace: NamespaceId,
        asked: &[Asked<'_>],
    ) -> Result<Vec<Answer>, Unanswered> {
        let (mut edits, mut catalog) = self.edits(namespace, asked).await?;
        // A committee's members take no node's word for what a query read.
        let mut is_sent = self.shards.assurance(namespace) == Some(Assurance::Cft);
        let mut tries = Tries::default();
        loop {
            let elsewhere = if is_sent {
                Box::pin(self.send(namespace, (asked, &edits), &tries)).await?
            } else {
                None
            };
            let done = if let Some(done) = elsewhere {
                done
            } else {
                is_sent = false;
                Box::pin(self.carry_out(namespace, (&edits, &catalog), &tries)).await?
            };
            let unmade = match done {
                Ok(answers) => return Ok(answers),
                Err(unmade) => unmade,
            };
            if unmade == Unmade::Outdated {
                let newer = self.catalog(namespace).await?;
                (edits, catalog) = (self::edits(asked, &newer)?, newer);
            }
            tries.again(self.shards, unmade).await?;
        }
    }

    /// `asked` by the names of `namespace`, and the names. It learns those
    /// that they write.
    async fn edits(
        &self,
        namespace: NamespaceId,
        asked: &[Asked<'_>],
    ) -> Result<(Vec<Edit>, Arc<Catalog>), Unanswered> {
        let mut catalog = self.known.get(namespace);
        let mut edits = edits(asked, &catalog);
        // One that is refused may be right by what was declared since.
        let is_behind = edits.as_ref().map_or(true, |edits| has_unknown(edits));
        // Names are learned only once the newest catalog lacks them: SQL
        // means a label that is there already, whatever its case.
        if is_behind {
            catalog = self.catalog(namespace).await?;
            edits = self::edits(asked, &catalog);
        }
        if let Some(names) = edits.as_ref().err().and_then(unlearned) {
            catalog = Arc::new(Catalogs::new(self.shards).learn(namespace, names).await?);
            self.known.keep(namespace, &catalog);
            edits = self::edits(asked, &catalog);
        }
        Ok((edits?, catalog))
    }

    /// Has a leader's node run `asked`, which are `edits`, and make their
    /// changes: their answers, or why the changes were not made. `None` when
    /// they are to run here instead, as nothing was changed.
    async fn send(
        &self,
        namespace: NamespaceId,
        (asked, edits): (&[Asked<'_>], &[Edit]),
        tries: &Tries,
    ) -> Result<Option<Done>, Unanswered> {
        let home = edits.iter().find_map(Edit::heading);
        let home = home.map(GlobalVertexId::vgp);
        let errand = Errand::new(self.shards, namespace, home, tries);
        let Ok(encoded) = sent::encode(&errand, asked) else {
            return Ok(None);
        };
        let report = match errand.send(self.shards, encoded).await {
            // What does not decode may be of any run.
            Returned::Ran(report) => Report::decode(&report).unwrap_or(Report::Unknown),
            Returned::Declined => Report::Declined,
            Returned::Nothing => Report::Unknown,
        };
        match report {
            Report::Done(answers) if answers.len() == edits.len() => Ok(Some(Ok(answers))),
            Report::Outrun => Ok(Some(Err(Unmade::Outrun(Contended)))),
            Report::Declined => Ok(None),
            Report::Done(_) | Report::Unknown => match errand.settle(self.shards).await {
                Some(Fate::Unmade) => Ok(None),
                Some(Fate::Made) if edits.iter().any(Edit::returns) => Err(Unanswered::Unheard),
                Some(Fate::Made) => Ok(Some(Ok(vec![Answer::default(); edits.len()]))),
                None => Err(Broken::Unread(Uncertain).into()),
            },
        }
    }

    /// Runs `queries`, which a client elsewhere sent as their bytes, once,
    /// and makes their changes: what is to be told of them, as bytes. It is
    /// for a node to run near the shards that it leads.
    ///
    /// Once it is begun, it is to come to its end: nobody waits for the
    /// shards it changes meanwhile.
    pub async fn run_sent(&self, queries: &[u8]) -> Vec<u8> {
        let report = self.report(queries).await.unwrap_or(Report::Declined);
        // What is too large to tell may be asked for.
        report
            .encode()
            .unwrap_or_else(|_| Report::Unknown.encode().unwrap_or_default())
    }

    /// What becomes of `queries`; `None` when they cannot run here.
    async fn report(&self, queries: &[u8]) -> Option<Report> {
        let (errand, texts) = sent::decode(queries).ok()?;
        let asked = texts
            .iter()
            .map(|(text, parameters)| Ok((Parsed::of(text.clone())?, parameters)));
        let asked: Vec<_> = asked.collect::<Result<_, Unfit>>().ok()?;
        let namespace = errand.namespace();
        let basis = Basis::now(self.shards, namespace);
        let found = async {
            if self.shards.assurance(namespace).is_none() {
                // Nobody here had to know it yet.
                let _shards = self.shards.refresh().await;
            }
            let (edits, catalog) = self.edits(namespace, &asked).await?;
            self.found(&basis, (&edits, &catalog)).await
        };
        // Whoever sent them does not wait for longer.
        let late = self.shards.pause(PATIENCE);
        let Either::Left((found, _)) = select(pin!(found), pin!(late)).await else {
            return None;
        };
        let unmade = match found.ok()? {
            Ok((answers, changes)) => match basis.commit_as(&changes, &errand).await {
                Ok(placed) => return Some(Report::Done(self::placed(answers, &placed))),
                Err(unmade) => unmade,
            },
            Err(unmade) => unmade,
        };
        match unmade {
            Unmade::Outrun(error) => {
                if matches!(error, Error::Misrouted(_)) {
                    // Keys moved, as this node may be the last to hear.
                    let _shards = self.shards.refresh().await;
                }
                Some(Report::Outrun)
            }
            Unmade::Outdated => {
                let _newer = self.catalog(namespace).await.ok()?;
                Some(Report::Outrun)
            }
            Unmade::Failed(Uncertain) => Some(Report::Unknown),
            // It is to come to the same where it was asked.
            Unmade::Taken | Unmade::Failed(_) => None,
        }
    }

    /// Runs `edits` over `namespace` as it is now and makes their changes:
    /// their answers by the names in `catalog` or a newer one, or why the
    /// changes were not made.
    async fn carry_out(
        &self,
        namespace: NamespaceId,
        edits: (&[Edit], &Arc<Catalog>),
        tries: &Tries,
    ) -> Result<Done, Unanswered> {
        let basis = Basis::now(self.shards, namespace);
        let (answers, changes) = match self.found(&basis, edits).await? {
            Ok(found) => found,
            Err(unmade) => return Ok(Err(unmade)),
        };
        let placed = basis.commit(&changes, tries).await;
        Ok(placed.map(|placed| self::placed(answers, &placed)))
    }

    /// Runs `edits` over `basis`: their answers by the names in `catalog` or
    /// a newer one, but for the ids of new vertices, and what they change,
    /// which is not changed yet.
    async fn found(
        &self,
        basis: &Basis<'_, S>,
        (edits, catalog): (&[Edit], &Arc<Catalog>),
    ) -> Result<Result<(Vec<Unplaced>, Changes), Unmade>, Unanswered> {
        let mut catalog = Arc::clone(catalog);
        let mut draft = Draft::of(basis, &catalog);
        let mut changes = Changes::default();
        let mut answers = Vec::new();
        for edit in edits {
            let mut edited = match Box::pin(edit.run(draft)).await {
                Ok(edited) => edited,
                Err(Broken::Unread(error)) => return Ok(Err(error.into())),
                Err(broken @ Broken::Fault(Fault::Breach(_))) => {
                    return self.breached(basis.namespace(), broken, &catalog).await;
                }
                Err(broken) => return Err(broken.into()),
            };
            // It is answered before anything changes, so that nothing can go
            // wrong with that any more once it has.
            self.heed(basis.namespace(), edited.mark(), &catalog).await;
            let mut answered = edited.answer(&catalog).await?;
            if matches!(answered, Answered::Numbered(_)) {
                catalog = self.catalog(basis.namespace()).await?;
                answered = edited.answer(&catalog).await?;
            }
            let (Answered::Named(answer) | Answered::Numbered(answer)) = answered;
            answers.push(answer);
            changes = edited.changes().map_err(Broken::from)?;
            draft = edited.into_draft();
        }
        Ok(Ok((answers, changes)))
    }

    /// What becomes of edits by `catalog` that `broken` says do not keep to a
    /// table: they run again when it may be one that is there no more.
    async fn breached<T>(
        &self,
        namespace: NamespaceId,
        broken: Broken,
        catalog: &Catalog,
    ) -> Result<Result<T, Unmade>, Unanswered> {
        let newer = self.catalog(namespace).await?;
        if *newer == *catalog {
            Err(Unanswered::from(broken).told(catalog))
        } else {
            Ok(Err(Unmade::Outdated))
        }
    }

    /// Has the next queries of `namespace` go by its newest indexes, when one
    /// by `catalog` met the `mark` of a newer one.
    async fn heed(&self, namespace: NamespaceId, mark: Option<Mark>, catalog: &Catalog) {
        if mark > Some(catalog.mark()) {
            // This one is as right without them.
            let _newer = self.catalog(namespace).await;
        }
    }

    /// The catalog of `namespace` as it is now.
    async fn catalog(&self, namespace: NamespaceId) -> Result<Arc<Catalog>, catalogs::Error> {
        let catalog = Arc::new(Catalogs::new(self.shards).read(namespace).await?);
        self.known.keep(namespace, &catalog);
        Ok(catalog)
    }
}

/// What edits that ran once came to: their answers, or why nothing is
/// changed.
type Done = Result<Vec<Answer>, Unmade>;

/// `answers` with the new vertices where they are `placed`.
fn placed(
    answers: Vec<Unplaced>,
    placed: &BTreeMap<GlobalVertexId, GlobalVertexId>,
) -> Vec<Answer> {
    let answers = answers.into_iter();
    answers.map(|answer| answer.placed(placed)).collect()
}

/// Each of `asked` by the names in `catalog`; [`Refused::Unlearned`] says
/// every name that one of them writes and the catalog lacks.
fn edits(asked: &[Asked<'_>], catalog: &Catalog) -> Result<Vec<Edit>, Unfit> {
    let mut edits = Vec::new();
    let mut unlearned = Vec::new();
    for (parsed, parameters) in asked {
        match Edit::new(parsed, catalog, parameters) {
            Ok(edit) => edits.push(edit),
            Err(Unfit::Refused(Refused::Unlearned(names))) => {
                let names = names.into_iter().filter(|name| !unlearned.contains(name));
                let names: Vec<_> = names.collect();
                unlearned.extend(names);
            }
            Err(unfit) => return Err(unfit),
        }
    }
    if unlearned.is_empty() {
        Ok(edits)
    } else {
        Err(Refused::Unlearned(unlearned).into())
    }
}

/// The names that `unfit` says are to be learned.
const fn unlearned(unfit: &Unfit) -> Option<&Vec<Named>> {
    if let Unfit::Refused(Refused::Unlearned(names)) = unfit {
        Some(names)
    } else {
        None
    }
}

/// Whether one of `edits` looks for a name that its catalog lacks.
fn has_unknown(edits: &[Edit]) -> bool {
    edits.iter().any(|edit| !edit.unknown().is_empty())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_gql::{Catalog, Named};
    use oleaph_shard::NamespaceId;

    use super::Known;

    #[test]
    fn a_catalog_is_known_once_it_was_read() {
        let known = Known::default();
        assert_eq!(*known.get(NamespaceId::DEFAULT), Catalog::default());
        let label = Named::NodeLabel("Person".parse().unwrap());
        let read = Arc::new(Catalog::default().learn(&[label]).unwrap());
        known.keep(NamespaceId::DEFAULT, &read);
        assert_eq!(known.get(NamespaceId::DEFAULT), read);
    }
}
