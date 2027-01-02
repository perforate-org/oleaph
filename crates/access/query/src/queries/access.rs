//! The spaces on some shards, for whoever asks.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{OptionFuture, join, try_join};
use leaph_gql::type_check::Type;
use oleaph_client::Error::{self, Contended};
use oleaph_client::{Basis, Shards, Snapshot, Unmade};
use oleaph_gql::{
    Answer, Answered, Bulletin, Catalog, Edit, Explained, Fault, Found, Graph, Heeded, Lending,
    Lent, Mark, Named, Notice, Parsed, Parted, Query, Refused, Room, Sequence, Shape, SubGraph,
    SystemQuery, Text, Unfit, Value, Viewed, lending, tell,
};
use oleaph_grants::Grants;
use oleaph_logs::RequestId;
use oleaph_meta::Assurance;
use oleaph_shard::SpaceId;
use oleaph_storage::{Deadline, Delivery, group};
use oleaph_system::Told;

use super::TRIES;
use super::sight::{Sight, When};
use crate::asker::{Asker, Asking};
use crate::catalogs::{self, Catalogs};
use crate::grants::{Ungranted, standing};
use crate::numbers::Numbering;
use crate::queries::hand::Hand;
use crate::queries::known::{Counted, Known};
use crate::queries::labels::Labels;
use crate::sent::{self, Asked, Task};
use crate::site::Live;
use crate::unanswered::{Broken, Denial, Unanswered};

/// Who tells those who listen to a space what its transactions have them told.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "one operator keeps a space, or several do"
)]
pub enum Voice {
    /// Whoever asked, of what is in the [answer](Answer::notices), once it is
    /// done.
    Asker,
    /// The committee that keeps the space: it tells a [`Bulletin`] as it makes
    /// the changes that it is of.
    Committee,
}

/// The spaces on some shards, what is known of them, and who asks.
#[derive(Debug)]
pub(crate) struct Access<'shards, S> {
    shards: &'shards S,
    known: Arc<Known>,
    asking: Asking,
    /// The process that others are told of something as.
    process: u32,
    /// The number of the request that asks, if it has one.
    request: Option<RequestId>,
    /// What each query and transaction takes as much memory as.
    room: Room,
}

impl<'shards, S: Shards> Access<'shards, S> {
    /// That of one whom the spaces are open to.
    pub(super) fn new(shards: &'shards S, known: Arc<Known>) -> Self {
        Self {
            shards,
            known,
            asking: Asking::new(Asker::Trusted(Heeded::Nobody)),
            process: 0,
            request: None,
            room: Room::default(),
        }
    }

    /// The labels of `space` now that whoever asks may see something of.
    pub(super) async fn labels(&self, space: SpaceId) -> Result<Labels, Unanswered> {
        let grants = self.settled(space).await?;
        let catalog = self.catalog(space).await?;
        Ok(Labels::of(&catalog, self.asking.sees(&grants).as_deref()))
    }

    /// The same, for whoever is `asking`.
    pub(super) fn of(&self, asking: Asking) -> Self {
        Self {
            shards: self.shards,
            known: Arc::clone(&self.known),
            asking,
            process: self.process,
            request: self.request,
            room: self.room.clone(),
        }
    }

    /// The same, asked by the request with the number `request`.
    pub(super) fn numbered(self, request: Option<RequestId>) -> Self {
        Self { request, ..self }
    }

    /// The same, each of whose queries and transactions takes its memory of what
    /// `room` does.
    pub(super) fn in_room(self, room: Room) -> Self {
        Self { room, ..self }
    }

    /// The memory for one query or transaction.
    pub(super) fn room(&self) -> Room {
        self.room.another()
    }

    /// What `text` says, which takes its memory apart from what comes of it.
    ///
    /// # Errors
    ///
    /// [`Unfit`].
    pub(super) fn parsed(&self, text: &Text) -> Result<Parsed, Unfit> {
        Parsed::in_room(text, &self.room())
    }

    /// The same, asked of the part of the graph that is in `part` alone.
    pub(super) fn within(&self, part: Option<&SubGraph>) -> Self {
        self.of(self.asking.within(part))
    }

    /// The same, for whoever sees to it that others are told of what they are
    /// to hear as by `process`, if the space is open to them.
    pub(super) fn heeded(self, process: u32) -> Self {
        if self.is_trusted() {
            let heeded = Asking::new(Asker::Trusted(Heeded::Whoever));
            Self {
                process,
                ..self.of(heeded.within(self.asking.part()))
            }
        } else {
            self
        }
    }

    /// The same, for as long as the shards.
    pub(super) fn again(&self) -> Self {
        self.of(self.asking.clone())
    }

    /// Where the spaces are.
    pub(super) const fn shards(&self) -> &'shards S {
        self.shards
    }

    /// Counts the query `text` of `space`, which is asked from now on, with the
    /// values of `parameters`.
    pub(crate) fn begin(
        &self,
        space: SpaceId,
        (text, parameters): (&Text, &BTreeMap<String, Value>),
    ) -> Counted {
        self.known.begin(space, (text, parameters)).of(self.request)
    }

    /// What they do to `space` by `grants`, by the names known of it.
    pub(super) fn hand(&self, space: SpaceId, grants: &Arc<Grants>) -> Hand {
        Hand::new(&self.asking, grants, self.latest(space))
    }

    /// `task` and the queries `asked` that it is for, for a node that does as
    /// this one would.
    pub(super) fn encode(&self, task: &Task, asked: &[Asked<'_>]) -> io::Result<Vec<u8>> {
        sent::encode(task, (&self.asking, self.known.counting_at()), asked)
    }

    /// What they see by `grants`, and by what names, those in `catalog`.
    pub(super) fn sight<'g>(&self, grants: &'g Grants, catalog: Arc<Catalog>) -> Sight<'g> {
        Sight::of(&self.asking, grants, catalog)
    }

    /// Whether they may change something by `grants`.
    pub(super) fn may_write(&self, grants: &Grants) -> bool {
        let allowed = self.asking.may(grants);
        allowed.is_none_or(|allowed| allowed.may_write())
    }

    /// What tells what they ask from all else, if it is to be done once.
    pub(super) const fn delivery(&self) -> Option<Delivery> {
        self.asker().delivery()
    }

    /// Who asks.
    pub(super) const fn asker(&self) -> &Asker {
        self.asking.asker()
    }

    /// Whether that is one whom the space is open to.
    pub(crate) const fn is_trusted(&self) -> bool {
        matches!(self.asker(), Asker::Trusted(_))
    }

    /// Whether whoever asks may change tables, indexes and grants.
    pub(super) fn may_declare(&self) -> bool {
        self.is_trusted() && self.asking.part().is_none()
    }

    /// Nothing, unless one of `edits` tells others of something and nobody sees
    /// to that, or it is not for whoever asks.
    pub(crate) fn allow(&self, edits: &[Edit]) -> Result<(), Unanswered> {
        if edits.iter().any(Edit::notifies) {
            self.may_notify()?;
        }
        Ok(())
    }

    /// Who tells those who listen to `space` of something, as
    /// [`Queries::voice`] says.
    ///
    /// [`Queries::voice`]: super::Queries::voice
    pub(super) async fn voice(&self, space: SpaceId) -> Result<Voice, Unanswered> {
        self.may_notify()?;
        if self.shards.assurance(space).is_none() {
            // Nobody here had to know it yet.
            let _shards = self.shards.refresh().await;
        }
        Ok(self.voice_of(space))
    }

    /// The same of `space`, which something was read of before.
    fn voice_of(&self, space: SpaceId) -> Voice {
        match self.shards.assurance(space) {
            Some(Assurance::Bft) => Voice::Committee,
            _ => Voice::Asker,
        }
    }

    /// Has the committee of the space of `basis`, if one keeps it, tell
    /// `notices` once its changes are made.
    pub(super) fn have_told(
        &self,
        basis: &Basis<'shards, S>,
        notices: Vec<Notice>,
    ) -> Result<(), Error> {
        if self.voice_of(basis.space()) == Voice::Asker {
            return Ok(());
        }
        if let Some(bulletin) = Bulletin::new(self.process, notices) {
            basis.tell(&bulletin)?;
        }
        Ok(())
    }

    /// Nothing, if whoever asks may have others told of something.
    fn may_notify(&self) -> Result<(), Unanswered> {
        match self.asker() {
            Asker::Trusted(Heeded::Whoever) => Ok(()),
            Asker::Trusted(_) => Err(Broken::Unheard.into()),
            Asker::Caller(_) | Asker::Granted(_) | Asker::Signed(..) => Err(Denial::Telling.into()),
        }
    }

    /// What time it is, since the Unix epoch.
    pub(crate) fn now(&self) -> Duration {
        Duration::from_nanos(self.shards.now().nanos())
    }

    /// `space`, whose tables and indexes are changed as it goes on.
    pub(crate) fn live(&self, space: SpaceId) -> Live<'shards, S> {
        Live::new(self.shards, space, self.room())
    }

    /// The graph of `space` as it is now, for changes to be made to it.
    pub(crate) fn basis(&self, space: SpaceId) -> Basis<'shards, S> {
        Basis::now(self.shards, space)
    }

    /// The graph of `basis`, which gives new rows their numbers.
    pub(crate) fn numbering<'a>(
        &'a self,
        basis: &'a Basis<'shards, S>,
    ) -> Numbering<'a, 'shards, S> {
        self.known.numbering(self.shards, basis)
    }

    /// Whether nodes that run queries for others may still give numbers of `space`
    /// from before a sequence was set here.
    pub(super) fn is_apart(&self, space: SpaceId) -> bool {
        self.known.is_apart(space, self.shards.now())
    }

    /// Whether a node may run the query `text` of `space` as well as this one,
    /// which knows of nothing there that no other does, and of no reason why it
    /// would take too long.
    pub(super) fn is_for_another(&self, space: SpaceId, text: &Text) -> bool {
        !self.is_apart(space) && !self.known.is_lengthy(space, text, self.shards.now())
    }

    /// No node came to the end of `text` in time.
    pub(super) fn lasted(&self, space: SpaceId, text: &Text) {
        self.known.lasted(space, text, self.shards.now());
    }

    /// The names known of `space`.
    pub(super) fn latest(&self, space: SpaceId) -> Arc<Catalog> {
        self.known.get(space)
    }

    /// The catalog of `space` as it is now.
    pub(crate) async fn catalog(&self, space: SpaceId) -> Result<Arc<Catalog>, catalogs::Error> {
        let catalog = Arc::new(Catalogs::new(self.shards).read(space).await?);
        self.known.keep(space, &catalog);
        Ok(catalog)
    }

    /// The same once something in `space` goes by each of `names`.
    pub(super) async fn learn(
        &self,
        space: SpaceId,
        names: &[Named],
    ) -> Result<Arc<Catalog>, catalogs::Error> {
        let learned = Catalogs::new(self.shards).learn(space, names).await?;
        let catalog = Arc::new(learned);
        self.known.keep(space, &catalog);
        Ok(catalog)
    }

    /// Has the next queries of `space` go by its newest indexes, when one
    /// that knew them up to `known` met the `mark` of a newer one.
    pub(super) async fn heed(&self, space: SpaceId, mark: Option<Mark>, known: Mark) {
        if mark > Some(known) {
            // This one is as right without them.
            let _newer = self.catalog(space).await;
        }
    }

    /// What `parsed` takes and gives, as [`Queries::shape`] says.
    ///
    /// [`Queries::shape`]: super::Queries::shape
    pub(crate) async fn shape(&self, space: SpaceId, parsed: &Parsed) -> Result<Shape, Unanswered> {
        let grants = self.settled(space).await?;
        let shape = |catalog| parsed.shape(Sight::of(&self.asking, &grants, catalog).names());
        let known = shape(self.latest(space));
        // What was declared since may tell more. It is looked at once for
        // each statement: what is not declared is so for good, mostly.
        let is_whole = known.as_ref().is_ok_and(is_whole);
        if is_whole || (known.is_ok() && self.known.is_shaped(space, parsed.text())) {
            return Ok(known?);
        }
        let newest = self.catalog(space).await?;
        self.known.shaped(space, parsed.text());
        Ok(shape(newest)?)
    }

    /// How `parsed` with `parameters` is answered, as [`Queries::explain`]
    /// says.
    ///
    /// [`Queries::explain`]: super::Queries::explain
    pub(crate) async fn explain(
        &self,
        space: SpaceId,
        (parsed, parameters): (&Parsed, &BTreeMap<String, Value>),
    ) -> Result<Explained, Unanswered> {
        let parameters = &*parsed.timed(parameters, || self.now());
        let grants = self.settled(space).await?;
        // An index that was made since may be read.
        let sight = Sight::of(&self.asking, &grants, self.catalog(space).await?);
        let audience = Audience::new(sight.names(), (self.asker(), &grants));
        audience.explain(parsed, parameters)
    }

    /// The sequence that `names` name, as [`Queries::sequence`] says.
    ///
    /// [`Queries::sequence`]: super::Queries::sequence
    pub(crate) async fn sequence<N: AsRef<str> + Sync>(
        &self,
        space: SpaceId,
        names: &[N],
    ) -> Result<Option<Sequence>, Unanswered> {
        let grants = self.settled(space).await?;
        let find = |catalog| {
            let sight = Sight::of(&self.asking, &grants, catalog);
            sight.names().sequence_by(names)
        };
        if let Ok(found) = find(self.latest(space)) {
            return Ok(found);
        }
        let found = find(self.catalog(space).await?).map_err(Refused::NoSequence);
        Ok(found.map_err(Unfit::from)?)
    }

    /// The functions that `text` calls and the types that it names, as [`Queries::lent`]
    /// says.
    ///
    /// [`Queries::lent`]: super::Queries::lent
    pub(crate) async fn lent(&self, space: SpaceId, text: &Text) -> Result<Lent, Unanswered> {
        let grants = self.settled(space).await?;
        let lent = |catalog| {
            let sight = Sight::of(&self.asking, &grants, catalog);
            lending(text, sight.names())
        };
        if let Lending::Whole(lent) = lent(self.latest(space)).map_err(catalogs::Error::from)? {
            return Ok(lent);
        }
        let (Lending::Whole(lent) | Lending::Part(lent)) =
            lent(self.catalog(space).await?).map_err(catalogs::Error::from)?;
        Ok(lent)
    }

    /// What was `answered`, unless that is that the system is asked: then it
    /// tells what `space` declares now, as far as whoever asks sees it by
    /// `grants`, to one of whom `parameters` tell.
    pub(crate) async fn or_system(
        &self,
        (space, grants): (SpaceId, &Grants),
        answered: Result<Answer, Unanswered>,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let Err(Unanswered::Unfit(Unfit::System(query))) = answered else {
            return answered;
        };
        let others = self.is_trusted().then(|| self.granted_now(space));
        let others = OptionFuture::from(others);
        let (catalog, others) = join(self.catalog(space), others).await;
        let others = others.transpose()?;
        let grants = others.as_deref().unwrap_or(grants);
        self.told((grants, catalog?), &query, parameters).await
    }

    /// What the system answers to `query` with `parameters` of the tables in
    /// `catalog`, as far as whoever asks sees them by `grants`, of which one
    /// whom the space is open to is told.
    pub(crate) async fn told(
        &self,
        (grants, catalog): (&Grants, Arc<Catalog>),
        query: &SystemQuery,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let seen = self.sight(grants, catalog);
        let audience = Audience::new(seen.names(), (self.asker(), grants));
        audience.told(query, parameters).await
    }

    /// The answer of `graph`, that of `space`, to `query`, for whoever has
    /// `sight` of it. None if the query heeds tables which did not hold yet at the
    /// moment that the graph is of, or it may have failed for that.
    pub(super) async fn run<G: Parted<Error = Error>>(
        &self,
        (space, graph): (SpaceId, &G),
        query: &Query,
        sight: &Sight<'_>,
    ) -> Result<Option<Answer>, Unanswered> {
        let answer = match sight {
            Sight::Whole(_) => {
                let answer = async {
                    let found = Box::pin(query.spread(graph)).await?;
                    let is_sure = query.is_sure(found.mark());
                    let answer = Box::pin(self.tell(space, found, sight)).await?;
                    Ok(is_sure.then_some(answer))
                };
                answer.await
            }
            Sight::Part(_, view) => {
                let graph = Viewed::new(view, graph);
                let answer = async {
                    let found = Box::pin(query.spread(&graph)).await?;
                    let is_sure = query.is_sure(found.mark());
                    let answer = Box::pin(self.tell(space, found, sight)).await?;
                    Ok(is_sure.then_some(answer))
                };
                let answer = answer.await;
                graph.sure()?;
                answer
            }
        };
        match answer {
            Err(Unanswered::Broken(Broken::Fault(fault)))
                if query.heeds() && !matches!(fault, Fault::Crowded) =>
            {
                Ok(None)
            }
            answer => answer,
        }
    }

    /// What was `found` in `space` as an answer to whoever has `sight` of
    /// it, by the names there are.
    pub(super) async fn tell<G: Graph<Error = Error>>(
        &self,
        space: SpaceId,
        mut found: Found<'_, '_, G>,
        sight: &Sight<'_>,
    ) -> Result<Answer, Unanswered> {
        self.heed(space, found.mark(), sight.names().mark()).await;
        match Box::pin(found.answer(sight.names())).await? {
            Answered::Named(answer) => Ok(answer),
            Answered::Numbered(_) => {
                let newer = sight.by(self.catalog(space).await?);
                match Box::pin(found.answer(newer.names())).await? {
                    Answered::Named(answer) | Answered::Numbered(answer) => Ok(answer),
                }
            }
        }
    }

    /// Who might do what in `space` when that was read last.
    pub(super) fn last_granted(&self, space: SpaceId) -> Arc<Grants> {
        self.known.granted(space)
    }

    /// Who may do what in `space` now, if that is anything to whoever asks.
    pub(super) async fn settled(&self, space: SpaceId) -> Result<Arc<Grants>, Ungranted> {
        if self.is_trusted() {
            return Ok(Arc::default());
        }
        self.granted_now(space).await
    }

    /// Who may do what in `space` now.
    pub(super) async fn granted_now(&self, space: SpaceId) -> Result<Arc<Grants>, Ungranted> {
        for _ in 0..TRIES {
            match self.granted(space, self.shards.now()).await {
                Err(Ungranted::Client(Error::Unsettled(_))) => {}
                granted => return granted,
            }
        }
        Err(Contended.into())
    }

    /// Who sees what of `space` as it was at `moment`.
    ///
    /// Of the past they are told what they might see then and may still see:
    /// that is known where nothing changed about it since, and where it did,
    /// the past is not told (`specs/grants`).
    pub(super) async fn granted_when(
        &self,
        space: SpaceId,
        (when, moment): (When, Deadline),
    ) -> Result<Arc<Grants>, Ungranted> {
        match when {
            When::Now => self.granted(space, moment).await,
            When::Then(_) => {
                let then = self.granted_at(space, moment);
                let now = self.settled(space);
                let (then, now) = try_join(then, now).await?;
                if then == *now {
                    Ok(now)
                } else {
                    Err(Contended.into())
                }
            }
        }
    }

    /// Who may do what in the graph of `basis`. Changes to it are made only
    /// while that holds.
    pub(crate) async fn granted_in(
        &self,
        basis: &Basis<'shards, S>,
    ) -> Result<Result<Arc<Grants>, Unmade>, Unanswered> {
        let key = group::grants();
        let held = basis.value(&key).await;
        let held = match held.and_then(|held| basis.rely(&key).map(|()| held)) {
            Ok(held) => held,
            Err(error) => return Ok(Err(error.into())),
        };
        let grants = Grants::decode(held.as_deref()).map_err(Ungranted::from)?;
        let grants = Arc::new(grants);
        self.known.grant(basis.space(), &grants);
        Ok(Ok(grants))
    }

    /// Who saw what of `space` at `moment`, about now, which is what is
    /// known of it from then on.
    async fn granted(&self, space: SpaceId, moment: Deadline) -> Result<Arc<Grants>, Ungranted> {
        let grants = Arc::new(self.granted_at(space, moment).await?);
        self.known.grant(space, &grants);
        Ok(grants)
    }

    /// Who saw what of `space` at `moment`.
    async fn granted_at(&self, space: SpaceId, moment: Deadline) -> Result<Grants, Ungranted> {
        let snapshot = Snapshot::at(self.shards, space, moment);
        let held = snapshot.values([group::grants()]).await?;
        Ok(Grants::decode(
            held.into_iter().next().flatten().as_deref(),
        )?)
    }
}

/// Whom the system tells of the tables that there are.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Audience<'a> {
    /// The names that they know.
    catalog: &'a Catalog,
    asker: &'a Asker,
    /// Who may do what, of which they are told as well.
    grants: &'a Grants,
}

impl<'a> Audience<'a> {
    /// `asker`, who knows the names in `catalog` where `grants` hold.
    pub(crate) const fn new(
        catalog: &'a Catalog,
        (asker, grants): (&'a Asker, &'a Grants),
    ) -> Self {
        Self {
            catalog,
            asker,
            grants,
        }
    }

    /// What they are told, of whom `parameters` tell as well.
    fn hears(self, parameters: &BTreeMap<String, Value>) -> Told {
        let standing = standing(self.asker, self.grants);
        Told::new(self.catalog, parameters, &standing)
    }

    /// What the system answers to `query` with `parameters`.
    pub(crate) async fn told(
        self,
        query: &SystemQuery,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let told = Arc::new(self.hears(parameters));
        let answer = Box::pin(tell(query, told)).await;
        Ok(answer.map_err(oleaph_gql::Broken::anywhere)?)
    }

    /// `parameters`, and what the system tells beside for `parsed`.
    pub(crate) fn given<'p>(
        self,
        parsed: &Parsed,
        parameters: &'p BTreeMap<String, Value>,
    ) -> Result<Cow<'p, BTreeMap<String, Value>>, Unfit> {
        parsed.given(self.catalog, parameters, || self.hears(parameters))
    }

    /// How `parsed` with `parameters` is answered.
    pub(crate) fn explain(
        self,
        parsed: &Parsed,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Explained, Unanswered> {
        let given = self.given(parsed, parameters)?;
        Ok(Explained::of(parsed, self.catalog, &given)?)
    }

    /// Each of `asked` by the names that they know; [`Refused::Unlearned`] says
    /// every name that one of them writes and they do not.
    pub(crate) fn edits(self, asked: &[Asked<'_>]) -> Result<Vec<Edit>, Unfit> {
        let mut edits = Vec::new();
        let mut unlearned = Vec::new();
        for (parsed, parameters) in asked {
            let given = self.given(parsed, parameters)?;
            match Edit::new(parsed, self.catalog, &given) {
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
}

/// Whether every type in `shape` is known.
fn is_whole(shape: &Shape) -> bool {
    let columns = shape.columns.iter().map(|column| &column.value_type);
    let mut types = shape.parameters.values().chain(columns);
    types.all(|ty| *ty != Type::Unknown)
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
