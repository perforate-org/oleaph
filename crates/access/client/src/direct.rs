//! Commands that each touch one shard, without two phases: a read at the
//! newest version a shard's leader applied, a write batch, a script the
//! shard runs on the values its keys hold as it applies it, and a change
//! of one key that commits only if the key did not change since it was
//! read. Each write is one command in the shard's log, so it costs one
//! round of replication where a transaction across shards costs two.
//!
//! A write batch whose keys lie on several shards is committed as one
//! transaction across them, so it is still all or nothing.
//!
//! A read is not confirmed: it sees what the leader it asked had applied,
//! which a leader cut off from the others may not know is old. A change
//! reads the same way, but commits only if what it read is still the
//! newest, so it never acts on an old value.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::iter;
use std::sync::Arc;
use std::time::Duration;

use lara_graph::NodeLabel;
use oleaph_consensus::GivenUp;
use oleaph_graph::{
    Answer as GraphAnswer, Applied as GraphApplied, Ask, Change, EdgeIntents, Finding,
    GlobalVertexId, Opening, Refusal,
};
use oleaph_meta::Assurance;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{
    Abort, Access, Answer, AppName, Command, Deadline, Digest, Draft, End, Failure, Finished, Hit,
    Interpreted, KeyValue, KvOp, Metered, Order, Outcome, Parcel, Quota, Reads, Script, Settling,
    Shown, Span, Version, Window, WriteBatch,
};

pub use self::basis::{Basis, Errand, Fate, Returned, Tries, Unmade};
use self::fast::{Finishing, Sent};
pub use self::fetching::Fetches;
use self::fetching::Fetching;
pub use self::held::{Audited, Seats, Stake};
use self::newest::{Newest, fitting, unfit, whole};
use self::outcome::{called, committed, graphed, ran};
use self::removing::{Heard, Removing};
pub use self::snapshot::{Moment, Snapshot};
pub use self::watched::Watched;
use crate::across::glance::glance;
use crate::across::resolve::clear;
use crate::across::telling::caught_up_on;
use crate::across::{Across, Coordinator, Ending, Transacted, ahead, partition_start};
use crate::remote::{
    ASKED_PASSAGES, Answered, Call, Faced, Indexed, Indexing, Judging, MOST_JUDGED, Procedure,
    Quality, Query, Ranked, Ranking, Reply, Routed, Search, Slice, Slicing, Stopped, is_told,
};
use crate::shards::pauses::pauses;
use crate::shards::results::{Results, Work};
use crate::shards::untold::Changed;
use crate::shards::{Error, Shards};

/// What a change does to its key.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Next {
    /// Leaves it as it is, and writes nothing.
    Keep,
    /// Gives it this value.
    Put(Vec<u8>),
    /// Gives it this value, and another key of its shard one of its own.
    PutWith(Vec<u8>, KeyValue),
    /// Removes it.
    Delete,
}

/// The keys of one stretch of a space, as [`Direct::page`] reads
/// them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    entries: Vec<KeyValue>,
    next: Option<Vec<u8>>,
}

impl Page {
    /// The page `parcel` holds of what one shard holds of a span, whose
    /// `tail` other shards hold: a page with nothing when nothing is left
    /// on that shard, after which the tail starts.
    fn of(tail: Option<&Span>, parcel: Option<Parcel>) -> Self {
        let Some(parcel) = parcel else {
            return Self::new(Vec::new(), tail.map(|tail| tail.start().to_vec()));
        };
        let entries: Vec<KeyValue> = parcel
            .entries()
            .map(|(key, stored)| (key.to_vec(), stored.value().to_vec()))
            .collect();
        // The smallest key after the parcel's last.
        let next = [parcel.last(), &[0]].concat();
        Self::new(entries, Some(next))
    }

    /// A page of `entries`, in key order, after which the next starts at
    /// `next`, or none does.
    #[must_use]
    pub const fn new(entries: Vec<KeyValue>, next: Option<Vec<u8>>) -> Self {
        Self { entries, next }
    }

    /// Its entries, in key order, and where the next page starts, or
    /// `None` past the last key.
    #[must_use]
    pub fn into_parts(self) -> (Vec<KeyValue>, Option<Vec<u8>>) {
        (self.entries, self.next)
    }
}

/// How often a call across shards is run on results that are kept, before it
/// works them all out itself: one that another write came before each time.
const WITH_RESULTS: usize = 2;

/// The client as the issuer of commands that each touch one shard.
#[derive(Debug)]
pub struct Direct<'shards, S> {
    shards: &'shards S,
    quota: Quota,
    /// Where the results are kept of the calls that more than one shard's data
    /// go into, if anywhere.
    results: Option<&'shards Arc<dyn Results>>,
    /// What sends the HTTP requests that apps await, if anything does.
    fetches: Option<&'shards dyn Fetches>,
}

impl<S> Clone for Direct<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Direct<'_, S> {}

impl<'shards, S: Shards> Direct<'shards, S> {
    /// Commands on `shards`.
    #[must_use]
    pub const fn new(shards: &'shards S) -> Self {
        Self {
            shards,
            quota: Quota::MOST,
            results: None,
            fetches: None,
        }
    }

    /// The same, where a call of an app that only reads, and reads more than one
    /// shard, finds in `results` the results that are kept for other calls.
    #[must_use]
    pub const fn keeping(self, results: Option<&'shards Arc<dyn Results>>) -> Self {
        Self { results, ..self }
    }

    /// The same, where `fetches` sends the HTTP requests that a call of an app on
    /// one crash fault tolerant shard awaits the answers to: it fails at them
    /// anywhere else.
    #[must_use]
    pub const fn fetching(self, fetches: Option<&'shards dyn Fetches>) -> Self {
        Self { fetches, ..self }
    }

    /// The same, where a read of keys, sets or lists, or the answers of a
    /// script, may carry no more than `quota` of values: one that comes to
    /// more is refused with its size ([`Failure::TooMuch`]).
    #[must_use]
    pub const fn within(self, quota: Quota) -> Self {
        Self { quota, ..self }
    }

    /// The value of `key` of `space`, as of the newest version its
    /// shard's leader applied: in one round on a crash fault tolerant
    /// shard, and on a Byzantine fault tolerant one as one member proves
    /// it. Else a Byzantine fault tolerant shard's members agree on a
    /// version first.
    ///
    /// # Errors
    ///
    /// When no leader answered, or the shard kept refusing.
    pub async fn get(self, space: SpaceId, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        match self.shards.assurance(space) {
            Some(Assurance::Cft) => {}
            Some(Assurance::Bft | _) => {
                let shard = self.locate(space, key)?;
                if let Some([value]) = self.newest().proven(shard, key).await {
                    return Ok(value);
                }
                return Ok(self.read(space, key).await?.1);
            }
            None => return Err(Error::Unmapped(space)),
        }
        let mut values = self.newest().latest(space, &[key.to_vec()]).await?;
        Ok(values.pop().flatten())
    }

    /// The values of `keys` of `space`, in their order. The keys that
    /// one shard holds are read at one version of it, the newest its
    /// leader applied, in one round on a crash fault tolerant shard; keys
    /// on different shards at whatever version each had applied.
    ///
    /// # Errors
    ///
    /// [`Failure::TooMuch`] when they come to more than its quota
    /// ([`Direct::within`]), and as [`Direct::get`].
    pub async fn get_all(
        self,
        space: SpaceId,
        keys: &[Vec<u8>],
    ) -> Result<Vec<Option<Vec<u8>>>, Error> {
        match self.shards.assurance(space) {
            Some(Assurance::Cft) => self.newest().latest(space, keys).await,
            Some(Assurance::Bft | _) => self.versioned(space, keys).await,
            None => Err(Error::Unmapped(space)),
        }
    }

    /// [`Direct::get_all`] on a Byzantine fault tolerant space: again once
    /// one of the shards split meanwhile.
    async fn versioned(
        self,
        space: SpaceId,
        keys: &[Vec<u8>],
    ) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let mut pauses = pauses();
        loop {
            let error = match self.versioned_once(space, keys).await {
                Ok(values) => return Ok(values),
                Err(error) => misrouted(error)?,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// The values of `keys` of `space`, each shard's read at the version its
    /// leader names first.
    async fn versioned_once(
        self,
        space: SpaceId,
        keys: &[Vec<u8>],
    ) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let mut versions: BTreeMap<ShardId, (Shard, Version)> = BTreeMap::new();
        let mut values = self.quota.gather();
        let shards = keys
            .iter()
            .map(|key| self.locate(space, key))
            .collect::<Result<Vec<_>, _>>()?;
        for (key, shard) in keys.iter().zip(&shards) {
            let shard = *shard;
            let alone = shards.iter().filter(|other| **other == shard).count() == 1;
            if alone && let Some([value]) = self.newest().proven(shard, key).await {
                values.add(value.as_ref().map_or(0, Vec::len), || value);
                continue;
            }
            let value = if let Some((held, at)) = versions.get(&shard) {
                self.value(held, *at, key).await?
            } else {
                let there = keys.iter().zip(&shards).filter(|(_, on)| **on == shard);
                let there = there.map(|(wanted, _)| wanted.as_slice());
                let (held, at) = self.begin_on(shard, there).await?;
                let value = self.value(&held, at, key).await?;
                let _earlier = versions.insert(held.id(), (held, at));
                value
            };
            values.add(value.as_ref().map_or(0, Vec::len), || value);
        }
        values.all().map_err(unfit)
    }

    /// The newest values, within its quota.
    const fn newest(self) -> Newest<'shards, S> {
        Newest::new(self.shards, self.quota)
    }

    /// The entries of `space` from `start` on: about a megabyte of
    /// them, all from one shard, read at the newest version its leader
    /// applied, and where the next page starts.
    ///
    /// # Errors
    ///
    /// As [`Direct::get`].
    pub async fn page(self, space: SpaceId, start: &[u8]) -> Result<Page, Error> {
        let rest = Span::new(start, End::Unbounded).unwrap_or(Span::FULL);
        let mut pauses = pauses();
        loop {
            let shard = self.locate(space, start)?;
            let error = match self.page_on(shard, &rest).await {
                Ok(page) => return Ok(page),
                Err(error) => misrouted(error)?,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// [`Direct::page`] of the entries of `span` on `shard`.
    async fn page_on(self, shard: ShardId, span: &Span) -> Result<Page, Error> {
        let (held, at) = self.begin(shard, |changed| changed.meets(span)).await?;
        if !held.keys().contains(span.start()) {
            return Err(self.moved(held).await);
        }
        let Some((front, tail)) = held.keys().head(span) else {
            return Err(Error::Misrouted(Box::new(held)));
        };
        let reply = self
            .call(held.id(), Call::Parcel { at, span: front })
            .await?;
        let Reply::Parcel(parcel) = reply else {
            return Err(Error::of(reply));
        };
        Ok(Page::of(tail.as_ref(), parcel))
    }

    /// The passages of `space` that best match `search`, best first,
    /// ranked as `quality` says. Each shard's leader answers from the index
    /// its node keeps, in one round a shard, and the hits of all are merged
    /// by score. In a reranked search ([`Quality::Reranked`], or
    /// [`Quality::Declared`] in a space searchable as reranked), that
    /// node also reads the best of them to rank them. A judged search
    /// ([`Quality::Judged`], or declared likewise) then has a node that runs a judge order the best [`MOST_JUDGED`] of every
    /// shard's together, in one more round.
    ///
    /// # Errors
    ///
    /// As [`Direct::get`], [`Error::Unanswered`] when a shard's leader
    /// keeps no index of it (the space is not searchable, or the
    /// leader has not indexed it yet), [`Error::Failed`] when a reranked
    /// search meets a node that has no reranker, and [`Error::Unjudged`]
    /// when a judged one finds no judge.
    pub async fn search(
        self,
        space: SpaceId,
        search: &Search,
        quality: Quality,
    ) -> Result<Vec<Hit>, Error> {
        if let Some(depth) = quality.depth(self.shards.searchable(space)) {
            return self.found(space, &search.clone().at(depth)).await;
        }
        let candidates = self
            .found(space, &Search::new(search.query(), MOST_JUDGED))
            .await?;
        if candidates.is_empty() {
            return Ok(candidates);
        }
        let texts = candidates.iter().map(|hit| hit.text().to_owned()).collect();
        let placed = self
            .shards
            .judge(&Judging::new(search.query(), texts))
            .await
            .ok_or(Error::Unjudged)?;
        Ok(placed
            .iter()
            .take(usize::from(search.most()))
            .filter_map(|placed| {
                let hit = candidates.get(usize::from(placed.place()))?;
                Some(Hit::new(
                    hit.key().to_vec(),
                    hit.passage(),
                    hit.text().to_owned(),
                    u64::from(placed.score()),
                ))
            })
            .collect())
    }

    /// The passages of `space` that best match `search` in words and
    /// in meaning, best first: each shard's best, merged by score.
    async fn found(self, space: SpaceId, search: &Search) -> Result<Vec<Hit>, Error> {
        let mut hits = Vec::new();
        // A shard answers for all its keys at once, wherever they are.
        let mut asked = BTreeMap::<ShardId, Shard>::new();
        let mut rest = Some(Span::FULL);
        while let Some(left) = rest.take() {
            let shard = self.locate(space, left.start())?;
            let held = match asked.entry(shard) {
                Entry::Occupied(held) => held.into_mut(),
                Entry::Vacant(vacant) => {
                    let (held, found) = self.found_on(shard, search).await?;
                    hits.extend(found);
                    vacant.insert(held)
                }
            };
            let Some((_, after)) = held.keys().head(&left) else {
                return Err(Error::Misrouted(Box::new(held.clone())));
            };
            rest = after;
        }
        hits.sort_by_key(|hit| std::cmp::Reverse(hit.score()));
        hits.truncate(usize::from(search.most()));
        Ok(hits)
    }

    /// The passages of `shard` that best match `search`, and the shard as it
    /// was when it found them.
    async fn found_on(self, shard: ShardId, search: &Search) -> Result<(Shard, Vec<Hit>), Error> {
        let reply = self.call(shard, Call::Search(search.clone())).await?;
        let Reply::Found(held, found) = reply else {
            return Err(Error::of(reply));
        };
        Ok((held, found))
    }

    /// The answer to `question` from what `space` holds. On a crash
    /// fault tolerant space the leader of its first shard routes it
    /// first, among the procedures its apps say they have: to one that
    /// only reads, whose reply answers it ([`Answered::Called`]), or that
    /// needs more from the asker ([`Answered::NeedsInput`]). The call runs
    /// as any call of the app, checked as one. Otherwise, or when no
    /// procedure answers it, a search does: [`Answered::Passages`], the
    /// [`ASKED_PASSAGES`] best, ranked as `quality` says.
    ///
    /// # Errors
    ///
    /// As [`Direct::search`] and [`Direct::run_call`].
    pub async fn ask(
        self,
        space: SpaceId,
        question: &str,
        quality: Quality,
    ) -> Result<Answered, Error> {
        if self.shards.assurance(space) == Some(Assurance::Cft) {
            let route = Call::Route(question.to_owned());
            let reply = self.call_holder(space, &[], &route).await?;
            let Reply::Routed(routed) = reply else {
                return Err(Error::of(reply));
            };
            match routed {
                Routed::Call(chosen) => {
                    let called = self.run_call(space, &chosen.call()).await?;
                    return Ok(Answered::Called(chosen, called));
                }
                Routed::NeedsInput(asking) => return Ok(Answered::NeedsInput(asking)),
                Routed::Abstained => {}
            }
        }
        let search = Search::new(question, ASKED_PASSAGES);
        Ok(Answered::Passages(
            self.search(space, &search, quality).await?,
        ))
    }

    /// The procedures of `space`'s apps that only read, as their
    /// cards say them, which [`Direct::invoke`] calls: as the leader of
    /// its first shard reads them on a crash fault tolerant space,
    /// none on another, whose shards run no such procedures.
    ///
    /// # Errors
    ///
    /// As [`Direct::get`].
    pub async fn procedures(self, space: SpaceId) -> Result<Vec<Procedure>, Error> {
        if self.shards.assurance(space) != Some(Assurance::Cft) {
            return Ok(Vec::new());
        }
        let reply = self.call_holder(space, &[], &Call::Procedures).await?;
        let Reply::Procedures(procedures) = reply else {
            return Err(Error::of(reply));
        };
        Ok(procedures)
    }

    /// Calls the procedure `procedure` of `app` in `space`, one of
    /// [`Direct::procedures`], with the arguments `given` spells by name
    /// as its card's kinds read them: what it answers
    /// ([`Answered::Called`]), or which required arguments `given` left
    /// out or spelled wrong ([`Answered::NeedsInput`]). The call may only
    /// read, and runs as any call of the app, checked as one.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when the space has no such procedure, and as
    /// [`Direct::run_call`].
    pub async fn invoke(
        self,
        space: SpaceId,
        app: &AppName,
        procedure: &str,
        given: &BTreeMap<String, String>,
    ) -> Result<Answered, Error> {
        let procedures = self.procedures(space).await?;
        let Some(called) = procedures
            .iter()
            .find(|offered| offered.app() == app && offered.card().name() == procedure)
        else {
            return Err(Error::Failed(format!(
                "{app} has no procedure {procedure} that reads"
            )));
        };
        match called.given(|parameter| {
            given
                .get(parameter.name())
                .and_then(|text| parameter.kind().argument(text))
        }) {
            Routed::Call(chosen) => {
                let answer = self.run_call(space, &chosen.call()).await?;
                Ok(Answered::Called(chosen, answer))
            }
            Routed::NeedsInput(asking) => Ok(Answered::NeedsInput(asking)),
            Routed::Abstained => Err(Error::Failed(format!("{app} cannot call {procedure}"))),
        }
    }

    /// The entries of `span` of `space`, in key order, all at one
    /// version of the shard that holds them: the newest its leader
    /// applied, in one round on a crash fault tolerant shard. A Byzantine
    /// fault tolerant shard's members agree on a version first.
    ///
    /// # Errors
    ///
    /// [`Error::Misrouted`] when no one shard holds all of `span`, as when
    /// it runs past where its first key's shard ends, and as
    /// [`Direct::get`].
    pub async fn range(self, space: SpaceId, span: &Span) -> Result<Vec<KeyValue>, Error> {
        let mut pauses = pauses();
        loop {
            let shard = self.locate(space, span.start())?;
            let error = match self
                .window_on(space, shard, whole(self.quota, span.clone()))
                .await
            {
                Ok(entries) => return fitting(self.quota, entries),
                Err(error) => misrouted(error)?,
            };
            if let Error::Misrouted(held) = &error
                && matches!(held.keys().head(span), Some((_, Some(_))))
            {
                // It holds the start of the span and not the rest: asking
                // again gives no other answer.
                return Err(error);
            }
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// The entries `window` of `space` asks for, in its order: from one
    /// shard after another in that order, as [`Direct::range`] reads each,
    /// until it is full. Each shard's are at a version of its own.
    ///
    /// # Errors
    ///
    /// As [`Direct::get`].
    pub async fn window(self, space: SpaceId, window: &Window) -> Result<Vec<KeyValue>, Error> {
        let (order, mut limit) = (window.order(), window.limit());
        let mut entries = Vec::new();
        let mut rest = Some(window.span().clone());
        let mut pauses = pauses();
        while let Some(left) = rest.take().filter(|_| !limit.is_reached()) {
            let (piece, shard) = self.first_part(space, &left, order)?;
            let asked = Window::new(piece.clone(), order, limit);
            let error = match self.window_on(space, shard, asked).await {
                Ok(found) => {
                    limit = found
                        .iter()
                        .fold(limit, |room, (key, value)| room.after(key, value));
                    entries.extend(found);
                    rest = piece.beyond(&left, order);
                    continue;
                }
                Err(error) => misrouted(error)?,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
            rest = Some(left);
        }
        Ok(entries)
    }

    /// The part of `span` of `space` that comes first in `order` of
    /// those one shard holds, with that shard.
    fn first_part(
        self,
        space: SpaceId,
        span: &Span,
        order: Order,
    ) -> Result<(Span, ShardId), Error> {
        let mut parts = self.shards.parts(space, span).into_iter();
        let first = match order {
            Order::Ascending => parts.next(),
            Order::Descending => parts.next_back(),
        };
        first.ok_or(Error::Unmapped(space))
    }

    /// The entries `window` of `space` asks for, all on `shard`: at the
    /// newest version its leader applied, in one round on a crash fault
    /// tolerant shard, and otherwise at one its members agree on first.
    async fn window_on(
        self,
        space: SpaceId,
        shard: ShardId,
        window: Window,
    ) -> Result<Vec<KeyValue>, Error> {
        let reply = match self.shards.assurance(space) {
            Some(Assurance::Cft) => self.call(shard, Call::LatestRange(window)).await?,
            Some(Assurance::Bft | _) => {
                let begun = self.begin(shard, |changed| changed.meets(window.span()));
                let (held, at) = begun.await?;
                self.call(held.id(), Call::Scan { at, window }).await?
            }
            None => return Err(Error::Unmapped(space)),
        };
        if let Reply::Entries(entries) = reply {
            Ok(entries)
        } else {
            Err(Error::of(reply))
        }
    }

    /// What `slicing` finds in `span` of `space`, as of the newest version the
    /// leader of the shard that holds the span applied, in one round.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] unless the shard is crash fault tolerant, and as
    /// [`Direct::range`].
    pub async fn slice(
        self,
        space: SpaceId,
        span: &Span,
        slicing: &Slicing,
    ) -> Result<Slice, Error> {
        if self.shards.assurance(space) != Some(Assurance::Cft) {
            return Err(Error::Failed(
                "one member cannot vouch for a slice".to_owned(),
            ));
        }
        let call = Call::LatestSlice(span.clone(), slicing.clone());
        let reply = self.call_holder(space, span.start(), &call).await?;
        let Reply::Slice(slice) = reply else {
            return Err(Error::of(reply));
        };
        Ok(slice)
    }

    /// What `ranking` finds in its sorted set of `space`, as of one
    /// version of the shard that holds it: the newest its leader applied,
    /// in one round on a crash fault tolerant shard, where the leader
    /// counts down its tree. A Byzantine fault tolerant shard's members
    /// agree on a version first, and the set is read whole and counted.
    ///
    /// # Errors
    ///
    /// As [`Direct::range`].
    pub async fn rank(self, space: SpaceId, ranking: &Ranking) -> Result<Ranked, Error> {
        let mut pauses = pauses();
        loop {
            let shard = self.locate(space, ranking.key())?;
            let reply = match self.shards.assurance(space) {
                Some(Assurance::Cft) => {
                    self.call(
                        shard,
                        Call::LatestRanking(ranking.clone().within(self.quota)),
                    )
                    .await?
                }
                Some(Assurance::Bft | _) => self.rank_agreed(shard, ranking).await?,
                None => return Err(Error::Unmapped(space)),
            };
            let error = if let Reply::Ranked(ranked) = reply {
                return match ranked {
                    Ranked::TooMuch(bytes) => Err(unfit(Failure::TooMuch(bytes))),
                    found @ (Ranked::Refused(_)
                    | Ranked::Window(_)
                    | Ranked::Count(_)
                    | Ranked::Rank(_)) => Ok(found),
                };
            } else {
                misrouted(Error::of(reply))?
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// What `ranking` finds on the Byzantine fault tolerant `shard`: the
    /// set read whole at a version its members agree on, and counted.
    async fn rank_agreed(self, shard: ShardId, ranking: &Ranking) -> Result<Reply, Error> {
        Ok(match self.agreed(shard, ranking.span()).await? {
            Ok(entries) => {
                let Ok(ranked) = ranking.read(&entries);
                Reply::Ranked(ranked)
            }
            Err(reply) => reply,
        })
    }

    /// The entries from `start` to before `end` on the Byzantine fault
    /// tolerant `shard`, read whole at a version its members agree on: or
    /// the reply that came instead.
    async fn agreed(
        self,
        shard: ShardId,
        (start, end): (Vec<u8>, Vec<u8>),
    ) -> Result<Result<BTreeMap<Vec<u8>, Vec<u8>>, Reply>, Error> {
        let span = Span::new(start, End::Before(end)).ok_or(Error::Scattered)?;
        let (held, at) = self.begin(shard, |changed| changed.meets(&span)).await?;
        let window = whole(self.quota, span);
        let reply = self.call(held.id(), Call::Scan { at, window }).await?;
        let Reply::Entries(entries) = reply else {
            return Ok(Err(reply));
        };
        Ok(Ok(fitting(self.quota, entries)?.into_iter().collect()))
    }

    /// What `indexing` finds in its list of `space`, as of one
    /// version of the shard that holds it, as [`Direct::rank`] reads a
    /// sorted set.
    ///
    /// # Errors
    ///
    /// As [`Direct::range`].
    pub async fn index(self, space: SpaceId, indexing: &Indexing) -> Result<Indexed, Error> {
        let mut pauses = pauses();
        loop {
            let shard = self.locate(space, indexing.key())?;
            let reply = match self.shards.assurance(space) {
                Some(Assurance::Cft) => {
                    self.call(
                        shard,
                        Call::LatestIndexing(indexing.clone().within(self.quota)),
                    )
                    .await?
                }
                Some(Assurance::Bft | _) => self.index_agreed(shard, indexing).await?,
                None => return Err(Error::Unmapped(space)),
            };
            let error = if let Reply::Indexed(indexed) = reply {
                return match indexed {
                    Indexed::TooMuch(bytes) => Err(unfit(Failure::TooMuch(bytes))),
                    found @ (Indexed::Refused(_) | Indexed::Window { .. }) => Ok(found),
                };
            } else {
                misrouted(Error::of(reply))?
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// What `ask` finds in the graph of `space`, as the shard that holds
    /// the vertex's partition applied it last: on a Byzantine fault tolerant
    /// shard, as enough of its members answer alike. Why the graph read
    /// nothing, as a refusal.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when the vertex's partition is none that may be, and as
    /// [`Direct::range`].
    pub async fn read_graph<A: Ask>(
        self,
        space: SpaceId,
        ask: A,
    ) -> Result<Result<A::Found, Refusal>, Error> {
        let read = ask.read();
        let start = partition_start(read.vgp())?;
        let call = Call::LatestGraph(read);
        let reply = self.call_holder(space, &start, &call).await?;
        let Reply::Graph(finding) = reply else {
            return Err(Error::of(reply));
        };
        answer_to::<A>(finding)
    }

    /// What `indexing` finds on the Byzantine fault tolerant `shard`: the
    /// list read whole at a version its members agree on, and counted.
    async fn index_agreed(self, shard: ShardId, indexing: &Indexing) -> Result<Reply, Error> {
        Ok(match self.agreed(shard, indexing.span()).await? {
            Ok(entries) => {
                let Ok(indexed) = indexing.read(&entries);
                Reply::Indexed(indexed)
            }
            Err(reply) => reply,
        })
    }

    /// Applies `batch` to `space`: as one command when one shard
    /// holds all its keys, otherwise as one transaction across the shards
    /// that do. The version it applied at on the shard that decided.
    ///
    /// # Errors
    ///
    /// [`Error::Uncertain`] when it may or may not have applied, and as
    /// [`Direct::get`].
    pub async fn write(self, space: SpaceId, batch: WriteBatch) -> Result<Version, Error> {
        let mut pauses = pauses();
        let keys = || batch.ops().iter().map(KvOp::key);
        loop {
            let Some(shard) = self.one_shard(space, keys())? else {
                return self.across(space, &batch).await;
            };
            let error = match self
                .propose(shard, Command::Kv(batch.clone()), committed)
                .await
            {
                Ok(Ok(version)) => return Ok(version),
                Ok(Err(abort)) => self.refused(shard, abort).await?,
                Err(error) => misrouted(error)?,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// Applies `batch` to `space`, as [`Direct::write`] does, without
    /// telling the version: so a batch that only sets or removes keys,
    /// none for a while, on one shard of a space that takes writes on
    /// the fast path, takes one round trip where it would take two.
    ///
    /// # Errors
    ///
    /// As [`Direct::write`]. A write on the fast path that did not apply
    /// is [`Error::Uncertain`]: a new leader may still take it back.
    pub async fn store(self, space: SpaceId, batch: WriteBatch) -> Result<(), Error> {
        if batch.lasts()
            && let Some(shard) = self.one_shard(space, batch.ops().iter().map(KvOp::key))?
            && let Some(write) = self.shards.fast(shard)
        {
            let finishing = Finishing::new(self.shards, shard, write);
            let sent = finishing.send(&batch).await;
            match self.settle((shard, &finishing), &batch, sent).await {
                // It changed nothing, and the shard never holds its keys
                // again: it may go as any write now. Whether the shard
                // took the writes it names as given up on is not told.
                Ok(Settled::Elsewhere) => {}
                Err(Error::Uncertain) => return Err(Error::Uncertain),
                settled => {
                    finishing.applied();
                    return settled.map(drop);
                }
            }
        }
        self.write(space, batch).await.map(drop)
    }

    /// Settles `write` on `shard`, which came to `sent`: asks
    /// its leader again, with the same id, until it applied.
    async fn settle(
        self,
        (shard, write): (ShardId, &Finishing<'_, S>),
        batch: &WriteBatch,
        mut sent: Sent,
    ) -> Result<Settled, Error> {
        let mut pauses = pauses();
        loop {
            let pauses_first = match sent {
                Sent::Done | Sent::Applied(Outcome::Committed(_)) => return Ok(Settled::Applied),
                Sent::Misrouted(_) => return Ok(Settled::Elsewhere),
                // Its gateway gave up on it, or the leader dropped it: it
                // never applies.
                Sent::Applied(Outcome::Aborted(Abort::Withheld)) => {
                    return Err(Error::Refused(Abort::Withheld));
                }
                // It changed nothing, and applies if it comes again, once
                // what refused it may have passed.
                Sent::Applied(Outcome::Aborted(abort)) => self
                    .refused(shard, abort)
                    .await
                    .map_err(|_| Error::Uncertain)
                    .map(|_| Pause::First)?,
                Sent::Applied(other) => return Err(Error::of(Reply::Applied(other))),
                Sent::Unsure => Pause::None,
            };
            let pause = pauses.next().ok_or(Error::Uncertain)?;
            if pauses_first == Pause::First {
                self.shards.pause(pause).await;
            }
            sent = write.settle(batch).await;
        }
    }

    /// `keys` of `space`, watched for a script to run while they stand
    /// ([`Direct::run_watching`]), as Redis `WATCH` does: at the newest
    /// version the leader of their shard applied, so that a write to one after this call, or
    /// one this caller saw before it, cannot stand behind it. One round
    /// trip.
    ///
    /// # Errors
    ///
    /// [`Error::Scattered`] when the keys lie on several shards, and as
    /// [`Direct::get`].
    pub async fn watch(self, space: SpaceId, keys: &[Vec<u8>]) -> Result<Watched, Error> {
        let Some(assurance) = self.shards.assurance(space) else {
            return Err(Error::Unmapped(space));
        };
        let mut pauses = pauses();
        loop {
            let Some(shard) = self.one_shard(space, keys.iter().map(Vec::as_slice))? else {
                return Err(Error::Scattered);
            };
            let error = match self.watch_on(shard, keys, assurance).await? {
                Ok(at) => return Ok(Watched::new(shard, at, keys.iter().cloned())),
                Err(error) => error,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// The value `key` of `space` holds, and the key watched as it was
    /// read, for a script to run while that value stands
    /// ([`Direct::run_watching`]): [`Direct::watch`] and [`Direct::get`] in
    /// one, so that a caller decides on the value in its own time. One
    /// round trip on a crash fault tolerant shard, two on another.
    ///
    /// # Errors
    ///
    /// As [`Direct::get`].
    pub async fn look(
        self,
        space: SpaceId,
        key: &[u8],
    ) -> Result<(Option<Vec<u8>>, Watched), Error> {
        let ((shard, at), value) = self.read(space, key).await?;
        Ok((value, Watched::new(shard, at, [key.to_vec()])))
    }

    /// The version `keys` are watched at on `shard`, or the error to try
    /// again after: one round trip.
    async fn watch_on(
        self,
        shard: ShardId,
        keys: &[Vec<u8>],
        assurance: Assurance,
    ) -> Result<Result<Version, Error>, Error> {
        if assurance == Assurance::Cft {
            // The leader reads the keys, so it says whether it holds them,
            // as a version alone would not.
            let reply = self
                .call(shard, Call::Latest(keys.to_vec(), self.quota))
                .await?;
            let Reply::Values(at, _) = reply else {
                return misrouted(Error::of(reply)).map(Err);
            };
            return Ok(Ok(at));
        }
        match self.begin_on(shard, keys.iter().map(Vec::as_slice)).await {
            Ok((_, at)) => Ok(Ok(at)),
            Err(error) => misrouted(error).map(Err),
        }
    }

    /// Returns once one of `keys` of `space` holds a value, or once
    /// about `within` passed, whichever comes first: what a caller blocked
    /// on empty keys waits for before it looks again. The leader of a
    /// crash fault tolerant shard keeps it waiting until a write to the
    /// keys; on another it waits a tenth of a second at most.
    ///
    /// # Errors
    ///
    /// [`Error::Scattered`] when the keys lie on several shards, and as
    /// [`Direct::get`].
    pub async fn wait(
        self,
        space: SpaceId,
        keys: &[Vec<u8>],
        within: Duration,
    ) -> Result<(), Error> {
        match self.shards.assurance(space) {
            Some(Assurance::Cft) => {}
            Some(Assurance::Bft | _) => {
                self.shards.pause(within.min(LOOK_AGAIN)).await;
                return Ok(());
            }
            None => return Err(Error::Unmapped(space)),
        }
        let mut pauses = pauses();
        loop {
            let Some(shard) = self.one_shard(space, keys.iter().map(Vec::as_slice))? else {
                return Err(Error::Scattered);
            };
            let call = Call::Await {
                keys: keys.to_vec(),
                within,
            };
            let reply = self.call(shard, call).await?;
            if let Reply::Values(..) = reply {
                return Ok(());
            }
            let error = misrouted(Error::of(reply))?;
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// Runs `script` on `space`, on the shard that holds all its keys,
    /// as one command: the shard runs its operations as it applies it, on
    /// the values the keys hold then, so it takes one round trip and one
    /// round of replication. What each operation answered, in order.
    ///
    /// # Errors
    ///
    /// [`Error::Scattered`] when the keys it acts on lie on several shards,
    /// [`Error::Refused`] with [`Abort::Failed`] when an operation could not
    /// run on what its key held, and as [`Direct::write`].
    pub async fn run(self, space: SpaceId, script: Script) -> Result<Vec<Answer>, Error> {
        self.run_on(space, script, None).await
    }

    /// Runs `script` as [`Direct::run`] does, but only while `watched`
    /// stands: while none of its keys was written since, and they lie on
    /// the shard they were watched on.
    ///
    /// # Errors
    ///
    /// One that [`Error::is_outdated`] when `watched` does not stand,
    /// [`Error::Scattered`] also when its keys and the script's lie on
    /// several shards, and as [`Direct::run`].
    pub async fn run_watching(
        self,
        space: SpaceId,
        script: Script,
        watched: Watched,
    ) -> Result<Vec<Answer>, Error> {
        self.run_on(space, script, Some(watched)).await
    }

    /// Runs `script` where its keys are, while `watched` stands, if any is.
    async fn run_on(
        self,
        space: SpaceId,
        script: Script,
        watched: Option<Watched>,
    ) -> Result<Vec<Answer>, Error> {
        let script = script.within(self.quota);
        let mut pauses = pauses();
        loop {
            let keys = watched.iter().flat_map(Watched::keys).chain(script.keys());
            let Some(shard) = self.one_shard(space, keys)? else {
                return Err(Error::Scattered);
            };
            let script = match &watched {
                Some(watched) => script.clone().watching(watched.on(shard)?),
                None => script.clone(),
            };
            let error = match self.propose(shard, Command::Script(script), ran).await {
                Ok(Ok(answers)) => return Ok(answers),
                Ok(Err(abort)) => self.refused(shard, abort).await?,
                Err(error) => misrouted(error)?,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// Applies `change` to the graph of `space`: as one command, on the
    /// shard that holds the partitions it changes, or, an edge between
    /// two, as a transaction across them. What the graph answered, a
    /// refusal among them.
    ///
    /// A vertex to remove goes with every edge at it, in one transaction
    /// when they lead to other shards. One with more than
    /// [`MOST_EDGES`](oleaph_graph::MOST_EDGES) loses some first, in
    /// transactions of their own: cut short there, it is left with the
    /// rest, to be removed again.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when a partition is none that may be, and as
    /// [`Direct::write`].
    pub async fn change_graph(self, space: SpaceId, change: Change) -> Result<GraphAnswer, Error> {
        let starts = change
            .vgps()
            .map(partition_start)
            .collect::<Result<Vec<_>, _>>()?;
        let mut pauses = pauses();
        loop {
            let on = self.one_shard(space, starts.iter().map(<[u8; 6]>::as_slice))?;
            let error = if let Some(shard) = on {
                let command = Command::Graph(change.clone());
                match self.propose(shard, command, graphed).await {
                    Ok(Ok(answer)) => return self.finish(space, answer).await,
                    Ok(Err(abort)) => self.refused(shard, abort).await?,
                    Err(error) => misrouted(error)?,
                }
            } else {
                let edge = change.intent().ok_or(Error::Scattered)?;
                let made = self.change_edges(space, &edge.into()).await?;
                return Ok(made.map(|()| edge).into());
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// Hands `mailed` to the shard of `space` that awaits it, unless none
    /// does any more: an app's handler is run on it.
    ///
    /// # Errors
    ///
    /// When the shard may not have taken it, or cannot now.
    pub async fn hand_back(
        self,
        space: SpaceId,
        mailed: &oleaph_storage::Mailed,
    ) -> Result<(), Error> {
        let mut pauses = pauses();
        loop {
            let shard = self.locate(space, mailed.home())?;
            let command = Command::Mailed(mailed.clone());
            let error = match self.propose(shard, command, Ok).await {
                Ok(Ok(_) | Err(Abort::Unawaited)) => return Ok(()),
                Ok(Err(abort)) => self.refused(shard, abort).await?,
                Err(error) => misrouted(error)?,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// Makes `changes` to the graph of `space`, all of them or none, in
    /// one transaction: that it did, or why the graph refused one of them.
    ///
    /// Many edges added so take far less than each on its own: a shard is
    /// asked once for all of its, and adds them together.
    ///
    /// # Errors
    ///
    /// As [`Direct::change_graph`]: notably [`Error::Uncertain`] when no
    /// shard told in time whether they were made, all of them, or not.
    pub async fn change_edges(
        self,
        space: SpaceId,
        changes: &EdgeIntents,
    ) -> Result<Result<(), Refusal>, Error> {
        let mut pauses = pauses();
        loop {
            let mut across = Coordinator::new(self.shards).begin(space);
            let settled = match across.draw_in(space, changes).await {
                Ok(()) => across.settle_graph().await,
                Err(error) => Err(error),
            };
            let error = match settled {
                Ok(Ok(made)) => return Ok(made),
                Ok(Err(error)) => error,
                Err(error) => misrouted(error)?,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// Adds a vertex with `labels` to the graph of `space`, near
    /// `neighbors`, the vertices its edges will lead to or from: the vertex,
    /// or why the graph took none. It takes one command, as
    /// [`Direct::change_graph`].
    ///
    /// Edges inside a partition are the cheapest, and ones between shards
    /// take a transaction. So it goes to the shard that holds the most of
    /// `neighbors`, which picks among their partitions there by how many
    /// each holds and how full it is ([`Place`](oleaph_graph::Place)).
    /// Without neighbors it goes anywhere.
    ///
    /// # Errors
    ///
    /// As [`Direct::change_graph`].
    pub async fn add_vertex(
        self,
        space: SpaceId,
        labels: &[NodeLabel],
        neighbors: &[GlobalVertexId],
    ) -> Result<Result<GlobalVertexId, Refusal>, Error> {
        let anywhere = basis::placing::draw(self.shards);
        let mut pauses = pauses();
        loop {
            let drawn = (anywhere, Opening::One);
            let (shard, place) = basis::placing::place(self.shards, space, neighbors, drawn)?;
            let labels = labels.to_vec();
            let command = Command::Graph(Change::PlaceNode { place, labels });
            let error = match self.propose(shard, command, graphed).await {
                Ok(Ok(GraphAnswer::Applied(GraphApplied::Added(vertex)))) => return Ok(Ok(vertex)),
                Ok(Ok(GraphAnswer::Refused(refusal))) => return Ok(Err(refusal)),
                Ok(Ok(other)) => return Err(Error::Failed(format!("not a vertex: {other:?}"))),
                Ok(Err(abort)) => self.refused(shard, abort).await?,
                Err(error) => misrouted(error)?,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// Does what `answer`, of one shard to a change to the graph of
    /// `space`, leaves to do: it cannot remove a vertex alone whose
    /// edges lead elsewhere, or are too many. What the graph answers in the
    /// end.
    async fn finish(self, space: SpaceId, answer: GraphAnswer) -> Result<GraphAnswer, Error> {
        let Some(mut removing) = Removing::after(answer) else {
            return Ok(answer);
        };
        let mut pauses = pauses();
        loop {
            let edges = match self.read_graph(space, removing.read()).await? {
                Ok(edges) => edges,
                Err(refusal) => return Ok(GraphAnswer::Refused(refusal)),
            };
            let mut across = Coordinator::new(self.shards).begin(space);
            let settled = match removing.change(&mut across, space, &edges).await {
                Ok(()) => across.settle_graph().await,
                Err(error) => Err(error),
            };
            let error = match settled {
                Ok(Ok(changed)) => match removing.hear(&edges, changed) {
                    Heard::Done(last) => return Ok(last),
                    Heard::Further => {
                        pauses = crate::shards::pauses::pauses();
                        continue;
                    }
                    Heard::Stale => Error::Contended,
                },
                Ok(Err(error)) => error,
                Err(error) => misrouted(error)?,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// Runs `call`, a script of another language, on `space`, on the shard
    /// that holds its slot or, for a Wasm procedure, the keys it declares, as
    /// one command: every replica runs it as it applies it. Whether it ended
    /// well, and what it replied, in its interpreter's form.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with [`Abort::Unscripted`] when the shard holds
    /// no body of its digest and it carries none: send it again with the
    /// body; with [`Abort::Undeclared`] when it touched a key of no name
    /// or prefix it declares; [`Error::Failed`] for a script on a
    /// Byzantine fault tolerant space, whose shards run only the apps
    /// they installed, or when the keys a call by digest may touch lie on
    /// more than one shard. A call of an app whose keys do runs ahead in a
    /// transaction across them: here ([`Across::run_in`]), or, on a
    /// Byzantine fault tolerant space, at the members of one of them,
    /// each shard then running it again itself; as many times as writes to
    /// what it read come first: [`Error::Contended`] when they always do;
    /// and as [`Direct::write`]. One that delivers a message runs once: the
    /// shard of its first key answers any later delivery as the first.
    pub async fn run_call(
        self,
        space: SpaceId,
        call: &oleaph_storage::Call,
    ) -> Result<Interpreted, Error> {
        let ran = self.run_metered(space, call, Reads::Agreed).await?;
        Ok(ran.into_reply())
    }

    /// Runs `call` as [`Direct::run_call`] does: what it replied, and the fuel
    /// it burned. One of an app that only reads a Byzantine fault tolerant
    /// space is answered as `reads` says: [`Reads::OneNode`] is for a client in
    /// a node, and any other has the members agree all the same.
    ///
    /// # Errors
    ///
    /// Those of [`Direct::run_call`].
    pub async fn run_metered(
        self,
        space: SpaceId,
        call: &oleaph_storage::Call,
        reads: Reads,
    ) -> Result<Metered, Error> {
        let (ran, _at) = self.run_told(space, call, reads).await?;
        Ok(ran)
    }

    /// Runs `call`, which delivers a message, as [`Direct::run_call`] does:
    /// what it replied, and what the clock of the shard of its first key
    /// showed then or later.
    ///
    /// # Errors
    ///
    /// Those of [`Direct::run_call`], and [`Error::Uncertain`] when that
    /// shard does not tell: another delivery comes to the same.
    pub async fn run_seen(
        self,
        space: SpaceId,
        call: &oleaph_storage::Call,
    ) -> Result<(Interpreted, Deadline), Error> {
        let (ran, at) = self.run_told(space, call, Reads::Agreed).await?;
        if let Some(at) = at {
            return Ok((ran.into_reply(), at));
        }
        let told = self.recall(space, call).await?;
        let (recalled, then) = told.ok_or(Error::Uncertain)?;
        Ok((recalled.into_reply(), then))
    }

    /// Runs `call` as [`Direct::run_call`] does: what it came to, and what
    /// the clock of the shard that ran it showed then, when one shard did.
    async fn run_told(
        self,
        space: SpaceId,
        call: &oleaph_storage::Call,
        reads: Reads,
    ) -> Result<(Metered, Option<Deadline>), Error> {
        // A Byzantine fault tolerant shard's members hold the bodies of
        // the apps it has installed, and run no other.
        if self.shards.assurance(space) != Some(Assurance::Cft) && call.app_name().is_none() {
            return Err(Error::Failed(
                "scripts of another language run on crash fault tolerant spaces".to_owned(),
            ));
        }
        let key = call.home();
        // No shard runs it alone, and asking one first would cost a write
        // that comes to nothing.
        let held = self.shards.located(space, &key);
        if call.app_name().is_some() && held.is_some_and(|held| overlaps(call, &key, &held)) {
            return Ok((self.run_across(space, call).await?, None));
        }
        // One that only reads takes no place in the shard's blocks.
        if self.shards.assurance(space) != Some(Assurance::Cft)
            && call.access() == Access::Read
            && is_told(call)
        {
            return Ok((self.query(space, call, reads).await?, None));
        }
        let fetches = self.fetches.filter(|_| {
            call.app_name().is_some() && self.shards.assurance(space) == Some(Assurance::Cft)
        });
        let mut fetching = fetches.map(|fetches| {
            // It has to draw the same each time it is made.
            let hash = self.shards.next_txn().get().to_le_bytes();
            let call = call.clone().told_apart(hash);
            Fetching::new(fetches, call, self.shards.now())
        });
        let mut pauses = pauses();
        loop {
            let shard = self.locate(space, &key)?;
            let reply = match &mut fetching {
                Some(fetching) => self.fetched(shard, fetching).await?,
                None => self.proposed(shard, Command::Call(call.clone())).await?,
            };
            let error = match settled(reply, called) {
                Ok(Ok((ran, at))) => return Ok((ran, Some(at.moment()))),
                Ok(Err(abort)) if strays(call, &abort) => {
                    return Ok((self.run_across(space, call).await?, None));
                }
                Ok(Err(abort)) => self.refused(shard, abort).await?,
                Err(Error::Contended) if !is_late(fetching.as_ref(), self.shards.now()) => {
                    Error::Contended
                }
                Err(error) => misrouted(error)?,
            };
            if spans(call, &key, &error) {
                return Ok((self.run_across(space, call).await?, None));
            }
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// What the leader of `shard` replies to the call that `fetching` makes, as
    /// often as it stops for the answers to requests, which are sent.
    async fn fetched(self, shard: ShardId, fetching: &mut Fetching<'_>) -> Result<Reply, Error> {
        loop {
            let reply = self.proposed(shard, Command::Call(fetching.call())).await?;
            let Reply::Stopped(Stopped::Wants(wanted)) = reply else {
                return Ok(fetching.whole(reply));
            };
            if let Err(refused) = fetching.send(self.shards, &wanted).await {
                return Ok(fetching.whole(Reply::Applied(refused)));
            }
        }
    }

    /// Runs `call` of an app, which only reads, on a Byzantine fault
    /// tolerant shard of `space`: its members agree on a version, and
    /// on what the call replies as of it.
    async fn query(
        self,
        space: SpaceId,
        call: &oleaph_storage::Call,
        reads: Reads,
    ) -> Result<Metered, Error> {
        let key = call.home();
        let mut pauses = pauses();
        loop {
            let shard = self.locate(space, &key)?;
            let meets = |changed: &Changed| changed.meets_call(call);
            caught_up_on(self.shards, shard, meets).await;
            // The committee vouches for a state a little later than its
            // members apply it. A replica beside the client tells of the
            // newest at once, and the members agree on what it is, or it
            // answers alone.
            let told = match self.shards.applied(shard).await {
                Some(newest) => self.replied(&newest, call, reads).await.ok(),
                None => None,
            };
            let reply = if let Some(reply) = told {
                reply
            } else {
                let begun = self.begin(shard, meets).await?;
                self.replied(&begun, call, Reads::Agreed).await?
            };
            let error = if let Reply::Applied(Outcome::Called { reply, burned, .. }) = reply {
                return Ok(Metered::new(reply, burned));
            } else if let Reply::Applied(Outcome::Aborted(abort)) = reply {
                Error::Refused(abort)
            } else {
                Error::of(reply)
            };
            let beyond = matches!(&error, Error::Refused(abort) if strays(call, abort));
            if beyond || spans(call, &key, &error) {
                return self.run_across(space, call).await;
            }
            let retried = misrouted(error)?;
            let Some(pause) = pauses.next() else {
                return Err(retried);
            };
            self.shards.pause(pause).await;
        }
    }

    /// What the members of the shard `held` agree that `call` of an app, which
    /// only reads, comes to as of version `at`, or what the node this client
    /// runs in says, as `reads` has it.
    async fn replied(
        self,
        (held, at): &(Shard, Version),
        call: &oleaph_storage::Call,
        reads: Reads,
    ) -> Result<Reply, Error> {
        let query = Query::new(*at, self.shards.now(), call.clone())
            .ok_or_else(|| Error::Failed("the call is no app's".to_owned()))?;
        let query = Call::Query(Box::new(query));
        if reads == Reads::OneNode
            && let Some(reply) = self.shards.alone(held.id(), &query).await
        {
            return Ok(reply);
        }
        self.call(held.id(), query).await
    }

    /// The digest of the body of the version `shown` of an app that the
    /// shards of `space` keep, and how it meets the web, as they tell.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with [`Abort::Uninstalled`] when they keep none,
    /// and as [`Direct::get`].
    pub async fn face(self, space: SpaceId, shown: &Shown) -> Result<(Digest, Faced), Error> {
        let face = Call::Face(shown.clone());
        let reply = self.call_holder(space, &[], &face).await?;
        if let Reply::Face(digest, faced) = reply {
            Ok((digest, faced))
        } else {
            Err(Error::of(reply))
        }
    }

    /// Works out the result of `work`: it, and the fuel that took; `None` when
    /// there is none that others may have too, or something else was in the way.
    ///
    /// It commits as any call does that only reads, so the shards find out
    /// whether the app may read what it did.
    pub async fn draw(self, work: &Work) -> Option<(Arc<[u8]>, u64)> {
        let coordinator = Coordinator::new(self.shards);
        let asked = (work.call(), Settling::default());
        let here = ahead::Place::Here(Box::new(work.kept().clone()), None);
        let ran = ahead::run(coordinator, work.space(), asked, here).await;
        let Ok(Ok((came, Ending::Out(Transacted::Committed(_))))) = ran else {
            return None;
        };
        let burned = came.burned();
        let Interpreted::Replied(result) = came.into_reply() else {
            return None;
        };
        Some((result.into(), burned))
    }

    /// Runs `call` of an app, whose keys lie on more than one shard, ahead in a
    /// transaction across them, and commits what it wrote: what it
    /// replied. A transaction that a write to a key it read came before
    /// runs again, on the new value; and one that another took the number of a
    /// vertex from, with its vertices elsewhere.
    ///
    /// No one shard gives it its place among the others, so here it is
    /// [told apart](oleaph_storage::Call::told_apart), once for every run.
    async fn run_across(
        self,
        space: SpaceId,
        call: &oleaph_storage::Call,
    ) -> Result<Metered, Error> {
        let Some(app) = call.app_name() else {
            return Err(Error::Failed(
                "the keys the call may touch lie on more than one shard".to_owned(),
            ));
        };
        let told;
        let call = if call.is_like_another() {
            let hash = self.shards.next_txn().get().to_le_bytes();
            told = call.clone().told_apart(hash);
            &told
        } else {
            call
        };
        let kept = || {
            let installed = self.shards.installed(space, app);
            let (release, allowance) = installed
                .and_then(|(kept, allowance)| {
                    Some((kept.release(call.edition(), || call.person())?, allowance))
                })
                .ok_or(Error::Refused(Abort::Uninstalled))?;
            let body = oleaph_storage::module(release.digest());
            Ok(oleaph_storage::Kept::installed(body, allowance, release))
        };
        let barred = self.shards.paused(space, app);
        if let Some(until) = call.paused(&barred, self.shards.now()) {
            return Err(Error::Refused(Abort::Paused(until)));
        }
        let mut settling = self.shards.settling(None);
        let mut pauses = pauses();
        // One whose results change all the while does without in the end.
        let mut results = iter::repeat_n(self.results, WITH_RESULTS);
        loop {
            let coordinator = Coordinator::new(self.shards);
            let place = self.place((space, call), kept, results.next().flatten())?;
            let ran = ahead::run(coordinator, space, (call, settling), place).await;
            let error = match ran {
                Ok(Ok((ran, Ending::Out(Transacted::Committed(_))))) => return Ok(ran),
                Ok(Ok((_, Ending::Out(Transacted::Aborted)))) => Error::Contended,
                Ok(Ok((_, Ending::Out(Transacted::Rejected)))) => {
                    return Err(Error::TooLarge);
                }
                Ok(Ok((_, Ending::Out(Transacted::Barred(why))))) => {
                    return Err(Error::Refused(why.into()));
                }
                Ok(Ok((_, Ending::Out(Transacted::Unknown)))) => return Err(Error::Uncertain),
                Ok(Ok((_, Ending::Refused(Abort::Delivered)))) => {
                    match self.recall(space, call).await? {
                        Some((recalled, _at)) => return Ok(recalled),
                        None => Error::Contended,
                    }
                }
                Ok(Ok((_, Ending::Refused(abort)))) => {
                    settling = self.shards.settling(Some((settling, &abort)));
                    outrun(abort)?
                }
                // What stopped it may be what it did itself, as it was
                // delivered before.
                Ok(Err(abort)) => {
                    let before = self.recall(space, call).await?;
                    let (recalled, _at) = before.ok_or(Error::Refused(abort))?;
                    return Ok(recalled);
                }
                Err(error) => {
                    let error = misrouted(error)?;
                    // The call may be the first to hear that its keys moved.
                    let _shards = self.shards.refresh_of(space).await;
                    error
                }
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// Where `call` of `space` runs ahead, with the version of its app that
    /// `kept` tells, if `results` keeps those that it may find.
    ///
    /// Only crash fault tolerant shards take this client's word for what a call
    /// writes. One that only reads runs here on others too, if that is where
    /// results are kept and this client has what runs it: they look whether all
    /// that it read stands still, as they do for any transaction.
    fn place(
        self,
        (space, call): (SpaceId, &oleaph_storage::Call),
        kept: impl Fn() -> Result<oleaph_storage::Kept, Error>,
        results: Option<&'shards Arc<dyn Results>>,
    ) -> Result<ahead::Place<'shards>, Error> {
        if self.shards.assurance(space) == Some(Assurance::Cft) {
            return Ok(ahead::Place::Here(Box::new(kept()?), results));
        }
        let results = results.filter(|_| call.access() == Access::Read);
        let here = results.and_then(|results| {
            let kept = kept().ok().filter(|kept| kept.body().is_some())?;
            Some(ahead::Place::Here(Box::new(kept), Some(results)))
        });
        Ok(here.unwrap_or(ahead::Place::Home))
    }

    /// What `call`, across shards, replied when it was made before, as the
    /// shard of its first key tells: `None` when it is not one that runs
    /// once, or that shard tells of no such reply. And what that shard's
    /// clock shows as it tells.
    async fn recall(
        self,
        space: SpaceId,
        call: &oleaph_storage::Call,
    ) -> Result<Option<(Metered, Deadline)>, Error> {
        if call.cause().is_none() {
            return Ok(None);
        }
        let shard = self.locate(space, &call.home())?;
        let asked = Command::Call(call.clone());
        let told = self.propose(shard, asked, called).await;
        let told = told.ok().and_then(Result::ok);
        Ok(told.map(|(ran, at)| (ran, at.moment())))
    }

    /// Changes `key` of `space` as `change` says given its value: the
    /// change commits only if no write to the key came between the read
    /// and it, and is tried again on the new value when one did. What
    /// `change` answered on the try that stood.
    ///
    /// `change` may run several times, so it should depend on its input
    /// alone.
    ///
    /// # Errors
    ///
    /// [`Error::Contended`] when other writes to the key came first every
    /// time, and as [`Direct::write`].
    pub async fn change<T>(
        self,
        space: SpaceId,
        key: &[u8],
        mut change: impl FnMut(Option<&[u8]>) -> (Next, T),
    ) -> Result<T, Error> {
        let mut pauses = pauses();
        loop {
            let ((shard, at), now) = self.read(space, key).await?;
            let (next, answer) = change(now.as_deref());
            let mut draft = Draft::new(at);
            draft.note_read(key);
            match next {
                Next::Keep => return Ok(answer),
                Next::Put(value) => draft.put(key, value),
                Next::PutWith(value, (other, beside)) => {
                    draft.put(key, value);
                    draft.put(other, beside);
                }
                Next::Delete => draft.delete(key),
            }
            let Finished::Writes(transaction) = draft.finish() else {
                return Ok(answer);
            };
            let error = match self
                .propose(shard, Command::Txn(transaction), committed)
                .await
            {
                Ok(Ok(_)) => return Ok(answer),
                Ok(Err(abort)) => self.refused(shard, abort).await?,
                Err(error) => misrouted(error)?,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// The shard `key` of `space` is on, the newest version it applied,
    /// and the key's value there.
    async fn read(self, space: SpaceId, key: &[u8]) -> Result<Read, Error> {
        let Some(assurance) = self.shards.assurance(space) else {
            return Err(Error::Unmapped(space));
        };
        let mut pauses = pauses();
        loop {
            let shard = self.locate(space, key)?;
            let error = match self.read_on(shard, key, assurance).await {
                Ok(read) => return Ok(read),
                Err(error) => misrouted(error)?,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// [`Direct::read`] on `shard`: one round trip on a crash fault
    /// tolerant shard, whose leader says at which version it read, and two
    /// on another.
    async fn read_on(
        self,
        shard: ShardId,
        key: &[u8],
        assurance: Assurance,
    ) -> Result<Read, Error> {
        if assurance == Assurance::Cft {
            let reply = self
                .call(shard, Call::Latest(vec![key.to_vec()], Quota::MOST))
                .await?;
            let Reply::Values(at, values) = reply else {
                return Err(Error::of(reply));
            };
            let [value] = <[Option<Vec<u8>>; 1]>::try_from(values)
                .map_err(|_| Error::Failed("a value for each key".to_owned()))?;
            return Ok(((shard, at), value));
        }
        let (held, at) = self.begin_on(shard, [key]).await?;
        let value = self.value(&held, at, key).await?;
        Ok(((held.id(), at), value))
    }

    /// Whether a write to `shard` that it refused for `abort` could pass
    /// if tried again, and what the refusal means then: a write came
    /// first, or a lock is in the way, which is cleared if it can be. The
    /// error to give back if no try is left, or now if none could pass.
    async fn refused(self, shard: ShardId, abort: Abort) -> Result<Error, Error> {
        match abort {
            Abort::Conflict { .. } | Abort::Unreadable(_) => Ok(Error::Contended),
            Abort::Crowded | Abort::Starting => Ok(Error::Refused(abort)),
            Abort::Locked { .. } | Abort::Held { .. } => {
                clear(self.shards, shard, &abort).await;
                Ok(Error::Refused(abort))
            }
            Abort::RolledBack(_) | Abort::Fenced(_) | Abort::Unlisted(_) | _ => {
                Err(Error::Refused(abort))
            }
        }
    }

    /// The shard as its leader holds it, and the newest version it
    /// applied, once it is told of what this client's own transactions
    /// `matters` of.
    async fn begin(
        self,
        shard: ShardId,
        matters: impl Fn(&Changed) -> bool + Send + Sync,
    ) -> Result<(Shard, Version), Error> {
        caught_up_on(self.shards, shard, matters).await;
        let reply = self.call(shard, Call::Begin).await?;
        let Reply::Begun { shard: held, at } = reply else {
            return Err(Error::of(reply));
        };
        Ok((held, at))
    }

    /// [`Direct::begin`] on `shard`, which should hold `keys`. If it holds
    /// them no more, as after a split, the shards are learned afresh: its
    /// leader answers [`Call::Begin`] whatever it holds, so nothing else
    /// tells that they changed.
    async fn begin_on<'k>(
        self,
        shard: ShardId,
        keys: impl IntoIterator<Item = &'k [u8]>,
    ) -> Result<(Shard, Version), Error> {
        let keys: Vec<&[u8]> = keys.into_iter().collect();
        let matters = |changed: &Changed| keys.iter().any(|key| changed.has(key));
        let (held, at) = self.begin(shard, matters).await?;
        if keys.iter().all(|key| held.keys().contains(key)) {
            return Ok((held, at));
        }
        Err(self.moved(held).await)
    }

    /// Learns the shards afresh, as `held` does not hold what it should: the
    /// error that says so.
    async fn moved(self, held: Shard) -> Error {
        let _shards = self.shards.refresh_of(held.space()).await;
        Error::Misrouted(Box::new(held))
    }

    /// The value of `key` at version `at` of `shard`.
    async fn value(self, shard: &Shard, at: Version, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        if !shard.keys().contains(key) {
            return Err(Error::Misrouted(Box::new(shard.clone())));
        }
        let call = Call::Get {
            at,
            key: key.to_vec(),
        };
        let reply = self.call(shard.id(), call).await?;
        let Reply::Value(value) = reply else {
            return Err(Error::of(reply));
        };
        Ok(value)
    }

    /// What became of `command` on `shard`: what `taken` takes from the
    /// outcome, or why it wrote nothing.
    async fn propose<T>(
        self,
        shard: ShardId,
        command: Command,
        taken: fn(Outcome) -> Result<T, Outcome>,
    ) -> Result<Result<T, Abort>, Error> {
        settled(self.proposed(shard, command).await?, taken)
    }

    /// What the leader of `shard` replies to a proposal of `command`.
    async fn proposed(self, shard: ShardId, command: Command) -> Result<Reply, Error> {
        self.settle_given_up(shard).await?;
        match self.shards.call(shard, Call::Propose(command)).await {
            // A new leader dropped it from the log: it may have applied
            // elsewhere, as may one that never answered.
            Some(Reply::Discarded(_)) | None => Err(Error::Uncertain),
            Some(reply) => Ok(reply),
        }
    }

    /// Before a write on `shard` that does not go on the fast path, has its
    /// leader apply an empty write on the fast path that names the writes
    /// the client gave up on, if any: none of them applies after.
    ///
    /// # Errors
    ///
    /// [`Error::Unanswered`] when the leader did not tell that it applied
    /// it: the write that was to follow is not sent.
    async fn settle_given_up(self, shard: ShardId) -> Result<(), Error> {
        let Some(write) = self.shards.fast(shard) else {
            return Ok(());
        };
        if write.given_up() == &GivenUp::default() {
            return Ok(());
        }
        let finishing = Finishing::new(self.shards, shard, write);
        match finishing.settle(&WriteBatch::new()).await {
            Sent::Done | Sent::Applied(Outcome::Committed(_)) => {
                finishing.applied();
                Ok(())
            }
            Sent::Applied(_) | Sent::Misrouted(_) | Sent::Unsure => Err(Error::Unanswered),
        }
    }

    /// `call` on `shard`'s leader: a read of the newest values sees every
    /// transaction across shards that committed before.
    async fn call(self, shard: ShardId, call: Call) -> Result<Reply, Error> {
        glance(self.shards, shard, call).await
    }

    /// `call` on the shard that holds `key` of `space`. One that does not hold
    /// it any more says who does, and the client learned the shards afresh as
    /// it heard so: the call is made again, while a pause is left.
    async fn call_holder(self, space: SpaceId, key: &[u8], call: &Call) -> Result<Reply, Error> {
        let mut pauses = pauses();
        loop {
            let shard = self.locate(space, key)?;
            let reply = self.call(shard, call.clone()).await?;
            if !matches!(reply, Reply::Misrouted(_)) {
                return Ok(reply);
            }
            let Some(pause) = pauses.next() else {
                return Ok(reply);
            };
            self.shards.pause(pause).await;
        }
    }

    /// The shard that holds `key` of `space`.
    fn locate(self, space: SpaceId, key: &[u8]) -> Result<ShardId, Error> {
        self.shards.locate(space, key).ok_or(Error::Unmapped(space))
    }

    /// The one shard that holds every one of `keys` of `space`, or
    /// `None` when they lie on several.
    fn one_shard<'key>(
        self,
        space: SpaceId,
        keys: impl Iterator<Item = &'key [u8]>,
    ) -> Result<Option<ShardId>, Error> {
        let mut shards = keys.map(|key| self.locate(space, key));
        let Some(first) = shards.next().transpose()? else {
            return Err(Error::Failed("nothing to do".to_owned()));
        };
        for shard in shards {
            if shard? != first {
                return Ok(None);
            }
        }
        Ok(Some(first))
    }

    /// Applies `batch` as one transaction across the shards that hold its
    /// keys.
    async fn across(self, space: SpaceId, batch: &WriteBatch) -> Result<Version, Error> {
        let mut pauses = pauses();
        loop {
            let mut txn = Coordinator::new(self.shards).begin(space);
            stage(&mut txn, space, batch).await?;
            match txn.try_commit().await? {
                Transacted::Committed(version) => return Ok(version),
                Transacted::Rejected => return Err(Error::TooLarge),
                Transacted::Barred(why) => return Err(Error::Refused(why.into())),
                Transacted::Aborted => {}
                Transacted::Unknown => return Err(Error::Uncertain),
            }
            let Some(pause) = pauses.next() else {
                return Err(Error::Contended);
            };
            self.shards.pause(pause).await;
        }
    }
}

/// Writes the operations of `batch` in `txn`.
async fn stage<S: Shards>(
    txn: &mut Across<'_, S>,
    space: SpaceId,
    batch: &WriteBatch,
) -> Result<(), Error> {
    for op in batch.ops() {
        match op {
            KvOp::Put { key, value, ends } => {
                txn.put_in_for(space, key, value.clone(), *ends).await?;
            }
            KvOp::Delete { .. } | _ => txn.delete(op.key()).await?,
        }
    }
    Ok(())
}

/// Where a key was read, at which version, and the value it held.
type Read = ((ShardId, Version), Option<Vec<u8>>);

/// How long a caller blocked on keys of a Byzantine fault tolerant
/// shard, whose replicas keep no callers waiting, waits before it looks
/// again.
const LOOK_AGAIN: Duration = Duration::from_millis(100);

/// What became of a write on the fast path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Settled {
    /// It applied.
    Applied,
    /// It changed nothing: the shard does not hold its keys.
    Elsewhere,
}

/// Whether a write waits before it asks again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pause {
    /// It asks again at once: nothing was in its way.
    None,
    /// It waits first.
    First,
}

/// Whether `error`, a misroute, says the keys `call` may touch lie on
/// more than one shard: the shard it names holds `home`, but not every
/// key the call may touch.
fn spans(call: &oleaph_storage::Call, home: &[u8], error: &Error) -> bool {
    matches!(error, Error::Misrouted(held) if overlaps(call, home, held))
}

/// Whether `held` holds `home`, but not every key `call` may touch.
fn overlaps(call: &oleaph_storage::Call, home: &[u8], held: &Shard) -> bool {
    held.keys().contains(home) && !call.fits(held.keys())
}

/// What `reply`, to a proposal, tells became of it: what `taken` takes from the
/// outcome, or why it wrote nothing.
fn settled<T>(
    reply: Reply,
    taken: fn(Outcome) -> Result<T, Outcome>,
) -> Result<Result<T, Abort>, Error> {
    match reply {
        Reply::Applied(Outcome::Aborted(abort)) => Ok(Err(abort)),
        Reply::Applied(outcome) => match taken(outcome) {
            Ok(taken) => Ok(Ok(taken)),
            Err(outcome) => Err(Error::of(Reply::Applied(outcome))),
        },
        Reply::Stopped(_) => Err(Error::Contended),
        other @ (Reply::Map { .. } | _) => Err(Error::of(other)),
    }
}

/// Whether a call, whose requests are sent if it is `fetching`, may be made no
/// more at `now`.
fn is_late(fetching: Option<&Fetching<'_>>, now: Deadline) -> bool {
    fetching.is_none_or(|fetching| fetching.is_over(now))
}

/// Whether `abort` says that `call` reached for a part of the graph on
/// another shard than the one that ran it, or asked for what another is to
/// handle, and may run across them.
fn strays(call: &oleaph_storage::Call, abort: &Abort) -> bool {
    *abort == Abort::Ungraphed && call.app_name().is_some()
}

/// `finding` as what `A` finds.
///
/// # Errors
///
/// [`Error::Failed`] when it answers another read than an `A`.
fn answer_to<A: Ask>(finding: Finding) -> Result<Result<A::Found, Refusal>, Error> {
    let another = || Error::Failed("an answer to the read".to_owned());
    finding.map_or_else(
        |refusal| Ok(Err(refusal)),
        |found| A::found(found).ok_or_else(another).map(Ok),
    )
}

/// `error`, if trying again could pass it: the shard split, and the
/// client learned the shards afresh as it heard so.
const fn misrouted(error: Error) -> Result<Error, Error> {
    if matches!(error, Error::Misrouted(_)) {
        Ok(error)
    } else {
        Err(error)
    }
}

/// What `abort`, for which a shard refused its part of a call across
/// shards, means once no try is left, if running the call again may pass
/// it: something else changed what it read, or was in its way.
fn outrun(abort: Abort) -> Result<Error, Error> {
    match abort {
        Abort::Conflict { .. }
        | Abort::Unreadable(_)
        | Abort::Unfounded(_)
        | Abort::Reinstalled
        | Abort::Redrawn
        | Abort::Locked { .. }
        | Abort::Held { .. }
        | Abort::RolledBack(_)
        | Abort::Fenced(_) => Ok(Error::Contended),
        Abort::Crowded | Abort::Starting => Ok(Error::Refused(abort)),
        Abort::Unlisted(_) | _ => Err(Error::Refused(abort)),
    }
}

mod basis;
mod fast;
mod fetching;
mod held;
pub(crate) mod installs;
mod newest;
mod outcome;
mod removing;
mod snapshot;
#[cfg(test)]
mod tests;
mod watched;
