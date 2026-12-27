//! Asking a namespace a query.

mod reads;
mod sight;

use std::collections::BTreeMap;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{Either, OptionFuture, join3, select, try_join};
use leaph_gql::type_check::Type;
use oleaph_client::Error::{self, Contended, Uncertain};
use oleaph_client::{Basis, Errand, Fate, Moment, Returned, Shards, Snapshot, Tries, Unmade};
use oleaph_crypto::Principal;
use oleaph_gql::{
    Answer, Answered, Catalog, Changes, Defining, Draft, Edit, Edited, Fault, Found, Graph,
    IndexChange, Mark, Named, Pace, Parsed, Query, Refused, Sequence, Shape, Statement,
    SystemQuery, Text, Unfit, Unplaced, Value, Viewed, numbered, tell,
};
use oleaph_grants::Grants;
use oleaph_graph::GlobalVertexId;
use oleaph_meta::Assurance;
use oleaph_shard::NamespaceId;
use oleaph_storage::{Deadline, group};
use oleaph_system::Told;

pub use self::reads::Reads;
use self::sight::{Reader, Sight, When};
use crate::catalogs::{self, Catalogs};
use crate::grants::{self, Ungranted};
use crate::indexing::Indexing;
use crate::known::Known;
use crate::numbers::Numbering;
use crate::sent::{self, Asked, Report};
use crate::site::{Live, Own, Within};
use crate::tabling::Tabling;
use crate::unanswered::{Broken, Unanswered};

/// How often a query is begun, at a new moment each time, when a shard no
/// longer knows the last one or something changed that the query went by.
const TRIES: usize = 5;

/// How long a node runs queries that were sent to it, before it changes
/// anything: the rest of what a client waits for an answer, three seconds,
/// is for that. Queries that take longer run where they were asked.
const PATIENCE: Duration = Duration::from_secs(2);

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
        Self::knowing(shards, Arc::new(Known::nothing()))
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
    /// One that grants or revokes answers nothing, once it is done: whoever
    /// [reads as themselves](Self::read_as) from then on sees by it.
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
                let made = Box::pin(self.define(namespace, &defining)).await;
                // One that was not made may have left its marks as well.
                let newer = self.catalog(namespace).await;
                made?;
                let _newer = newer?;
                return Ok(Answer::default());
            }
            Err(Unfit::Granting(granting)) => {
                Box::pin(grants::grant(self.shards, namespace, &granting)).await?;
                return Ok(Answer::default());
            }
            parsed => parsed?,
        };
        let parameters = &*parsed.timed(parameters, || self.now());
        if parsed.is_edit() {
            let mut answers = Box::pin(self.edit(namespace, &[(parsed, parameters)])).await?;
            Ok(answers.pop().unwrap_or_default())
        } else {
            Box::pin(self.look(
                namespace,
                (&parsed, parameters),
                (Reader::Trusted, When::Now),
            ))
            .await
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
        let (mut parsed, mut given) = (Vec::new(), Vec::new());
        let now = self.now();
        for (text, parameters) in queries {
            let one = Parsed::of(text.clone())?;
            given.push(one.timed(parameters, || now));
            parsed.push(one);
        }
        let asked = parsed.into_iter().zip(given.iter().map(|all| &**all));
        let asked: Vec<_> = asked.collect();
        Box::pin(self.edit(namespace, &asked)).await
    }

    /// What time it is, since the Unix epoch.
    pub(crate) fn now(&self) -> Duration {
        Duration::from_nanos(self.shards.now().nanos())
    }

    /// The same, for as long as the shards.
    pub(crate) fn again(&self) -> Self {
        Self::knowing(self.shards, Arc::clone(&self.known))
    }

    /// `namespace`, whose tables and indexes are changed as it goes on.
    pub(crate) const fn live(&self, namespace: NamespaceId) -> Live<'shards, S> {
        Live::new(self.shards, namespace)
    }

    /// The graph of `namespace` as it is now, for changes to be made to it.
    pub(crate) fn basis(&self, namespace: NamespaceId) -> Basis<'shards, S> {
        Basis::now(self.shards, namespace)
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
        let parameters = &*parsed.timed(parameters, || self.now());
        Box::pin(self.look(
            namespace,
            (&parsed, parameters),
            (Reader::Trusted, When::Now),
        ))
        .await
    }

    /// As [`Self::read`], for `caller`, who signed that they ask, or `None`,
    /// who did not: what they were not granted to see is not there, as they
    /// are told. Where nobody ever granted anything, they see all of it.
    ///
    /// They see by what was granted at the moment that they read the graph
    /// of (`specs/grants`), whatever changes meanwhile.
    ///
    /// # Errors
    ///
    /// As [`Self::read`].
    pub async fn read_as(
        &self,
        namespace: NamespaceId,
        caller: Option<&Principal>,
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let parsed = Parsed::of(text)?;
        let parameters = &*parsed.timed(parameters, || self.now());
        let caller = Reader::Caller(caller);
        Box::pin(self.look(namespace, (&parsed, parameters), (caller, When::Now))).await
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
        let parameters = &*parsed.timed(parameters, || Duration::from_nanos(moment.nanos()));
        let reader = (Reader::Trusted, When::Then(moment));
        Box::pin(self.look(namespace, (&parsed, parameters), reader)).await
    }

    /// What `parsed`, in SQL, takes and gives, by what `namespace` declares
    /// now, as far as that says: a type of which it says nothing is unknown.
    ///
    /// # Errors
    ///
    /// As [`Self::gql`], for one that means nothing over the tables there
    /// are.
    pub async fn shape(
        &self,
        namespace: NamespaceId,
        parsed: &Parsed,
    ) -> Result<Shape, Unanswered> {
        self.shape_for(namespace, parsed, Reader::Trusted).await
    }

    /// The sequence that `names` name, as [`Catalog::sequence_by`].
    ///
    /// # Errors
    ///
    /// As [`Self::gql`], and when there is none.
    pub async fn sequence<N: AsRef<str> + Sync>(
        &self,
        namespace: NamespaceId,
        names: &[N],
    ) -> Result<Option<Sequence>, Unanswered> {
        let known = self.known.get(namespace).sequence_by(names);
        if let Ok(found) = known {
            return Ok(found);
        }
        let newest = self.catalog(namespace).await?;
        let found = newest.sequence_by(names).map_err(Refused::NoSequence);
        Ok(found.map_err(Unfit::from)?)
    }

    /// The same, as far as `reader` sees what is declared.
    async fn shape_for(
        &self,
        namespace: NamespaceId,
        parsed: &Parsed,
        reader: Reader<'_>,
    ) -> Result<Shape, Unanswered> {
        let grants = self.settled(namespace, reader).await?;
        let shape = |catalog| parsed.shape(reader.sight(&grants, catalog).names());
        let known = shape(self.known.get(namespace));
        // What was declared since may tell more. It is looked at once for
        // each statement: what is not declared is so for good, mostly.
        let is_whole = known.as_ref().is_ok_and(is_whole);
        if is_whole || (known.is_ok() && self.known.is_shaped(namespace, parsed.text())) {
            return Ok(known?);
        }
        let newest = self.catalog(namespace).await?;
        self.known.shaped(namespace, parsed.text());
        Ok(shape(newest)?)
    }

    /// What was `answered`, unless that is that the system is asked: then it
    /// tells what `namespace` declares now, to one of whom `parameters` tell.
    pub(crate) async fn or_system(
        &self,
        namespace: NamespaceId,
        answered: Result<Answer, Unanswered>,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let Err(Unanswered::Unfit(Unfit::System(query))) = answered else {
            return answered;
        };
        let catalog = self.catalog(namespace).await?;
        told(&catalog, &query, parameters).await
    }

    /// Makes the changes that `defining` says to the tables of `namespace`: one
    /// step by step, while everyone reads and writes on, or all at one moment.
    async fn define(&self, namespace: NamespaceId, defining: &Defining) -> Result<(), Unanswered> {
        let mut tabling = Tabling::new(self.live(namespace));
        let definition = tabling.definition(defining).await?;
        if definition.pace() == Pace::Staged {
            return Box::pin(tabling.change(&definition)).await;
        }
        let mut tries = Tries::default();
        loop {
            match Box::pin(self.define_at_once(namespace, defining)).await {
                Err(Unanswered::Broken(Broken::Unread(Contended))) => {
                    tries.again(self.shards, Unmade::Outrun(Contended)).await?;
                }
                made => return made,
            }
        }
    }

    /// Makes all changes that `defining` says to the tables of `namespace` at
    /// one moment, unless something else is there by now.
    async fn define_at_once(
        &self,
        namespace: NamespaceId,
        defining: &Defining,
    ) -> Result<(), Unanswered> {
        let basis = self.basis(namespace);
        let own = Own::of(&basis).await?;
        let mut tabling = Tabling::new(Within::begun(self.numbering(&basis), own));
        let definition = tabling.definition(defining).await?;
        Box::pin(tabling.change(&definition)).await?;
        let within = tabling.into_site();
        let latest =
            Box::pin(within.commit((&basis, Tries::default()), self.live(namespace))).await?;
        self.known.keep(namespace, &latest);
        Ok(())
    }

    /// Makes `changes` to the indexes of `namespace`, one after another.
    async fn index(
        &self,
        namespace: NamespaceId,
        changes: Vec<IndexChange>,
    ) -> Result<Answer, Unanswered> {
        let mut indexing = Indexing::new(self.live(namespace));
        let mut made = Ok(());
        for change in &changes {
            if made.is_ok() {
                made = indexing.change(change).await;
            }
        }
        // One that was not made may have left its marks as well.
        let newer = self.catalog(namespace).await;
        made?;
        let _newer = newer?;
        Ok(Answer::default())
    }

    /// The answer of `namespace` to `parsed` with `parameters`, which changes
    /// nothing, for `reader`.
    ///
    /// It goes by what is known of the namespace, and looks meanwhile whether
    /// that still holds. When it does not, the query runs again by what does,
    /// as of a new moment unless it is of one that is given.
    async fn look(
        &self,
        namespace: NamespaceId,
        (parsed, parameters): (&Parsed, &BTreeMap<String, Value>),
        (reader, when): (Reader<'_>, When),
    ) -> Result<Answer, Unanswered> {
        let mut catalog = self.known.get(namespace);
        let mut grants = self.known.granted(namespace);
        let mut is_newest = false;
        for _ in 0..TRIES {
            let sight = reader.sight(&grants, Arc::clone(&catalog));
            let query = Query::new(parsed, sight.names(), parameters);
            // One that is refused may be right by what was declared since. A
            // name that is unknown may be the field of a record or one that
            // nothing has, and then the answer stands.
            let is_whole = |fit: &Query| fit.unknown().is_empty();
            let is_behind = !is_newest && !query.as_ref().is_ok_and(is_whole);
            let moment = when.moment(self.shards);
            let graph = || Moment::at(self.shards, namespace, moment);
            let answer = query.as_ref().ok().map(|query| {
                let answer = self.run((namespace, graph()), query, &sight);
                Box::pin(answer)
            });
            let granted = matches!(reader, Reader::Caller(_));
            let granted = granted.then(|| self.granted_when(namespace, (when, moment)));
            let newer = is_behind.then(|| self.catalog(namespace));
            let (answer, granted, newer) = join3(
                OptionFuture::from(answer),
                OptionFuture::from(granted),
                OptionFuture::from(newer),
            )
            .await;
            let mut is_outdated = false;
            if let Some(newer) = newer.transpose()? {
                is_newest = true;
                is_outdated = newer != catalog;
                catalog = newer;
            }
            match granted.transpose() {
                Ok(Some(granted)) => {
                    is_outdated |= granted != grants;
                    grants = granted;
                }
                Ok(None) => {}
                Err(Ungranted::Client(Error::Unsettled(_))) if when == When::Now => {
                    is_outdated = true;
                }
                Err(error) => return Err(error.into()),
            }
            // Nothing is told, not even why there is no answer, before it is
            // sure who sees what.
            if is_outdated {
                continue;
            }
            let Some(answer) = answer else {
                let seen = reader.sight(&grants, catalog);
                return match query {
                    Err(Unfit::System(query)) => told(seen.names(), &query, parameters).await,
                    Err(unfit) => Err(unfit.into()),
                    Ok(_) => break,
                };
            };
            let newest = self.newest(namespace, answer.as_ref().err()).await?;
            // What a statement in SQL means is for the tables to say, and it
            // met something of newer ones.
            let holds = |by_older: &Query| {
                let seen_now = reader.sight(&grants, Arc::clone(&newest));
                by_older.holds_by(seen_now.names())
            };
            let is_other = newest.mark() > catalog.mark()
                && (parsed.text().is_sql()
                    || answer.as_ref().is_err_and(is_unlaid)
                    || !query.as_ref().is_ok_and(holds));
            if is_other {
                catalog = newest;
            } else if when != When::Now || !answer.as_ref().is_err_and(is_unsettled) {
                return answer;
            }
        }
        Err(Broken::Unread(Contended).into())
    }

    /// The newest catalog of `namespace` that is known once a query failed
    /// with `error`, if it did: that says whether it is to be looked at.
    async fn newest(
        &self,
        namespace: NamespaceId,
        error: Option<&Unanswered>,
    ) -> Result<Arc<Catalog>, Unanswered> {
        if error.is_some_and(is_unlaid) {
            Ok(self.catalog(namespace).await?)
        } else {
            Ok(self.known.get(namespace))
        }
    }

    /// Who sees what of `namespace` as it was at `moment`.
    ///
    /// Of the past they are told what they might see then and may still see:
    /// that is known where nothing changed about it since, and where it did,
    /// the past is not told (`specs/grants`).
    async fn granted_when(
        &self,
        namespace: NamespaceId,
        (when, moment): (When, Deadline),
    ) -> Result<Arc<Grants>, Ungranted> {
        match when {
            When::Now => self.granted(namespace, moment).await,
            When::Then(_) => {
                let then = self.granted_at(namespace, moment);
                let now = self.settled(namespace, Reader::Caller(None));
                let (then, now) = try_join(then, now).await?;
                if then == *now {
                    Ok(now)
                } else {
                    Err(Contended.into())
                }
            }
        }
    }

    /// Who sees what of `namespace` now, if that is anything to `reader`.
    async fn settled(
        &self,
        namespace: NamespaceId,
        reader: Reader<'_>,
    ) -> Result<Arc<Grants>, Ungranted> {
        if matches!(reader, Reader::Trusted) {
            return Ok(Arc::default());
        }
        for _ in 0..TRIES {
            match self.granted(namespace, self.shards.now()).await {
                Err(Ungranted::Client(Error::Unsettled(_))) => {}
                granted => return granted,
            }
        }
        Err(Contended.into())
    }

    /// Who saw what of `namespace` at `moment`, about now, which is what is
    /// known of it from then on.
    async fn granted(
        &self,
        namespace: NamespaceId,
        moment: Deadline,
    ) -> Result<Arc<Grants>, Ungranted> {
        let grants = Arc::new(self.granted_at(namespace, moment).await?);
        self.known.grant(namespace, &grants);
        Ok(grants)
    }

    /// Who saw what of `namespace` at `moment`.
    async fn granted_at(
        &self,
        namespace: NamespaceId,
        moment: Deadline,
    ) -> Result<Grants, Ungranted> {
        let snapshot = Snapshot::at(self.shards, namespace, moment);
        let held = snapshot.values([group::grants()]).await?;
        Ok(Grants::decode(
            held.into_iter().next().flatten().as_deref(),
        )?)
    }

    /// The answer of `graph`, that of `namespace`, to `query`, for whoever has
    /// `sight` of it.
    async fn run(
        &self,
        (namespace, graph): (NamespaceId, Moment<'_, S>),
        query: &Query,
        sight: &Sight<'_>,
    ) -> Result<Answer, Unanswered> {
        match sight {
            Sight::Whole(_) => {
                let found = Box::pin(query.spread(&graph)).await?;
                Box::pin(self.tell(namespace, found, sight)).await
            }
            Sight::Part(_, view) => {
                let graph = Viewed::new(view, &graph);
                let found = Box::pin(query.spread(&graph)).await?;
                Box::pin(self.tell(namespace, found, sight)).await
            }
        }
    }

    /// What was `found` in `namespace` as an answer to whoever has `sight` of
    /// it, by the names there are.
    async fn tell<G: Graph<Error = Error>>(
        &self,
        namespace: NamespaceId,
        mut found: Found<'_, '_, G>,
        sight: &Sight<'_>,
    ) -> Result<Answer, Unanswered> {
        self.heed(namespace, found.mark(), sight.names()).await;
        match Box::pin(found.answer(sight.names())).await? {
            Answered::Named(answer) => Ok(answer),
            Answered::Numbered(_) => {
                let newer = sight.by(self.catalog(namespace).await?);
                match Box::pin(found.answer(newer.names())).await? {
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
    pub(crate) async fn edits(
        &self,
        namespace: NamespaceId,
        asked: &[Asked<'_>],
    ) -> Result<(Vec<Edit>, Arc<Catalog>), Unanswered> {
        let mut catalog = self.known.get(namespace);
        let mut edits = edits(asked, &catalog);
        // One that is refused may be right by what was declared since.
        let is_behind = edits
            .as_ref()
            .map_or_else(|unfit| !is_for_good(unfit), |edits| has_unknown(edits));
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
            Report::Alike => Ok(Some(Err(Unmade::Alike))),
            Report::Declined => Ok(None),
            Report::Done(_) | Report::Unknown => match errand.settle(self.shards).await {
                Some(Fate::Unmade) => Ok(None),
                Some(Fate::Made) if edits.iter().any(Edit::tells) => Err(Unanswered::Unheard),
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
            Unmade::Alike => Some(Report::Alike),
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
        basis: &Basis<'shards, S>,
        (edits, catalog): (&[Edit], &Arc<Catalog>),
    ) -> Result<Result<(Vec<Unplaced>, Changes), Unmade>, Unanswered> {
        let mut catalog = Arc::clone(catalog);
        let graph = self.numbering(basis);
        let mut draft = Draft::of(&graph, &catalog);
        let mut answers = Vec::new();
        for edit in edits {
            let step = self.step(basis.namespace(), (edit, draft), &mut catalog);
            let (answer, edited) = match Box::pin(step).await? {
                Ok(done) => done,
                Err(unmade) => return Ok(Err(unmade)),
            };
            answers.push(answer.recalling(graph.recalled()));
            draft = edited.into_draft();
        }
        let concluded = self.conclude(basis.namespace(), draft, &catalog).await?;
        Ok(concluded.map(|changes| (answers, changes)))
    }

    /// The graph of `basis`, which gives new rows their numbers.
    pub(crate) fn numbering<'a>(
        &'a self,
        basis: &'a Basis<'shards, S>,
    ) -> Numbering<'a, 'shards, S> {
        self.known.numbering(self.shards, basis)
    }

    /// Runs `edit` on `draft`, of the graph of `namespace`: its answer by the
    /// names in `catalog`, or in a newer one which that becomes, but for the
    /// ids of new vertices, and what the edits come to with it.
    pub(crate) async fn step<'q, 'run, 'basis>(
        &self,
        namespace: NamespaceId,
        (edit, draft): (&'q Edit, Draft<'run, Numbering<'basis, 'shards, S>>),
        catalog: &mut Arc<Catalog>,
    ) -> Result<Result<(Unplaced, Ran<'q, 'run, 'basis, 'shards, S>), Unmade>, Unanswered> {
        let mut edited = match Box::pin(edit.run(draft)).await {
            Ok(edited) => edited,
            Err(Broken::Unread(error)) => return Ok(Err(error.into())),
            Err(broken @ Broken::Fault(Fault::Breach(_) | Fault::Unlaid)) => {
                return self.breached(namespace, broken, catalog).await;
            }
            Err(broken) => return Err(broken.into()),
        };
        // It is answered before anything changes, so that nothing can go
        // wrong with that any more once it has.
        self.heed(namespace, edited.mark(), catalog).await;
        if !edit.holds_by(&self.known.get(namespace)) {
            return Ok(Err(Unmade::Outdated));
        }
        let mut answered = edited.answer(catalog).await?;
        if matches!(answered, Answered::Numbered(_)) {
            *catalog = self.catalog(namespace).await?;
            answered = edited.answer(catalog).await?;
        }
        let (Answered::Named(answer) | Answered::Numbered(answer)) = answered;
        Ok(Ok((answer, edited)))
    }

    /// What the edits of `draft`, which are over and went by `catalog`, change in
    /// the graph of `namespace`, or why they are to run again.
    pub(crate) async fn conclude(
        &self,
        namespace: NamespaceId,
        draft: Draft<'_, Numbering<'_, 'shards, S>>,
        catalog: &Catalog,
    ) -> Result<Result<Changes, Unmade>, Unanswered> {
        match Box::pin(draft.conclude()).await {
            Ok(changes) => Ok(Ok(changes)),
            Err(Broken::Unread(error)) => Ok(Err(error.into())),
            Err(broken @ Broken::Fault(Fault::Breach(_) | Fault::Unlaid)) => {
                self.breached(namespace, broken, catalog).await
            }
            Err(broken) => Err(broken.into()),
        }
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
    pub(crate) async fn catalog(
        &self,
        namespace: NamespaceId,
    ) -> Result<Arc<Catalog>, catalogs::Error> {
        let catalog = Arc::new(Catalogs::new(self.shards).read(namespace).await?);
        self.known.keep(namespace, &catalog);
        Ok(catalog)
    }
}

/// An edit that ran over a namespace.
type Ran<'q, 'run, 'basis, 'shards, S> = Edited<'q, 'run, Numbering<'basis, 'shards, S>>;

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
pub(crate) fn edits(asked: &[Asked<'_>], catalog: &Catalog) -> Result<Vec<Edit>, Unfit> {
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

/// Whether a shard no longer knew the moment that a query was of.
const fn is_unsettled(error: &Unanswered) -> bool {
    matches!(
        error,
        Unanswered::Broken(Broken::Unread(Error::Unsettled(_)))
    )
}

/// Whether `error` says that a catalog is too old to tell what some edges
/// or vertices have.
const fn is_unlaid(error: &Unanswered) -> bool {
    matches!(error, Unanswered::Broken(Broken::Fault(Fault::Unlaid)))
}

/// What the system answers to `query` with `parameters` of the tables in
/// `catalog`.
pub(crate) async fn told(
    catalog: &Catalog,
    query: &SystemQuery,
    parameters: &BTreeMap<String, Value>,
) -> Result<Answer, Unanswered> {
    let told = Arc::new(Told::new(catalog, parameters));
    let answer = Box::pin(tell(query, told)).await;
    Ok(answer.map_err(oleaph_gql::Broken::anywhere)?)
}

/// Whether no newer catalog makes a query right that is `unfit`: it asks the
/// system.
const fn is_for_good(unfit: &Unfit) -> bool {
    matches!(unfit, Unfit::System(_))
}

/// Whether every type in `shape` is known.
fn is_whole(shape: &Shape) -> bool {
    let columns = shape.columns.iter().map(|column| &column.value_type);
    let mut types = shape.parameters.values().chain(columns);
    types.all(|ty| *ty != Type::Unknown)
}

/// The names that `unfit` says are to be learned.
pub(crate) const fn unlearned(unfit: &Unfit) -> Option<&Vec<Named>> {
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
    use oleaph_gql::{Catalog, Parsed};

    use super::is_whole;

    #[test]
    fn a_shape_is_whole_when_each_type_is_known() {
        let shape = |text: &str| {
            let parsed = Parsed::sql(text).unwrap();
            parsed.shape(&Catalog::default()).unwrap()
        };
        assert!(is_whole(&shape("SELECT 1 AS one, 'a' AS a")));
        assert!(!is_whole(&shape("SELECT 1 AS one, $1 AS other")));
    }
}
