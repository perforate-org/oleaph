//! How a client carries out a query that changes the graph.
//!
//! The query runs over the graph as of one moment and changes nothing: it
//! says in the end what it would change. All that it read is noted, each
//! vertex list and each key among it, and the change commits in two phases
//! only if every shard still finds the same: as if the query had run at the
//! moment it commits (`specs/edges/edges.qnt`). Otherwise it runs again, at
//! a new moment.

mod errand;
mod noted;
mod places;
pub(super) mod placing;
mod tries;

use std::collections::BTreeMap;

use lara_graph::NodeLabel;
use leaph_gql::value::uuid::Uuid;
use oleaph_gql::{
    Beginning, Bulletin, Carrying, Catalog, Changes, Graph, Listing, Mark, Newcomers, Numbers,
    Page, Paged, RecordOf, Scored, Scoring, Sequence, Settled, Stretch, Unkept, Uuids,
};
use oleaph_graph::{Ask, EdgeIntents, GlobalVertexId, GraphRead, Refusal, Roster, Vgp};
use oleaph_shard::{Shard, SpaceId};
use oleaph_storage::group;
use oleaph_storage::{Abort, Lifetime, Settling, Span, Version};
use parking_lot::Mutex;

pub use self::errand::{Errand, Fate, Returned};
use self::noted::{Noted, Read};
use self::places::Placed;
use self::placing::draw;
pub use self::tries::{Tries, Unmade};
use super::{Snapshot, answer_to, misrouted, outrun};
use crate::across::{Across, Coordinator, Ending, Transacted, partition_start};
use crate::shards::{Error, Shards};

/// The graph of a space as of one moment, for a query to run over that
/// may change it.
///
/// It is good for one run: what the query comes to depends on all that was
/// read.
#[derive(Debug)]
pub struct Basis<'shards, S> {
    shards: &'shards S,
    space: SpaceId,
    graph: Snapshot<'shards, S>,
    noted: Mutex<Noted>,
    /// The vertices that have a number before they are added.
    placed: Mutex<Placed>,
    /// What the changes leave under keys that are no part of the graph.
    left: Mutex<Vec<Left>>,
    /// What whoever hears the space is told once the changes are made.
    told: Mutex<Option<Vec<u8>>>,
    /// The version of the catalog that nothing went by some name in, once that
    /// is what a query found.
    unnamed: Mutex<Option<u64>>,
    /// What else was read and is written, in the transaction that makes the
    /// changes.
    beside: Option<Across<'shards, S>>,
}

/// A key, and what it holds for how long.
type Left = (Vec<u8>, Vec<u8>, Lifetime);

impl<'shards, S: Shards> Basis<'shards, S> {
    /// The graph of `space` on `shards` as it is now.
    #[must_use]
    pub fn now(shards: &'shards S, space: SpaceId) -> Self {
        Self {
            shards,
            space,
            graph: Snapshot::now(shards, space),
            noted: Mutex::default(),
            placed: Mutex::default(),
            left: Mutex::default(),
            told: Mutex::default(),
            unnamed: Mutex::default(),
            beside: None,
        }
    }

    /// The space whose graph it is.
    #[must_use]
    pub const fn space(&self) -> SpaceId {
        self.space
    }

    /// What the space holds under `key`, which is no part of the graph.
    /// Whoever goes by it to the end says so with [`Self::rely`].
    ///
    /// # Errors
    ///
    /// [`Error`].
    pub async fn value(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        let mut values = self.values(vec![key.to_vec()]).await?;
        Ok(values.pop().flatten())
    }

    /// What the space holds under each of `keys`, in their order, as
    /// [`Self::value`] of each.
    ///
    /// # Errors
    ///
    /// [`Error`].
    pub async fn values(&self, keys: Vec<Vec<u8>>) -> Result<Vec<Option<Vec<u8>>>, Error> {
        self.graph.values(keys).await
    }

    /// The partitions of the graph beside which the space keeps something, as
    /// [`Snapshot::partitions`] finds them. Changes are made only while there
    /// are no others.
    ///
    /// # Errors
    ///
    /// [`Error`].
    pub async fn partitions(&self) -> Result<Vec<Vgp>, Error> {
        let peopled = self.graph.peopled().await?;
        self.noted.lock().bare(peopled.bare)?;
        Ok(peopled.partitions)
    }

    /// Has changes be made only while the space holds under `key` what it
    /// does.
    ///
    /// # Errors
    ///
    /// [`Error`].
    pub fn rely(&self, key: &[u8]) -> Result<(), Error> {
        self.noted.lock().key(key)
    }

    /// Has changes be made only while the names are those in `catalog`, as of the
    /// graph's moment on: a query found nothing where that lacks a name, which
    /// is no read of the graph.
    pub fn lack_names(&self, catalog: &Catalog) {
        let mut unnamed = self.unnamed.lock();
        let version = catalog.version();
        *unnamed = Some(unnamed.map_or(version, |before| before.min(version)));
    }

    /// Has the space hold `value` under `key`, which is no part of the
    /// graph, for `lifetime`, from when changes are made on, and with them:
    /// also when there are none, which then depend on what was read as others
    /// do.
    pub fn leave(&self, key: Vec<u8>, value: Vec<u8>, lifetime: Lifetime) {
        self.left.lock().push((key, value, lifetime));
    }

    /// Has whoever hears what the space is told hear `bulletin`, and nothing
    /// that it was to hear before, from when changes are made on, and with
    /// them: also when there are none, as with [`Self::leave`].
    ///
    /// # Errors
    ///
    /// [`Error::TooLarge`], when no message holds it.
    pub fn tell(&self, bulletin: &Bulletin) -> Result<(), Error> {
        let message = bulletin.encode().map_err(|_| Error::TooLarge)?;
        *self.told.lock() = Some(message);
        Ok(())
    }

    /// Has changes be made in the transaction `beside`, and only with all that
    /// it writes, while all that it read stands: also when there are none, unless
    /// it did nothing either.
    pub fn join(&mut self, beside: Across<'shards, S>) {
        self.beside = beside.is_begun().then_some(beside);
    }

    /// Whether making `changes` comes to nothing: what was read without any
    /// was so at its moment.
    fn is_done(&self, changes: &Changes) -> bool {
        let only_reads = self.left.lock().is_empty() && self.told.lock().is_none();
        changes.is_empty() && self.beside.is_none() && only_reads
    }

    /// The number that each vertex `changes` adds is to get, by what it goes
    /// by there: once somebody was told it, it gets no other.
    ///
    /// # Errors
    ///
    /// [`Error`].
    pub async fn number(
        &self,
        changes: &Changes,
        tries: &Tries,
    ) -> Result<BTreeMap<GlobalVertexId, GlobalVertexId>, Error> {
        self.place(changes, (draw(self.shards), tries.settling(self.shards)))
            .await
    }

    /// As [`Self::number`], for `errand` to make the changes.
    ///
    /// # Errors
    ///
    /// [`Error`].
    pub async fn number_as(
        &self,
        changes: &Changes,
        errand: &Errand,
    ) -> Result<BTreeMap<GlobalVertexId, GlobalVertexId>, Error> {
        self.place(changes, (errand.home(), errand.settling()))
            .await
    }

    /// Makes `changes`, which a query came to over this graph, in one
    /// transaction across the shards they and all that was read lie on: the
    /// number that each vertex it adds got, by what it goes by in
    /// `changes`. It is the query's next one of `tries`.
    ///
    /// Changes that are none depend on nothing: what a query without any
    /// found was so at its moment.
    ///
    /// # Errors
    ///
    /// [`Unmade`]. None of them is made then, unless it is
    /// [`Unmade::Failed`] with [`Error::Uncertain`].
    pub async fn commit(
        &self,
        changes: &Changes,
        tries: &Tries,
    ) -> Result<BTreeMap<GlobalVertexId, GlobalVertexId>, Unmade> {
        if self.is_done(changes) {
            return Ok(BTreeMap::new());
        }
        let numbers = self.number(changes, tries).await?;
        let read = self.read_so_far()?;
        self.make(changes, &numbers, &read).await?;
        Ok(numbers)
    }

    /// Makes `changes` as [`Self::commit`] does, again and again while others
    /// are in the way: for a query that is not to run anew.
    ///
    /// # Errors
    ///
    /// As [`Self::commit`]. What it read may be so no more then.
    pub async fn insist(&self, changes: &Changes, mut tries: Tries) -> Result<(), Unmade> {
        if self.is_done(changes) {
            return Ok(());
        }
        let numbers = self.number(changes, &tries).await?;
        let read = self.read_so_far()?;
        loop {
            match self.make(changes, &numbers, &read).await {
                Err(unmade @ Unmade::Outrun(_)) => tries.again(self.shards, unmade).await?,
                made => return made,
            }
        }
    }

    /// Makes `changes`, which add vertices as `numbers`, if all that was `read`
    /// stands, whatever their edges carry.
    async fn make(&self, changes: &Changes, numbers: &Numbers, read: &Read) -> Result<(), Unmade> {
        for carrying in [Carrying::Properties, Carrying::Number] {
            let across = self.across((changes, carrying), numbers, read).await?;
            match settled(across.settle().await) {
                // The query comes to the same whatever its edges carry.
                Err(Unmade::Alike) => {}
                made => return made,
            }
        }
        Err(Unmade::Outrun(Error::Contended))
    }

    /// Makes `changes` as [`Basis::commit`] does, in the one transaction that
    /// `errand` may.
    ///
    /// # Errors
    ///
    /// As [`Basis::commit`].
    pub async fn commit_as(
        &self,
        changes: &Changes,
        errand: &Errand,
    ) -> Result<BTreeMap<GlobalVertexId, GlobalVertexId>, Unmade> {
        if self.is_done(changes) {
            return Ok(BTreeMap::new());
        }
        let numbers = self.number_as(changes, errand).await?;
        let read = self.read_so_far()?;
        let changes = (changes, errand.carrying());
        let across = self.across(changes, &numbers, &read).await?;
        settled(across.settle_as(errand.lock()).await.map_err(unsent)?)?;
        Ok(numbers)
    }

    /// All that was read, which is told once.
    fn read_so_far(&self) -> Result<Read, Error> {
        std::mem::take(&mut *self.noted.lock()).into_read()
    }

    /// A transaction that makes `changes`, the vertices they add numbered as
    /// in `numbers` and the edges carrying what `carrying` says, and keeps the
    /// indexes with them, if all that was `read` stands.
    async fn across(
        &self,
        (changes, carrying): (&Changes, Carrying),
        numbers: &Numbers,
        Read { keys, spans, seen }: &Read,
    ) -> Result<Across<'shards, S>, Unmade> {
        let seed = self.shards.next_txn().get().to_le_bytes();
        let settled = Settled::new(changes, (numbers, carrying), &seed);
        let drawn = settled
            .intents()
            .ok_or_else(|| Error::Failed("a change to a vertex that goes".to_owned()))?;
        let drawn = drawn.having_seen(seen.clone());
        let writes = settled.records().into_iter();
        let mut writes: Vec<Write> = writes
            .map(|(record, bytes)| (record.key(), bytes))
            .chain(changes.beside.iter().cloned())
            .collect();
        let indexed = settled.indexed();
        let mut keys: Vec<_> = keys.iter().cloned().collect();
        let mut doubted = indexed.doubted();
        let unnamed = *self.unnamed.lock();
        doubted.extend(unnamed.map(|_version| group::catalog()));
        keys.extend_from_slice(&doubted);
        let mut touched = drawn
            .reached()
            .map(|vgps| partition_start(*vgps.start()).map(|start| start.to_vec()))
            .collect::<Result<Vec<_>, _>>()?;
        touched.extend(writes.iter().map(|(key, _)| key.clone()));
        touched.extend(keys.iter().cloned().chain(indexed.touched()));
        touched.extend(spans.iter().map(|span| span.start().to_vec()));
        let left = self.left.lock().clone();
        touched.extend(left.iter().map(|(key, ..)| key.clone()));
        let told = self.told.lock().clone();
        touched.extend(told.iter().map(|_| group::catalog()));
        let found = self.graph.starts(touched.clone(), doubted.iter().cloned());
        let (mut starts, held) = found.await.map_err(unsent)?;
        let held: BTreeMap<_, _> = doubted.into_iter().zip(held).collect();
        if unnamed.is_some_and(|version| version != version_of(&held)) {
            return Err(Unmade::Outdated);
        }
        let mut newest = None;
        if indexed.opens(&held) {
            let known = group::newest_mark();
            touched.push(known.clone());
            let again = self.graph.starts(touched, [known.clone()]).await;
            let (all, kept) = again.map_err(unsent)?;
            let mark = Mark::decode(kept.into_iter().flatten().next().as_deref());
            newest = Some(mark.map_err(Unkept::from)?);
            starts = all;
            keys.push(known);
        }
        writes.extend(indexed.writes(&held, newest)?);
        let across = self.begun(starts, (keys, spans, writes), &drawn).await;
        let mut across = across.map_err(unsent)?;
        for (key, value, lifetime) in left {
            let put = across.put_in_for(self.space, &key, value, lifetime);
            put.await.map_err(unsent)?;
        }
        if let Some(message) = told {
            across.tell_in(self.space, message).await.map_err(unsent)?;
        }
        Ok(across)
    }

    /// A transaction from `starts` on that read `keys` and `spans`, makes
    /// `writes` and changes the graph as `drawn`.
    async fn begun(
        &self,
        starts: Vec<(Shard, Version)>,
        (keys, spans, writes): (Vec<Vec<u8>>, &[Span], Vec<Write>),
        drawn: &EdgeIntents,
    ) -> Result<Across<'shards, S>, Error> {
        let begin = || Coordinator::new(self.shards).begin(self.space);
        let mut across = self.beside.clone().unwrap_or_else(begin);
        for (shard, at) in starts {
            across.start(shard, at)?;
        }
        for key in keys {
            across.note_read(self.space, &key).await?;
        }
        for span in spans {
            across.note_span(self.space, span).await?;
        }
        for (key, bytes) in writes {
            match bytes {
                Some(bytes) => across.put_in(self.space, &key, bytes).await?,
                None => across.delete_in(self.space, &key).await?,
            }
        }
        across.draw_in(self.space, drawn).await?;
        Ok(across)
    }

    /// The numbers that the vertices `changes` adds are to get, those that
    /// have one already as they are. Others without neighbors go to `drawn`.
    async fn place(
        &self,
        changes: &Changes,
        (drawn, settling): (Vgp, Settling),
    ) -> Result<Numbers, Error> {
        let newcomers = Newcomers::of(changes);
        let mut placed = self.placed.lock().clone();
        loop {
            let sites = (self.shards, self.space);
            let unknown = match placed.with(&newcomers, sites, (drawn, settling))? {
                Ok(all) => {
                    let numbers = all.numbers().clone();
                    *self.placed.lock() = all;
                    return Ok(numbers);
                }
                Err(unknown) => unknown,
            };
            let reads = unknown.iter().copied().map(GraphRead::Room).collect();
            let found = self.graph.find(reads).await?;
            for (vgp, finding) in unknown.into_iter().zip(found) {
                placed.rooms().note(vgp, &finding)?;
            }
        }
    }
}

/// The version of the catalog that is `held` among others.
fn version_of(held: &BTreeMap<Vec<u8>, Option<Vec<u8>>>) -> u64 {
    let kept = held.get(&group::catalog()).and_then(Option::as_deref);
    let catalog = kept.map_or_else(|| Ok(Catalog::default()), Catalog::decode);
    // What does not decode is no version that a query went by.
    catalog.map_or(u64::MAX, |catalog| catalog.version())
}

/// A key, and what it is to hold, if anything.
type Write = (Vec<u8>, Option<Vec<u8>>);

/// What a query is to make of `error`, before which no part of its
/// transaction was sent: the shards may have split since it read them.
fn unsent(error: Error) -> Unmade {
    misrouted(error).map_or_else(Unmade::from, Unmade::Outrun)
}

/// What a query is to make of how its transaction ended.
fn settled(ending: Ending) -> Result<(), Unmade> {
    match ending {
        Ending::Out(Transacted::Committed(_)) => Ok(()),
        Ending::Out(Transacted::Aborted) | Ending::InTheWay(..) => {
            Err(Unmade::Outrun(Error::Contended))
        }
        Ending::Out(Transacted::Rejected) => Err(Unmade::Failed(Error::TooLarge)),
        Ending::Out(Transacted::Barred(why)) => Err(refused(why.into())),
        Ending::Out(Transacted::Unknown) => Err(Unmade::Failed(Error::Uncertain)),
        Ending::Refused(abort) => Err(refused(abort)),
    }
}

/// What a query is to make of `abort`.
fn refused(abort: Abort) -> Unmade {
    if abort == Abort::Graph(Refusal::Present) {
        Unmade::Alike
    } else if matches!(abort, Abort::Graph(refusal) if is_overtaken(refusal)) {
        Unmade::Outrun(Error::Contended)
    } else {
        outrun(abort).map_or_else(Unmade::Failed, Unmade::Outrun)
    }
}

/// Whether `refusal` says that the graph is not what a query read, which
/// changes nothing that is not there.
const fn is_overtaken(refusal: Refusal) -> bool {
    refusal.is_no_vertex() || matches!(refusal, Refusal::Absent | Refusal::Scattered(_))
}

impl<S: Shards> Graph for Basis<'_, S> {
    type Error = Error;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Error> {
        let reads: Vec<_> = asks.iter().map(|ask| ask.read()).collect();
        let found = self.graph.find(reads.clone()).await?;
        self.noted.lock().reads(reads, &found)?;
        found.into_iter().map(answer_to::<A>).collect()
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Error> {
        self.noted.lock().records(records)?;
        let keys: Vec<_> = records.iter().map(RecordOf::key).collect();
        self.graph.values(keys).await
    }

    async fn records_within(
        &self,
        records: &[RecordOf],
        most: usize,
    ) -> Result<Option<Vec<Option<Vec<u8>>>>, Error> {
        let keys: Vec<_> = records.iter().map(RecordOf::key).collect();
        let found = self.graph.values_within(keys, most).await?;
        if found.is_some() {
            self.noted.lock().records(records)?;
        }
        Ok(found)
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Error> {
        let pages: Vec<(Roster, Vec<GlobalVertexId>)> = self.graph.pages(label).await?;
        self.noted.lock().lists(&pages)?;
        let mut listed: Vec<_> = pages.into_iter().flat_map(|(_, page)| page).collect();
        listed.sort_unstable();
        Ok(listed)
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Error> {
        let entries = self.graph.indexed(stretches).await?;
        self.noted.lock().entries(&entries)?;
        entries.listing()
    }

    async fn beginnings(&self, beginnings: &[Beginning]) -> Result<Listing, Error> {
        let entries = self.graph.beginnings(beginnings).await?;
        self.noted.lock().entries(&entries)?;
        entries.listing()
    }

    async fn scored(&self, scorings: &[Scoring]) -> Result<Vec<Scored>, Error> {
        self.graph.scored(scorings).await
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Error> {
        let entries = self.graph.paged(pages).await?;
        self.noted.lock().entries(&entries)?;
        entries.paged(pages)
    }

    /// As anybody may change it any time, nothing goes by it.
    async fn reached(&self, sequence: Sequence) -> Result<Option<i64>, Error> {
        self.graph.reached(sequence).await
    }

    fn uuids(&self, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, Error> {
        self.graph.uuids(uuids, count)
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;
    use oleaph_graph::{Failure, GlobalVertexId, Refusal, Vgp};
    use oleaph_storage::Abort;

    use super::{Unmade, refused};
    use crate::shards::Error;

    #[test]
    fn a_query_runs_again_when_the_graph_is_no_longer_what_it_read() {
        let vgp = Vgp::new(3);
        let vertex = GlobalVertexId::new(vgp, NodeId::new(4));
        let failed = |failure| Refusal::Failed { vgp, failure };
        for gone in [
            Refusal::Unheld(vgp),
            Refusal::Ghost(vertex),
            Refusal::Absent,
            failed(Failure::Missing),
        ] {
            let again = Unmade::Outrun(Error::Contended);
            assert_eq!(refused(Abort::Graph(gone)), again, "{gone:?}");
        }
        assert_eq!(refused(Abort::Redrawn), Unmade::Outrun(Error::Contended));
        assert_eq!(refused(Abort::Graph(Refusal::Present)), Unmade::Alike);
        // No moment has room for more in a partition that is full.
        let full = Abort::Graph(failed(Failure::Full));
        assert_eq!(refused(full.clone()), Unmade::Failed(Error::Refused(full)));
    }
}
