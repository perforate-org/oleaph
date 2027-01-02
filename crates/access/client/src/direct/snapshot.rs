//! Reads of the graph and of keys that see every shard as of one moment,
//! and the traversals made of them.
//!
//! A traversal picks its moment once, from the clock the coordinators
//! share, and reads each hop on every shard as of it. A transaction
//! across shards commits at one moment on all of them, so the traversal
//! sees it whole or not at all, with no lock and nothing to check at the
//! end (`specs/snapshot/snapshot.qnt`). A shard whose clock is short of
//! the moment moves it on, or is waited for.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::ops::RangeInclusive;
use std::time::Duration;

use futures_util::future::join_all;
use lara_graph::NodeLabel;
use leaph_gql::value::uuid::Uuid;
use oleaph_codec::Order;
use oleaph_gql::{
    Among, Beginning, Carried, Fragment, Mark, Page, Population, Question, Scored, Scoring,
    Sequence, Stretch, Uuids, shortlist,
};
use oleaph_graph::{
    Ask, Common, Finding, GlobalVertexId, GraphRead, Neighbors, Refusal, Roster, Step, Vgp,
};
use oleaph_meta::Assurance;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::group;
use oleaph_storage::{
    Abort, Deadline, End, Failure, KeyValue, Lifetime, Limit, Quota, Span, Unsettled, Version,
    Window,
};

use self::swept::{Entries, Piece, Sweeping};
use super::{Direct, answer_to, misrouted};
use crate::across::partition_start;
use crate::across::telling::caught_up;
use crate::remote::{AsOf, Call, Look, MOST_LATEST, Reached, Reply, Sight, Walk, Wording};
use crate::shards::pauses::{Pauses, pauses};
use crate::shards::{Error, Shards};

pub use self::moment::Moment;
pub use self::watched::Watched;

mod moment;
pub(super) mod swept;
mod watched;

/// The graph of a space as of one moment, whichever shards hold it.
#[derive(Debug)]
pub struct Snapshot<'shards, S> {
    shards: &'shards S,
    space: SpaceId,
    moment: Deadline,
}

/// A roster, and the vertices it found: a page of them.
type Listed = (Roster, Vec<GlobalVertexId>);

/// Looks of one call, each with what tells it from the others.
type Part<K> = Vec<(K, Look)>;

/// What a call found, or what it left unread and why.
type Asked<K> = Result<Vec<(K, Sight)>, (Vec<K>, Error)>;

/// Why it is not told yet how well texts go with words.
enum Untold {
    /// A node still reads the texts of its shard.
    Unbuilt,
    /// A shard answered nothing, for this.
    Met(Error),
}

/// Why nothing is told where nodes tell it by several models, as they do while
/// one takes the place of another.
const MODELS: &str = "the nodes of the cluster embed texts with different models";

/// What calls made at once came to.
struct Round<K> {
    found: Vec<(K, Sight)>,
    /// What asking again may find.
    unread: Vec<K>,
    /// Why some is unread.
    waits: Option<Error>,
}

/// The partitions beside which there is something.
#[derive(Debug, Default)]
pub(super) struct Peopled {
    pub partitions: Vec<Vgp>,
    /// Where nothing is but beside those, each on one shard.
    pub bare: Vec<Span>,
}

impl Peopled {
    /// Notes `pieces`, the last of which may have found something: what
    /// partition that lies beside.
    fn note(&mut self, pieces: Vec<Piece>) -> Option<Vgp> {
        let mut found = None;
        for (span, held) in pieces {
            let first = held.first().map(|(key, _)| key.as_slice());
            let bare = first.map_or_else(
                || Some(span.clone()),
                |first| Span::new(span.start(), End::Before(first.to_vec())),
            );
            self.bare.extend(bare);
            found = found.or_else(|| first.and_then(group::partition));
        }
        self.partitions.extend(found);
        found
    }
}

/// The most rows of a query that one call carries: [`MOST_LATEST`].
const MOST_ROWS: NonZeroUsize = match NonZeroUsize::new(MOST_LATEST) {
    Some(most) => most,
    None => NonZeroUsize::MIN,
};

/// The vertices a look for a page of them found.
fn page(sight: Sight) -> Result<Vec<GlobalVertexId>, Error> {
    let Sight::Vertices(page) = sight else {
        return Err(unfit());
    };
    Ok(page)
}

/// How many vertices a look at how many there are found.
fn counted(sight: &Sight) -> Result<u64, Error> {
    let Sight::Count(count) = sight else {
        return Err(unfit());
    };
    Ok(*count)
}

/// Where the rows of a query that a look sent came to.
fn rows(sight: &Sight) -> Result<Carried, Error> {
    let Sight::Rows(rows) = sight else {
        return Err(unfit());
    };
    Carried::decode(rows).map_err(|_| unfit())
}

/// A call for each of `parts`, of where `steps` lead from its vertices.
fn walks(
    parts: Vec<(ShardId, Vec<GlobalVertexId>)>,
    steps: &[Step],
) -> Vec<(ShardId, Part<Vec<GlobalVertexId>>)> {
    let walk = |(shard, starts): (_, Vec<_>)| {
        let look = Look::Walk(Walk::new(starts.clone(), steps.to_vec()));
        (shard, vec![(starts, look)])
    };
    parts.into_iter().map(walk).collect()
}

/// Where the walk that a look sent came to, and those of its `steps` that
/// are left.
fn walked(sight: Sight, steps: &[Step]) -> Result<(Reached, &[Step]), Error> {
    let Sight::Walked(walked) = sight else {
        return Err(unfit());
    };
    walked.into_reached(steps).ok_or_else(unfit)
}

/// A shard answered something other than what each look asks for.
fn unfit() -> Error {
    Error::Failed("an answer for each read".to_owned())
}

/// The value that `sight` is of.
fn value_of(sight: Sight) -> Result<Option<Vec<u8>>, Error> {
    if let Sight::Value(value) = sight {
        Ok(value)
    } else {
        Err(unfit())
    }
}

impl<'shards, S: Shards> Snapshot<'shards, S> {
    /// `count` new ones of `uuids`, which nobody else has.
    pub(super) fn uuids(&self, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, Error> {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).map_err(|error| Error::Failed(error.to_string()))?;
        let since = Duration::from_nanos(self.shards.now().nanos());
        Ok(uuids.drawn(&seed, since, count))
    }

    /// What asks one shard.
    const fn direct(&self) -> Direct<'shards, S> {
        Direct::new(self.shards)
    }

    /// The graph of `space` on `shards` as it is now, on the clock
    /// the coordinators share.
    #[must_use]
    pub fn now(shards: &'shards S, space: SpaceId) -> Self {
        Self::at(shards, space, shards.now())
    }

    /// The graph of `space` on `shards` as of `moment`, which an
    /// earlier snapshot gave.
    #[must_use]
    pub const fn at(shards: &'shards S, space: SpaceId, moment: Deadline) -> Self {
        Self {
            shards,
            space,
            moment,
        }
    }

    /// The moment it sees the graph as of.
    #[must_use]
    pub const fn moment(&self) -> Deadline {
        self.moment
    }

    /// The vertices that `steps` lead to from `starts`, hop by hop, each
    /// once. Or why the graph read none of a vertex on the way, as a
    /// refusal.
    ///
    /// A shard that holds every vertex reached takes as many hops on as
    /// it can by itself, so what costs a round trip is to leave a shard,
    /// not each hop. Vertices on several shards are gone on from hop by
    /// hop, on every shard at once.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub async fn follow(
        &self,
        starts: impl IntoIterator<Item = GlobalVertexId> + Send,
        steps: &[Step],
    ) -> Result<Result<BTreeSet<GlobalVertexId>, Refusal>, Error> {
        let mut reached: BTreeSet<_> = starts.into_iter().collect();
        let mut ahead = steps;
        while !ahead.is_empty() && !reached.is_empty() {
            (reached, ahead) = match self.go_on(reached, ahead).await? {
                Ok(gone) => gone,
                Err(refusal) => return Ok(Err(refusal)),
            };
        }
        Ok(Ok(reached))
    }

    /// Where the first of `steps` leads from `starts`, or more of them
    /// when one shard takes them, and those that are left.
    async fn go_on<'s>(
        &self,
        starts: BTreeSet<GlobalVertexId>,
        steps: &'s [Step],
    ) -> Result<Result<(BTreeSet<GlobalVertexId>, &'s [Step]), Refusal>, Error> {
        let (first, rest) = steps.split_at_checked(1).unwrap_or((steps, &[]));
        let mut unread: Vec<_> = starts.into_iter().collect();
        let mut reached = BTreeSet::new();
        let mut is_begun = false;
        let mut pauses = pauses();
        while !unread.is_empty() {
            let parts = self.holders(&unread)?;
            let is_alone = parts.len() == 1 && !is_begun;
            let along = if is_alone { steps } else { first };
            let round = self.round(walks(parts, along), Quota::MOST).await?;
            for (_, sight) in round.found {
                let (found, left) = walked(sight, along)?;
                match found {
                    Ok(found) if is_alone => return Ok(Ok((found.into_iter().collect(), left))),
                    Ok(found) => reached.extend(found),
                    Err(refusal) => return Ok(Err(refusal)),
                }
                is_begun = true;
            }
            unread = round.unread.into_iter().flatten().collect();
            if let Some(error) = round.waits {
                self.pause(&mut pauses, error).await?;
            }
        }
        Ok(Ok((reached, rest)))
    }

    /// `vertices` by the shard that holds them, at most [`MOST_LATEST`] at
    /// a time.
    fn holders(
        &self,
        vertices: &[GlobalVertexId],
    ) -> Result<Vec<(ShardId, Vec<GlobalVertexId>)>, Error> {
        let mut shards: BTreeMap<ShardId, Vec<GlobalVertexId>> = BTreeMap::new();
        for run in vertices.chunk_by(|a, b| a.vgp() == b.vgp()) {
            let Some(first) = run.first() else { continue };
            let shard = self.partition(first.vgp())?;
            shards.entry(shard).or_default().extend(run);
        }
        let mut parts = Vec::new();
        for (shard, held) in shards {
            parts.extend(held.chunks(MOST_LATEST).map(|part| (shard, part.to_vec())));
        }
        Ok(parts)
    }

    /// What `common` finds, each once, ascending; or why the graph read
    /// none of one of its two vertices, as a refusal. A shard that holds
    /// both compares what they lead to itself.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub async fn common(
        &self,
        common: Common,
    ) -> Result<Result<Vec<GlobalVertexId>, Refusal>, Error> {
        let mut pauses = pauses();
        loop {
            let reads = common.reads();
            let [shard, beside] = reads.map(|read| self.partition(read.read().vgp()));
            let shard = shard?;
            if shard != beside? {
                let found = self.read(&reads).await?;
                let found: Result<Vec<_>, _> = found.into_iter().collect();
                return match found.map(<[_; 2]>::try_from) {
                    Ok(Ok([one, other])) => Ok(Ok(Common::among(one, other))),
                    Ok(Err(_)) => Err(unfit()),
                    Err(refusal) => Ok(Err(refusal)),
                };
            }
            let round = self
                .round(vec![(shard, vec![((), Look::Common(common))])], Quota::MOST)
                .await?;
            match round.found.into_iter().next() {
                Some(((), Sight::Vertex(found))) => return answer_to::<Neighbors>(found),
                Some(_) => return Err(unfit()),
                None => {}
            }
            self.pause(&mut pauses, round.waits.unwrap_or_else(unfit))
                .await?;
        }
    }

    /// What each of `asks` finds, in their order. It waits for what may
    /// still commit by the snapshot's moment.
    ///
    /// # Errors
    ///
    /// [`Error::Unsettled`] when a shard forgot what it held at the
    /// moment, as one does whose leader just started again, or did not
    /// come to it in time: a new snapshot may be read. [`Error::Failed`]
    /// when a vertex's partition names no slot, and as
    /// [`Direct::range`].
    pub async fn read<A: Ask + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Error> {
        let reads = asks.iter().map(|ask| ask.read()).collect();
        let found = self.find(reads).await?.into_iter();
        found.map(answer_to::<A>).collect()
    }

    /// What each of `reads` finds, in their order.
    pub(super) async fn find(&self, reads: Vec<GraphRead>) -> Result<Vec<Finding>, Error> {
        let looks = reads.into_iter().map(Look::Vertex).collect();
        let found = self.look(looks).await?.into_iter().map(|sight| {
            let Sight::Vertex(found) = sight else {
                return Err(unfit());
            };
            Ok(found)
        });
        found.collect()
    }

    /// Where a transaction that read the graph starts on each shard that
    /// holds some of `touched`, and what each of `keys` held, in their
    /// order: all at once.
    pub(super) async fn starts(
        &self,
        touched: impl IntoIterator<Item = Vec<u8>>,
        keys: impl IntoIterator<Item = Vec<u8>>,
    ) -> Result<(Vec<(Shard, Version)>, Vec<Option<Vec<u8>>>), Error> {
        let mut shards = BTreeMap::new();
        for key in touched {
            let shard = self.direct().locate(self.space, &key)?;
            let _first = shards.entry(shard).or_insert(key);
        }
        let looks = shards.into_values().map(Look::Start);
        let looks = looks.chain(keys.into_iter().map(Look::Value)).collect();
        let (mut starts, mut values) = (Vec::new(), Vec::new());
        for sight in self.look(looks).await? {
            if let Sight::Start { shard, at } = sight {
                starts.push((shard, at));
            } else if let Sight::Value(value) = sight {
                values.push(value);
            } else {
                return Err(unfit());
            }
        }
        Ok((starts, values))
    }

    /// How far `sequence` had come, if anything was kept of it.
    pub(super) async fn reached(&self, sequence: Sequence) -> Result<Option<i64>, Error> {
        let mut values = self.values([group::numbers(&sequence.name())]).await?;
        let kept = values.pop().flatten();
        let number = |digits: Vec<u8>| str::from_utf8(&digits).ok()?.parse().ok();
        kept.map(|kept| number(kept).ok_or_else(unfit)).transpose()
    }

    /// What each of `keys` held, in their order: on every shard as of
    /// the snapshot's moment, as its graph.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub async fn values(
        &self,
        keys: impl IntoIterator<Item = Vec<u8>> + Send,
    ) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let looks = keys.into_iter().map(Look::Value).collect();
        self.look(looks).await?.into_iter().map(value_of).collect()
    }

    /// The same, unless it comes to more than about `most` bytes: then it is `None`,
    /// and no shard tells of more than that.
    pub(super) async fn values_within(
        &self,
        keys: Vec<Vec<u8>>,
        most: usize,
    ) -> Result<Option<Vec<Option<Vec<u8>>>>, Error> {
        let quota = Quota::of(u64::try_from(most).unwrap_or(u64::MAX));
        let looks = keys.into_iter().map(Look::Value).collect();
        let sights = match self.look_within(looks, quota).await {
            Err(Error::Refused(Abort::Failed(Failure::TooMuch(_)))) if quota < Quota::MOST => {
                return Ok(None);
            }
            sights => sights?,
        };
        let values: Vec<_> = sights.into_iter().map(value_of).collect::<Result<_, _>>()?;
        let bytes: usize = values.iter().flatten().map(Vec::len).sum();
        Ok((bytes <= most).then_some(values))
    }

    /// How long what each of `keys` held is there, in their order; `None` for
    /// one that held nothing.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub async fn lifetimes(
        &self,
        keys: impl IntoIterator<Item = Vec<u8>> + Send,
    ) -> Result<Vec<Option<Lifetime>>, Error> {
        let looks = keys.into_iter().map(Look::Lifetime).collect();
        let found = self.look(looks).await?.into_iter().map(|sight| {
            let Sight::Lifetime(lifetime) = sight else {
                return Err(unfit());
            };
            Ok(lifetime)
        });
        found.collect()
    }

    /// The vertices of the graph, ascending: those that carry `label`, or
    /// all of them without one. It asks every shard at once, a page after
    /// another.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Error> {
        let pages = self.pages(label).await?;
        let mut listed: Vec<_> = pages.into_iter().flat_map(|(_, page)| page).collect();
        listed.sort_unstable();
        Ok(listed)
    }

    /// How many vertices [`Snapshot::vertices`] lists. It asks every shard at
    /// once, each of which knows how many it has.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub async fn count(&self, label: Option<NodeLabel>) -> Result<u64, Error> {
        let mut count = 0_u64;
        let mut unread = vec![Self::roster(label)];
        let mut pauses = pauses();
        while !unread.is_empty() {
            let round = self
                .round(self.rosters(&unread, Look::Count)?, Quota::MOST)
                .await?;
            for (_, sight) in round.found {
                count = count.saturating_add(counted(&sight)?);
            }
            unread = round.unread;
            if let Some(error) = round.waits {
                self.pause(&mut pauses, error).await?;
            }
        }
        Ok(count)
    }

    /// The vertices [`Snapshot::vertices`] lists, by what each shard was
    /// asked for.
    pub(super) async fn pages(&self, label: Option<NodeLabel>) -> Result<Vec<Listed>, Error> {
        let mut listed = Vec::new();
        let mut unread = vec![Self::roster(label)];
        while !unread.is_empty() {
            let (pages, rest) = self.page(&unread).await?;
            listed.extend(pages);
            unread = rest;
        }
        Ok(listed)
    }

    /// What lists the vertices of the graph: those that carry `label`, or
    /// all of them without one.
    #[must_use]
    pub const fn roster(label: Option<NodeLabel>) -> Roster {
        group::roster(label)
    }

    /// The first vertices that each of `rosters` lists on each shard, by
    /// what the shard was asked for, and what lists the rest, at this moment
    /// or another.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub async fn page(&self, rosters: &[Roster]) -> Result<(Vec<Listed>, Vec<Roster>), Error> {
        self.leafed(rosters, Look::Vertices).await
    }

    /// As [`Self::page`], of the vertices that have an edge alone, and each shard
    /// passes over the others itself. Those that were changed since this moment
    /// may be among them or not.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub async fn tied(&self, rosters: &[Roster]) -> Result<(Vec<Listed>, Vec<Roster>), Error> {
        self.leafed(rosters, Look::Tied).await
    }

    /// The first vertices that `look` finds by each of `rosters`, as [`Self::page`]
    /// tells of them.
    async fn leafed(
        &self,
        rosters: &[Roster],
        look: fn(Roster) -> Look,
    ) -> Result<(Vec<Listed>, Vec<Roster>), Error> {
        let (mut listed, mut rest) = (Vec::new(), Vec::new());
        let mut unread = rosters.to_vec();
        let mut pauses = pauses();
        while !unread.is_empty() {
            let round = self
                .round(self.rosters(&unread, look)?, Quota::MOST)
                .await?;
            for (roster, sight) in round.found {
                let page = page(sight)?;
                rest.extend(roster.rest(&page));
                listed.push((roster, page));
            }
            unread = round.unread;
            if let Some(error) = round.waits {
                self.pause(&mut pauses, error).await?;
            }
        }
        Ok((listed, rest))
    }

    /// Where the rows of `fragment` come to, each taken on by the shard that
    /// holds the partition it wants. It asks every such shard at once.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub async fn carry(&self, fragment: Fragment) -> Result<Carried, Error> {
        let mut carried = Vec::new();
        let mut unread = vec![fragment];
        let mut pauses = pauses();
        while !unread.is_empty() {
            let round = self.round(self.fragments(unread)?, Quota::MOST).await?;
            for (_, sight) in round.found {
                carried.push(rows(&sight)?);
            }
            unread = round.unread;
            if let Some(error) = round.waits {
                self.pause(&mut pauses, error).await?;
            }
        }
        Ok(carried.into_iter().collect())
    }

    /// What the shard that holds all of the space makes of `question`;
    /// `None` when none holds it all.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub async fn answer(&self, question: &Question) -> Result<Option<Carried>, Error> {
        let bytes = question
            .encode()
            .map_err(|error| Error::Failed(error.to_string()))?;
        let mut pauses = pauses();
        while let Some(shard) = self.alone() {
            let look = Look::Query(bytes.clone());
            let round = self
                .round(vec![(shard, vec![((), look)])], Quota::MOST)
                .await?;
            if let Some(((), sight)) = round.found.first() {
                return rows(sight).map(Some);
            }
            self.pause(&mut pauses, round.waits.unwrap_or_else(unfit))
                .await?;
        }
        Ok(None)
    }

    /// The shard that the leader's node is to run a query near which reads
    /// this; `None` when whoever asks does as well to run it itself: it is in
    /// a node, or one shard holds the whole graph and answers a query as it
    /// is, or a committee keeps it, where no node's word is taken for what is
    /// read.
    #[must_use]
    pub fn errand(&self) -> Option<ShardId> {
        let is_near = self.shards.inside().is_some();
        if is_near || self.shards.assurance(self.space) != Some(Assurance::Cft) {
            return None;
        }
        let runs = self.shards.partitions(self.space);
        let shards: BTreeSet<_> = runs.into_iter().map(|(_, shard)| shard).collect();
        // Where the query sets out is not known, so any shard is as good.
        let drawn = self.shards.next_txn().get();
        let drawn = drawn.checked_rem(u128::try_from(shards.len()).ok()?)?;
        let drawn = usize::try_from(drawn).ok()?;
        (shards.len() > 1).then(|| shards.into_iter().nth(drawn))?
    }

    /// Has the node of the leader of `shard`, which [`Self::errand`] gave, run
    /// `asked`, which changes nothing: what the node says of it, or `None` when
    /// it says nothing.
    pub async fn sent(&self, shard: ShardId, asked: Vec<u8>) -> Option<Vec<u8>> {
        // Nobody knows yet what the query reads.
        caught_up(self.shards, |_, _| true).await;
        match self.shards.call(shard, Call::Run(asked)).await {
            Some(Reply::Ran(ran)) => Some(ran),
            Some(_) | None => None,
        }
    }

    /// The shard that holds all of the space's graph, if one does.
    fn alone(&self) -> Option<ShardId> {
        let runs = self.shards.partitions(self.space);
        let [(run, shard)] = runs.as_slice() else {
            return None;
        };
        (*run == Self::roster(None).partitions()).then_some(*shard)
    }

    /// `fragments`, each cut to the rows that one shard takes on, at most
    /// [`MOST_LATEST`] of them: a call for each.
    fn fragments(&self, fragments: Vec<Fragment>) -> Result<Vec<(ShardId, Part<Fragment>)>, Error> {
        let mut calls = Vec::new();
        for fragment in fragments {
            for (shard, part) in fragment.divided(MOST_ROWS, |vgp| self.partition(vgp))? {
                let bytes = part
                    .encode()
                    .map_err(|error| Error::Failed(error.to_string()))?;
                calls.push((shard, vec![(part, Look::Rows(bytes))]));
            }
        }
        Ok(calls)
    }

    /// What the shards hold of the indexes in each of `stretches`, in their
    /// order, a part after another and all of them at once.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub(super) async fn indexed(&self, stretches: &[Stretch]) -> Result<Entries, Error> {
        self.sweep([Mark::read_key()].into(), Sweeping::of(stretches))
            .await
    }

    /// The first of what the shards hold of the indexes in each of `beginnings`, in
    /// their order.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub(super) async fn beginnings(&self, beginnings: &[Beginning]) -> Result<Entries, Error> {
        self.sweep([Mark::read_key()].into(), Sweeping::beginnings(beginnings))
            .await
    }

    /// What the shards hold of the indexes where each of `pages` is, in
    /// their order.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub(super) async fn paged(&self, pages: &[Page]) -> Result<Entries, Error> {
        let marks = pages.iter().map(|page| Mark::key(page.partition));
        self.sweep(marks.collect(), Sweeping::paged(pages)).await
    }

    /// What the nodes that hold the shards make of each of `scorings`, in their
    /// order, of the texts and vectors as of the moment.
    pub(super) async fn scored(&self, scorings: &[Scoring]) -> Result<Vec<Scored>, Error> {
        let told = join_all(scorings.iter().map(|scoring| self.score(scoring)));
        told.await.into_iter().collect()
    }

    /// What they make of `scoring`, once each has read the texts of its shard;
    /// [`Scored::Unbuilt`] when that takes long.
    async fn score(&self, scoring: &Scoring) -> Result<Scored, Error> {
        if scoring.looks.iter().any(|look| look.topic.is_by_model())
            && self.shards.assurance(self.space) == Some(Assurance::Bft)
        {
            // Each member of a committee may have another model, or none, and
            // embeds the texts in its own time: no others vouch for what it finds.
            return Ok(Scored::Never);
        }
        let mut pauses = pauses();
        loop {
            let untold = match self.told(scoring).await? {
                Ok(told) => return Ok(told),
                Err(untold) => untold,
            };
            match (pauses.next(), untold) {
                (Some(pause), _) => self.shards.pause(pause).await,
                (None, Untold::Unbuilt) => return Ok(Scored::Unbuilt),
                (None, Untold::Met(error)) => return Err(error),
            }
        }
    }

    /// What they make of `scoring` now.
    async fn told(&self, scoring: &Scoring) -> Result<Result<Scored, Untold>, Error> {
        let asked = self.wordings(scoring)?.into_iter().map(async |asked| {
            let (shard, wording) = asked;
            let reply = self.direct().call(shard, Call::Words(wording)).await?;
            if let Reply::Worded(fits) = reply {
                return Ok(fits.ok_or(Untold::Unbuilt));
            }
            let waits = self.waits(shard, Error::of(reply)).await?;
            Ok(Err(Untold::Met(waits)))
        });
        let mut told = vec![Vec::new(); scoring.looks.len()];
        let mut models = BTreeSet::new();
        for fits in join_all(asked).await {
            let fits = match fits? {
                Ok(fits) => fits,
                Err(untold) => return Ok(Err(untold)),
            };
            models.extend(fits.model());
            for (by_look, found) in told.iter_mut().zip(fits.each()) {
                by_look.extend(found.iter().map(|fit| (fit.vertex(), fit.score())));
            }
        }
        if models.len() > 1 {
            return Ok(Err(Untold::Met(Error::Failed(MODELS.to_owned()))));
        }
        if let Among::Best(most) = scoring.among {
            shortlist(&mut told, most);
        }
        Ok(Ok(Scored::Told(told)))
    }

    /// `vertices` by the shard that holds them, in their order.
    fn vertices_by_shard(
        &self,
        vertices: &[GlobalVertexId],
    ) -> Result<BTreeMap<ShardId, Vec<GlobalVertexId>>, Error> {
        let mut shards: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for vertex in vertices {
            let shard = self.partition(vertex.vgp())?;
            shards.entry(shard).or_default().push(*vertex);
        }
        Ok(shards)
    }

    /// What each shard is to be asked for `scoring`.
    fn wordings(&self, scoring: &Scoring) -> Result<Vec<(ShardId, Wording)>, Error> {
        let counted = scoring.counted.vertices();
        let mut counted = counted
            .map(|vertices| self.vertices_by_shard(vertices))
            .transpose()?;
        // Where there is no text to whoever asks, there is nothing to ask.
        let mut wording = |shard, among, partitions| {
            let there = match &mut counted {
                None => scoring.counted.clone(),
                Some(counted) => {
                    let here = Population::only(counted.remove(&shard)?);
                    let criterion = scoring.counted.criterion().cloned();
                    criterion
                        .map_or_else(|| here.clone(), |is_so| here.and(&Population::whose(is_so)))
                }
            };
            let of_shard = Scoring {
                looks: scoring.looks.clone(),
                among,
                counted: there,
            };
            Some((shard, Wording::new(of_shard, partitions, self.moment)))
        };
        match &scoring.among {
            Among::These(vertices) => {
                let shards = self.vertices_by_shard(vertices)?.into_iter();
                let asked = shards
                    .filter_map(|(shard, these)| wording(shard, Among::These(these), Vec::new()));
                Ok(asked.collect())
            }
            Among::Best(most) => {
                let mut shards: BTreeMap<ShardId, Vec<_>> = BTreeMap::new();
                for (run, shard) in self.runs()? {
                    shards.entry(shard).or_default().push(run);
                }
                let asked = shards
                    .into_iter()
                    .filter_map(|(shard, runs)| wording(shard, Among::Best(*most), runs));
                Ok(asked.collect())
            }
        }
    }

    /// The first `most` entries of the space in `span`, in their order.
    ///
    /// However many members of a Byzantine fault tolerant shard are behind,
    /// these are the entries as of the moment: one honest member at least
    /// says that no more commits by then.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub async fn entries(&self, span: Span, most: u32) -> Result<Vec<KeyValue>, Error> {
        let window = Window::new(span, Order::Ascending, Limit::entries(most.into()));
        self.window(&window).await
    }

    /// The entries of the space in `window`, in its order: as many as it lets
    /// be found, however many bytes they are.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub async fn window(&self, window: &Window) -> Result<Vec<KeyValue>, Error> {
        let swept = self.sweep(BTreeSet::new(), Sweeping::through(window));
        Ok(swept.await?.into_entries())
    }

    /// The partitions of the graph beside which the space keeps something,
    /// ascending: every one that a query changed is among them.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::read`].
    pub async fn partitions(&self) -> Result<Vec<Vgp>, Error> {
        Ok(self.peopled().await?.partitions)
    }

    /// As [`Snapshot::partitions`], with what tells that there are no others.
    pub(super) async fn peopled(&self) -> Result<Peopled, Error> {
        let area = |first: Vgp| {
            let end = End::Before(group::beside(Vgp::PAST).to_vec());
            Span::new(group::beside(first), end)
        };
        let all = area(Vgp::FIRST).into_iter();
        let parts = all.flat_map(|all| self.shards.parts(self.space, &all));
        let mut rest: Vec<_> = parts.map(|(part, _)| part).collect();
        if rest.is_empty() {
            return Err(Error::Unmapped(self.space));
        }
        let mut peopled = Peopled::default();
        while !rest.is_empty() {
            let swept = self.sweep(BTreeSet::new(), Sweeping::first_of_each(&rest));
            let swept = swept.await?.into_stretches();
            let more = rest.iter().zip(swept).filter_map(|(span, pieces)| {
                let after = peopled.note(pieces)?;
                let (_, more) = span.split_at(&group::past(&group::beside(after)))?;
                Some(more)
            });
            rest = more.collect();
        }
        peopled.partitions.sort_unstable();
        Ok(peopled)
    }

    /// What `sweeping` comes to, and what each of `marks` held.
    async fn sweep(
        &self,
        marks: BTreeSet<Vec<u8>>,
        mut sweeping: Sweeping,
    ) -> Result<Entries, Error> {
        let mut looks: Vec<_> = marks.iter().cloned().map(Look::Value).collect();
        looks.extend(sweeping.looks());
        let mut sights = self.look(looks).await?;
        let swept = sights.split_off(marks.len().min(sights.len()));
        let held = marks.into_iter().zip(sights).map(|(key, sight)| {
            let Sight::Value(mark) = sight else {
                return Err(unfit());
            };
            Ok((key, mark))
        });
        let held = held.collect::<Result<_, _>>()?;
        sweeping.note(swept.into_iter()).ok_or_else(unfit)?;
        loop {
            let more = sweeping.looks();
            if more.is_empty() {
                return Ok(sweeping.finish(held));
            }
            let more = self.look(more).await?;
            sweeping.note(more.into_iter()).ok_or_else(unfit)?;
        }
    }

    /// What each of `looks` finds, in their order.
    async fn look(&self, looks: Vec<Look>) -> Result<Vec<Sight>, Error> {
        self.look_within(looks, Quota::MOST).await
    }

    /// The same, where no call may tell of values that come to more than `quota`.
    async fn look_within(&self, looks: Vec<Look>, quota: Quota) -> Result<Vec<Sight>, Error> {
        let mut found: BTreeMap<usize, Sight> = BTreeMap::new();
        let mut unread: Vec<_> = looks.iter().enumerate().collect();
        let mut pauses = pauses();
        loop {
            let round = self.round(self.by_shard(&unread)?, quota).await?;
            found.extend(round.found);
            let Some(error) = round.waits else {
                return Ok(found.into_values().collect());
            };
            unread.retain(|(place, _)| !found.contains_key(place));
            self.pause(&mut pauses, error).await?;
        }
    }

    /// Waits before the next round, unless `error` was met too often.
    async fn pause(&self, pauses: &mut Pauses, error: Error) -> Result<(), Error> {
        let pause = pauses.next().ok_or(error)?;
        self.shards.pause(pause).await;
        Ok(())
    }

    /// Makes `calls` at once, the values that each is told of within `quota`.
    async fn round<K: Send>(
        &self,
        calls: Vec<(ShardId, Part<K>)>,
        quota: Quota,
    ) -> Result<Round<K>, Error> {
        let asked = calls
            .into_iter()
            .map(|(shard, part)| self.ask(shard, part, quota));
        let mut round = Round {
            found: Vec::new(),
            unread: Vec::new(),
            waits: None,
        };
        for part in join_all(asked).await {
            match part? {
                Ok(found) => round.found.extend(found),
                Err((keys, error)) => {
                    round.unread.extend(keys);
                    round.waits = Some(error);
                }
            }
        }
        Ok(round)
    }

    /// The partitions of the space, and the shard that holds them.
    fn runs(&self) -> Result<Vec<(RangeInclusive<Vgp>, ShardId)>, Error> {
        let runs = self.shards.partitions(self.space);
        if runs.is_empty() {
            Err(Error::Unmapped(self.space))
        } else {
            Ok(runs)
        }
    }

    /// `rosters`, each cut to the partitions that one shard holds: a call
    /// for each, which looks as `look` says.
    fn rosters(
        &self,
        rosters: &[Roster],
        look: fn(Roster) -> Look,
    ) -> Result<Vec<(ShardId, Part<Roster>)>, Error> {
        let runs = self.runs()?;
        let cut = |roster: &Roster| {
            let roster = *roster;
            runs.iter().filter_map(move |(run, shard)| {
                let cut = roster.within(run)?;
                Some((*shard, vec![(cut, look(cut))]))
            })
        };
        Ok(rosters.iter().flat_map(cut).collect())
    }

    /// `looks`, each with its place, by the shard that holds what it
    /// reads, at most [`MOST_LATEST`] to a call.
    fn by_shard(&self, looks: &[(usize, &Look)]) -> Result<Vec<(ShardId, Part<usize>)>, Error> {
        let mut shards: BTreeMap<ShardId, Part<usize>> = BTreeMap::new();
        for (place, look) in looks {
            let shard = self.holder(look)?;
            shards
                .entry(shard)
                .or_default()
                .push((*place, (*look).clone()));
        }
        let mut calls = Vec::new();
        for (shard, part) in shards {
            calls.extend(part.chunks(MOST_LATEST).map(|call| (shard, call.to_vec())));
        }
        Ok(calls)
    }

    /// The shard that holds what `look` reads, or starts to.
    fn holder(&self, look: &Look) -> Result<ShardId, Error> {
        match look {
            Look::Vertex(read) => self.partition(read.vgp()),
            Look::Vertices(roster) | Look::Count(roster) | Look::Tied(roster) => {
                self.partition(*roster.partitions().start())
            }
            Look::Value(key) | Look::Lifetime(key) | Look::Start(key) => {
                self.direct().locate(self.space, key)
            }
            Look::Sweep(window) => self.direct().locate(self.space, window.span().start()),
            Look::Mind(mind) => self.direct().locate(self.space, mind.span().start()),
            Look::Rows(_) | Look::Walk(_) | Look::Common(_) | Look::Query(_) => Err(unfit()),
        }
    }

    /// The shard that holds partition `vgp`.
    fn partition(&self, vgp: Vgp) -> Result<ShardId, Error> {
        self.direct().locate(self.space, &partition_start(vgp)?)
    }

    /// What `part` finds on `shard`; the inner error when asking again
    /// may do, with what to ask for.
    async fn ask<K>(&self, shard: ShardId, part: Part<K>, quota: Quota) -> Result<Asked<K>, Error> {
        let (keys, looks): (Vec<_>, Vec<_>) = part.into_iter().unzip();
        let call = Call::AsOf(AsOf::new(self.moment, looks).within(quota));
        let reply = self.direct().call(shard, call).await?;
        if let Reply::AsOf(found) = reply {
            return if found.len() == keys.len() {
                Ok(Ok(keys.into_iter().zip(found).collect()))
            } else {
                Err(unfit())
            };
        }
        Ok(Err((keys, self.waits(shard, Error::of(reply)).await?)))
    }

    /// `error`, for which `shard` answered nothing, when asking again may
    /// pass it.
    async fn waits(&self, shard: ShardId, error: Error) -> Result<Error, Error> {
        if let Error::Refused(abort) = error {
            return self.direct().refused(shard, abort).await;
        }
        if matches!(error, Error::Unsettled(Unsettled::Open { .. })) {
            return Ok(error);
        }
        misrouted(error)
    }
}
