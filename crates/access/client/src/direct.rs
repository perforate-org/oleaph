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
use std::time::Duration;

use lara_graph::NodeLabel;
use oleaph_consensus::GivenUp;
use oleaph_graph::{
    Answer as GraphAnswer, Applied as GraphApplied, Ask, Change, EdgeIntent, EdgeIntents, Finding,
    GlobalVertexId, Refusal,
};
use oleaph_meta::Assurance;
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{
    Abort, Access, Answer, AppName, Command, Deadline, Draft, End, Face, Finished, Interpreted,
    KeyValue, KvOp, Order, Outcome, Parcel, Script, Searchable, Settling, Span, Stamp, Version,
    Window, WriteBatch,
};

pub use self::basis::{Basis, Errand, Fate, Returned, Tries, Unmade};
use self::fast::Sent;
pub use self::moment::Moment;
use self::removing::{Heard, Removing};
pub use self::snapshot::Snapshot;
pub use self::watched::Watched;
use crate::across::glance::glance;
use crate::across::resolve::clear;
use crate::across::telling::caught_up_on;
use crate::across::{Across, Coordinator, Ending, Transacted, ahead, partition_start};
use crate::remote::{
    ASKED_PASSAGES, Answered, Call, Hit, Indexed, Indexing, Judging, MOST_JUDGED, MOST_LATEST,
    Procedure, Quality, Query, Ranked, Ranking, Reply, Routed, Search, Slice, Slicing, is_told,
};
use crate::shards::pauses::pauses;
use crate::shards::untold::Changed;
use crate::shards::{Ended, Error, Shards, Witnesses};

/// What a change does to its key.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Next {
    /// Leaves it as it is, and writes nothing.
    Keep,
    /// Gives it this value.
    Put(Vec<u8>),
    /// Removes it.
    Delete,
}

/// The keys of one stretch of a namespace, as [`Direct::page`] reads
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

/// The client as the issuer of commands that each touch one shard.
#[derive(Debug)]
pub struct Direct<'shards, S> {
    shards: &'shards S,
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
        Self { shards }
    }

    /// The value of `key` of `namespace`, as of the newest version its
    /// shard's leader applied: in one round on a crash fault tolerant
    /// shard, and on a Byzantine fault tolerant one as one member proves
    /// it. Else a Byzantine fault tolerant shard's members agree on a
    /// version first.
    ///
    /// # Errors
    ///
    /// When no leader answered, or the shard kept refusing.
    pub async fn get(self, namespace: NamespaceId, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        match self.shards.assurance(namespace) {
            Some(Assurance::Cft) => {}
            Some(Assurance::Bft | _) => {
                let shard = self.locate(namespace, key)?;
                if let Some([value]) = self.newest(shard, key).await {
                    return Ok(value);
                }
                return Ok(self.read(namespace, key).await?.1);
            }
            None => return Err(Error::Unmapped(namespace)),
        }
        let mut values = self.latest(namespace, &[key.to_vec()]).await?;
        Ok(values.pop().flatten())
    }

    /// The values of `keys` of `namespace`, in their order. The keys that
    /// one shard holds are read at one version of it, the newest its
    /// leader applied, in one round on a crash fault tolerant shard; keys
    /// on different shards at whatever version each had applied.
    ///
    /// # Errors
    ///
    /// As [`Direct::get`].
    pub async fn get_all(
        self,
        namespace: NamespaceId,
        keys: &[Vec<u8>],
    ) -> Result<Vec<Option<Vec<u8>>>, Error> {
        match self.shards.assurance(namespace) {
            Some(Assurance::Cft) => self.latest(namespace, keys).await,
            Some(Assurance::Bft | _) => self.versioned(namespace, keys).await,
            None => Err(Error::Unmapped(namespace)),
        }
    }

    /// [`Direct::get_all`] on a crash fault tolerant namespace: a
    /// [`Call::Latest`] to each shard the keys lie on, again for the keys
    /// of a shard that split meanwhile.
    async fn latest(
        self,
        namespace: NamespaceId,
        keys: &[Vec<u8>],
    ) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let mut read = vec![Slot::Unread; keys.len()];
        let mut pauses = pauses();
        loop {
            let mut error = None;
            for (shard, places) in self.unread(namespace, keys, &read)? {
                error = self
                    .latest_on(shard, keys, &places, &mut read)
                    .await?
                    .or(error);
            }
            let Some(error) = error else {
                return Ok(read.into_iter().map(Slot::value).collect());
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// The places of the `keys` of `namespace` not `read` yet, by the
    /// shard that holds them, at most [`MOST_LATEST`] to a call.
    fn unread(
        self,
        namespace: NamespaceId,
        keys: &[Vec<u8>],
        read: &[Slot],
    ) -> Result<Vec<(ShardId, Vec<usize>)>, Error> {
        let mut shards: BTreeMap<ShardId, Vec<usize>> = BTreeMap::new();
        let unread = keys
            .iter()
            .zip(read)
            .enumerate()
            .filter(|(_, (_, slot))| **slot == Slot::Unread);
        for (at, (key, _)) in unread {
            shards
                .entry(self.locate(namespace, key)?)
                .or_default()
                .push(at);
        }
        let mut calls = Vec::new();
        for (shard, places) in shards {
            calls.extend(
                places
                    .chunks(MOST_LATEST)
                    .map(|call| (shard, call.to_vec())),
            );
        }
        Ok(calls)
    }

    /// Reads the `keys` at `places` on `shard` into `read`: `Some` error
    /// when the shard no longer holds them all, and they are to be read
    /// again.
    async fn latest_on(
        self,
        shard: ShardId,
        keys: &[Vec<u8>],
        places: &[usize],
        read: &mut [Slot],
    ) -> Result<Option<Error>, Error> {
        let asked = places.iter().filter_map(|at| keys.get(*at).cloned());
        let reply = self.call(shard, Call::Latest(asked.collect())).await?;
        let Reply::Values(_, values) = reply else {
            return misrouted(Error::of(reply)).map(Some);
        };
        if values.len() != places.len() {
            return Err(Error::Failed("a value for each key".to_owned()));
        }
        for (at, value) in places.iter().zip(values) {
            if let Some(slot) = read.get_mut(*at) {
                *slot = Slot::Read(value);
            }
        }
        Ok(None)
    }

    /// [`Direct::get_all`] on a Byzantine fault tolerant namespace: each
    /// shard's keys read at the version its leader names first.
    async fn versioned(
        self,
        namespace: NamespaceId,
        keys: &[Vec<u8>],
    ) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let mut versions: BTreeMap<ShardId, (Shard, Version)> = BTreeMap::new();
        let mut values = Vec::with_capacity(keys.len());
        let shards = keys
            .iter()
            .map(|key| self.locate(namespace, key))
            .collect::<Result<Vec<_>, _>>()?;
        for (key, shard) in keys.iter().zip(&shards) {
            let shard = *shard;
            let alone = shards.iter().filter(|other| **other == shard).count() == 1;
            if alone && let Some([value]) = self.newest(shard, key).await {
                values.push(value);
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
            values.push(value);
        }
        Ok(values)
    }

    /// The entries of `namespace` from `start` on: about a megabyte of
    /// them, all from one shard, read at the newest version its leader
    /// applied, and where the next page starts.
    ///
    /// # Errors
    ///
    /// As [`Direct::get`].
    pub async fn page(self, namespace: NamespaceId, start: &[u8]) -> Result<Page, Error> {
        let rest = Span::new(start, End::Unbounded).unwrap_or(Span::FULL);
        let mut pauses = pauses();
        loop {
            let shard = self.locate(namespace, start)?;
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

    /// The passages of `namespace` that best match `search`, best first,
    /// ranked as `quality` says. Each shard's leader answers from the index
    /// its node keeps, in one round a shard, and the hits of all are merged
    /// by score. A judged search ([`Quality::Judged`], or
    /// [`Quality::Declared`] in a namespace searchable as judged) then has
    /// a node that runs a judge order the best [`MOST_JUDGED`] of every
    /// shard's together, in one more round.
    ///
    /// # Errors
    ///
    /// As [`Direct::get`], [`Error::Unanswered`] when a shard's leader
    /// keeps no index of it (the namespace is not searchable, or the
    /// leader has not indexed it yet), and [`Error::Unjudged`] when a
    /// judged search finds no judge.
    pub async fn search(
        self,
        namespace: NamespaceId,
        search: &Search,
        quality: Quality,
    ) -> Result<Vec<Hit>, Error> {
        let judged = match quality {
            Quality::Judged => true,
            Quality::Declared => self.shards.searchable(namespace) == Some(Searchable::Judged),
            Quality::Fast => false,
        };
        if !judged {
            return self.found(namespace, search).await;
        }
        let candidates = self
            .found(namespace, &Search::new(search.query(), MOST_JUDGED))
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

    /// The passages of `namespace` that best match `search` in words and
    /// in meaning, best first: each shard's best, merged by score.
    async fn found(self, namespace: NamespaceId, search: &Search) -> Result<Vec<Hit>, Error> {
        let mut hits = Vec::new();
        // A shard answers for all its keys at once, wherever they are.
        let mut asked = BTreeMap::<ShardId, Shard>::new();
        let mut rest = Some(Span::FULL);
        while let Some(left) = rest.take() {
            let shard = self.locate(namespace, left.start())?;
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

    /// The answer to `question` from what `namespace` holds. On a crash
    /// fault tolerant namespace the leader of its first shard routes it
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
        namespace: NamespaceId,
        question: &str,
        quality: Quality,
    ) -> Result<Answered, Error> {
        if self.shards.assurance(namespace) == Some(Assurance::Cft) {
            let first = self.locate(namespace, &[])?;
            let reply = self.call(first, Call::Route(question.to_owned())).await?;
            let Reply::Routed(routed) = reply else {
                return Err(Error::of(reply));
            };
            match routed {
                Routed::Call(chosen) => {
                    let called = self.run_call(namespace, &chosen.call()).await?;
                    return Ok(Answered::Called(chosen, called));
                }
                Routed::NeedsInput(asking) => return Ok(Answered::NeedsInput(asking)),
                Routed::Abstained => {}
            }
        }
        let search = Search::new(question, ASKED_PASSAGES);
        Ok(Answered::Passages(
            self.search(namespace, &search, quality).await?,
        ))
    }

    /// The procedures of `namespace`'s apps that only read, as their
    /// cards say them, which [`Direct::invoke`] calls: as the leader of
    /// its first shard reads them on a crash fault tolerant namespace,
    /// none on another, whose shards run no such procedures.
    ///
    /// # Errors
    ///
    /// As [`Direct::get`].
    pub async fn procedures(self, namespace: NamespaceId) -> Result<Vec<Procedure>, Error> {
        if self.shards.assurance(namespace) != Some(Assurance::Cft) {
            return Ok(Vec::new());
        }
        let first = self.locate(namespace, &[])?;
        let reply = self.call(first, Call::Procedures).await?;
        let Reply::Procedures(procedures) = reply else {
            return Err(Error::of(reply));
        };
        Ok(procedures)
    }

    /// Calls the procedure `procedure` of `app` in `namespace`, one of
    /// [`Direct::procedures`], with the arguments `given` spells by name
    /// as its card's kinds read them: what it answers
    /// ([`Answered::Called`]), or which required arguments `given` left
    /// out or spelled wrong ([`Answered::NeedsInput`]). The call may only
    /// read, and runs as any call of the app, checked as one.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when the namespace has no such procedure, and as
    /// [`Direct::run_call`].
    pub async fn invoke(
        self,
        namespace: NamespaceId,
        app: &AppName,
        procedure: &str,
        given: &BTreeMap<String, String>,
    ) -> Result<Answered, Error> {
        let procedures = self.procedures(namespace).await?;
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
                let answer = self.run_call(namespace, &chosen.call()).await?;
                Ok(Answered::Called(chosen, answer))
            }
            Routed::NeedsInput(asking) => Ok(Answered::NeedsInput(asking)),
            Routed::Abstained => Err(Error::Failed(format!("{app} cannot call {procedure}"))),
        }
    }

    /// The entries of `span` of `namespace`, in key order, all at one
    /// version of the shard that holds them: the newest its leader
    /// applied, in one round on a crash fault tolerant shard. A Byzantine
    /// fault tolerant shard's members agree on a version first.
    ///
    /// # Errors
    ///
    /// [`Error::Misrouted`] when no one shard holds all of `span`, as when
    /// it runs past where its first key's shard ends, and as
    /// [`Direct::get`].
    pub async fn range(self, namespace: NamespaceId, span: &Span) -> Result<Vec<KeyValue>, Error> {
        let mut pauses = pauses();
        loop {
            let shard = self.locate(namespace, span.start())?;
            let error = match self.window_on(namespace, shard, span.clone().into()).await {
                Ok(entries) => return Ok(entries),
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

    /// The entries `window` of `namespace` asks for, in its order: from one
    /// shard after another in that order, as [`Direct::range`] reads each,
    /// until it is full. Each shard's are at a version of its own.
    ///
    /// # Errors
    ///
    /// As [`Direct::get`].
    pub async fn window(
        self,
        namespace: NamespaceId,
        window: &Window,
    ) -> Result<Vec<KeyValue>, Error> {
        let (order, mut limit) = (window.order(), window.limit());
        let mut entries = Vec::new();
        let mut rest = Some(window.span().clone());
        let mut pauses = pauses();
        while let Some(left) = rest.take().filter(|_| !limit.is_reached()) {
            let (piece, shard) = self.first_part(namespace, &left, order)?;
            let asked = Window::new(piece.clone(), order, limit);
            let error = match self.window_on(namespace, shard, asked).await {
                Ok(found) => {
                    limit = found
                        .iter()
                        .fold(limit, |room, (key, value)| room.after(key, value));
                    entries.extend(found);
                    rest = Window::new(left, order, limit).beyond(&piece);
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

    /// The part of `span` of `namespace` that comes first in `order` of
    /// those one shard holds, with that shard.
    fn first_part(
        self,
        namespace: NamespaceId,
        span: &Span,
        order: Order,
    ) -> Result<(Span, ShardId), Error> {
        let mut parts = self.shards.parts(namespace, span).into_iter();
        let first = match order {
            Order::Ascending => parts.next(),
            Order::Descending => parts.next_back(),
        };
        first.ok_or(Error::Unmapped(namespace))
    }

    /// The entries `window` of `namespace` asks for, all on `shard`: at the
    /// newest version its leader applied, in one round on a crash fault
    /// tolerant shard, and otherwise at one its members agree on first.
    async fn window_on(
        self,
        namespace: NamespaceId,
        shard: ShardId,
        window: Window,
    ) -> Result<Vec<KeyValue>, Error> {
        let reply = match self.shards.assurance(namespace) {
            Some(Assurance::Cft) => self.call(shard, Call::LatestRange(window)).await?,
            Some(Assurance::Bft | _) => {
                let begun = self.begin(shard, |changed| changed.meets(window.span()));
                let (held, at) = begun.await?;
                self.call(held.id(), Call::Scan { at, window }).await?
            }
            None => return Err(Error::Unmapped(namespace)),
        };
        if let Reply::Entries(entries) = reply {
            Ok(entries)
        } else {
            Err(Error::of(reply))
        }
    }

    /// What `slicing` finds in `span` of `namespace`, as of the newest version the
    /// leader of the shard that holds the span applied, in one round.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] unless the shard is crash fault tolerant, and as
    /// [`Direct::range`].
    pub async fn slice(
        self,
        namespace: NamespaceId,
        span: &Span,
        slicing: &Slicing,
    ) -> Result<Slice, Error> {
        if self.shards.assurance(namespace) != Some(Assurance::Cft) {
            return Err(Error::Failed(
                "one member cannot vouch for a slice".to_owned(),
            ));
        }
        let mut pauses = pauses();
        loop {
            let shard = self.locate(namespace, span.start())?;
            let reply = self
                .call(shard, Call::LatestSlice(span.clone(), slicing.clone()))
                .await?;
            let error = if let Reply::Slice(slice) = reply {
                return Ok(slice);
            } else {
                misrouted(Error::of(reply))?
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// What `ranking` finds in its sorted set of `namespace`, as of one
    /// version of the shard that holds it: the newest its leader applied,
    /// in one round on a crash fault tolerant shard, where the leader
    /// counts down its tree. A Byzantine fault tolerant shard's members
    /// agree on a version first, and the set is read whole and counted.
    ///
    /// # Errors
    ///
    /// As [`Direct::range`].
    pub async fn rank(self, namespace: NamespaceId, ranking: &Ranking) -> Result<Ranked, Error> {
        let mut pauses = pauses();
        loop {
            let shard = self.locate(namespace, ranking.key())?;
            let reply = match self.shards.assurance(namespace) {
                Some(Assurance::Cft) => {
                    self.call(shard, Call::LatestRanking(ranking.clone()))
                        .await?
                }
                Some(Assurance::Bft | _) => self.rank_agreed(shard, ranking).await?,
                None => return Err(Error::Unmapped(namespace)),
            };
            let error = if let Reply::Ranked(ranked) = reply {
                return Ok(ranked);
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
        let window = span.into();
        let reply = self.call(held.id(), Call::Scan { at, window }).await?;
        let Reply::Entries(entries) = reply else {
            return Ok(Err(reply));
        };
        Ok(Ok(entries.into_iter().collect()))
    }

    /// What `indexing` finds in its list of `namespace`, as of one
    /// version of the shard that holds it, as [`Direct::rank`] reads a
    /// sorted set.
    ///
    /// # Errors
    ///
    /// As [`Direct::range`].
    pub async fn index(
        self,
        namespace: NamespaceId,
        indexing: &Indexing,
    ) -> Result<Indexed, Error> {
        let mut pauses = pauses();
        loop {
            let shard = self.locate(namespace, indexing.key())?;
            let reply = match self.shards.assurance(namespace) {
                Some(Assurance::Cft) => {
                    self.call(shard, Call::LatestIndexing(indexing.clone()))
                        .await?
                }
                Some(Assurance::Bft | _) => self.index_agreed(shard, indexing).await?,
                None => return Err(Error::Unmapped(namespace)),
            };
            let error = if let Reply::Indexed(indexed) = reply {
                return Ok(indexed);
            } else {
                misrouted(Error::of(reply))?
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// What `ask` finds in the graph of `namespace`, as the shard that holds
    /// the vertex's partition applied it last: on a Byzantine fault tolerant
    /// shard, as enough of its members answer alike. Why the graph read
    /// nothing, as a refusal.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when the vertex's partition names no slot, and as
    /// [`Direct::range`].
    pub async fn read_graph<A: Ask>(
        self,
        namespace: NamespaceId,
        ask: A,
    ) -> Result<Result<A::Found, Refusal>, Error> {
        let read = ask.read();
        let start = partition_start(read.vgp())?;
        let mut pauses = pauses();
        loop {
            let shard = self.locate(namespace, &start)?;
            let reply = self.call(shard, Call::LatestGraph(read)).await?;
            let error = if let Reply::Graph(finding) = reply {
                return answer_to::<A>(finding);
            } else {
                misrouted(Error::of(reply))?
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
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

    /// Applies `batch` to `namespace`: as one command when one shard
    /// holds all its keys, otherwise as one transaction across the shards
    /// that do. The version it applied at on the shard that decided.
    ///
    /// # Errors
    ///
    /// [`Error::Uncertain`] when it may or may not have applied, and as
    /// [`Direct::get`].
    pub async fn write(self, namespace: NamespaceId, batch: WriteBatch) -> Result<Version, Error> {
        let mut pauses = pauses();
        let keys = || batch.ops().iter().map(KvOp::key);
        loop {
            let Some(shard) = self.one_shard(namespace, keys())? else {
                return self.across(namespace, &batch).await;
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

    /// Applies `batch` to `namespace`, as [`Direct::write`] does, without
    /// telling the version: so a batch that only sets or removes keys,
    /// none for a while, on one shard of a namespace that takes writes on
    /// the fast path, takes one round trip where it would take two.
    ///
    /// # Errors
    ///
    /// As [`Direct::write`]. A write on the fast path that did not apply
    /// is [`Error::Uncertain`]: a new leader may still take it back.
    pub async fn store(self, namespace: NamespaceId, batch: WriteBatch) -> Result<(), Error> {
        if batch.lasts()
            && let Some(shard) = self.one_shard(namespace, batch.ops().iter().map(KvOp::key))?
            && let Some(write) = self.shards.fast(shard)
        {
            // Given up on unless it ends otherwise, as when the caller
            // drops it.
            let mut finishing = Finishing {
                shards: self.shards,
                write,
                end: Ended::GaveUp,
            };
            let sent = fast::send(self.shards, shard, &finishing.write, &batch).await;
            match self.settle((shard, &finishing.write), &batch, sent).await {
                // It changed nothing, and the shard never holds its keys
                // again: it may go as any write now. Whether the shard
                // took the writes it names as given up on is not told.
                Ok(Settled::Elsewhere) => {}
                Err(Error::Uncertain) => return Err(Error::Uncertain),
                settled => {
                    finishing.end = Ended::Applied;
                    return settled.map(drop);
                }
            }
        }
        self.write(namespace, batch).await.map(drop)
    }

    /// Settles `write` of `batch` on `shard`, which came to `sent`: asks
    /// its leader again, with the same id, until it applied.
    async fn settle(
        self,
        (shard, write): (ShardId, &Witnesses),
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
            sent = fast::settle(self.shards, shard, write, batch).await;
        }
    }

    /// `keys` of `namespace`, watched for a script to run while they stand
    /// ([`Direct::run_watching`]), as Redis `WATCH` does: at the newest
    /// version the leader of their shard applied, so that a write to one after this call, or
    /// one this caller saw before it, cannot stand behind it. One round
    /// trip.
    ///
    /// # Errors
    ///
    /// [`Error::Scattered`] when the keys lie on several shards, and as
    /// [`Direct::get`].
    pub async fn watch(self, namespace: NamespaceId, keys: &[Vec<u8>]) -> Result<Watched, Error> {
        let Some(assurance) = self.shards.assurance(namespace) else {
            return Err(Error::Unmapped(namespace));
        };
        let mut pauses = pauses();
        loop {
            let Some(shard) = self.one_shard(namespace, keys.iter().map(Vec::as_slice))? else {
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

    /// The value `key` of `namespace` holds, and the key watched as it was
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
        namespace: NamespaceId,
        key: &[u8],
    ) -> Result<(Option<Vec<u8>>, Watched), Error> {
        let ((shard, at), value) = self.read(namespace, key).await?;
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
            let reply = self.call(shard, Call::Latest(keys.to_vec())).await?;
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

    /// Returns once one of `keys` of `namespace` holds a value, or once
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
        namespace: NamespaceId,
        keys: &[Vec<u8>],
        within: Duration,
    ) -> Result<(), Error> {
        match self.shards.assurance(namespace) {
            Some(Assurance::Cft) => {}
            Some(Assurance::Bft | _) => {
                self.shards.pause(within.min(LOOK_AGAIN)).await;
                return Ok(());
            }
            None => return Err(Error::Unmapped(namespace)),
        }
        let mut pauses = pauses();
        loop {
            let Some(shard) = self.one_shard(namespace, keys.iter().map(Vec::as_slice))? else {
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

    /// Runs `script` on `namespace`, on the shard that holds all its keys,
    /// as one command: the shard runs its operations as it applies it, on
    /// the values the keys hold then, so it takes one round trip and one
    /// round of replication. What each operation answered, in order.
    ///
    /// # Errors
    ///
    /// [`Error::Scattered`] when the keys it acts on lie on several shards,
    /// [`Error::Refused`] with [`Abort::Failed`] when an operation could not
    /// run on what its key held, and as [`Direct::write`].
    pub async fn run(self, namespace: NamespaceId, script: Script) -> Result<Vec<Answer>, Error> {
        self.run_on(namespace, script, None).await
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
        namespace: NamespaceId,
        script: Script,
        watched: Watched,
    ) -> Result<Vec<Answer>, Error> {
        self.run_on(namespace, script, Some(watched)).await
    }

    /// Runs `script` where its keys are, while `watched` stands, if any is.
    async fn run_on(
        self,
        namespace: NamespaceId,
        script: Script,
        watched: Option<Watched>,
    ) -> Result<Vec<Answer>, Error> {
        let mut pauses = pauses();
        loop {
            let keys = watched.iter().flat_map(Watched::keys).chain(script.keys());
            let Some(shard) = self.one_shard(namespace, keys)? else {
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

    /// Applies `change` to the graph of `namespace`: as one command, on the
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
    /// [`Error::Failed`] when a partition names no slot, and as
    /// [`Direct::write`].
    pub async fn change_graph(
        self,
        namespace: NamespaceId,
        change: Change,
    ) -> Result<GraphAnswer, Error> {
        let starts = change
            .vgps()
            .map(partition_start)
            .collect::<Result<Vec<_>, _>>()?;
        let mut pauses = pauses();
        loop {
            let on = self.one_shard(namespace, starts.iter().map(<[u8; 3]>::as_slice))?;
            let error = if let Some(shard) = on {
                let command = Command::Graph(change.clone());
                match self.propose(shard, command, graphed).await {
                    Ok(Ok(answer)) => return self.finish(namespace, answer).await,
                    Ok(Err(abort)) => self.refused(shard, abort).await?,
                    Err(error) => misrouted(error)?,
                }
            } else {
                let edge = change.intent().ok_or(Error::Scattered)?;
                match self.change_across(namespace, edge).await {
                    Ok(Ok(answer)) => return Ok(answer),
                    Ok(Err(error)) => error,
                    Err(error) => misrouted(error)?,
                }
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// Makes `changes` to the graph of `namespace`, all of them or none, in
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
        namespace: NamespaceId,
        changes: &EdgeIntents,
    ) -> Result<Result<(), Refusal>, Error> {
        let mut pauses = pauses();
        loop {
            let mut across = Coordinator::new(self.shards).begin(namespace);
            let settled = match across.draw_in(namespace, changes).await {
                Ok(()) => self.settle_graph(across).await,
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

    /// Adds a vertex with `labels` to the graph of `namespace`, near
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
        namespace: NamespaceId,
        labels: &[NodeLabel],
        neighbors: &[GlobalVertexId],
    ) -> Result<Result<GlobalVertexId, Refusal>, Error> {
        let anywhere = placing::draw(self.shards);
        let mut pauses = pauses();
        loop {
            let (shard, place) = placing::place(self.shards, namespace, neighbors, anywhere)?;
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

    /// Changes an edge of the graph of `namespace` whose ends two shards
    /// hold, in a transaction across them: what the graph answers, or why
    /// other work was in the way, to try again.
    async fn change_across(
        self,
        namespace: NamespaceId,
        edge: EdgeIntent,
    ) -> Result<Result<GraphAnswer, Error>, Error> {
        let mut across = Coordinator::new(self.shards).begin(namespace);
        across.change_edge_in(namespace, edge).await?;
        let settled = self.settle_graph(across).await?;
        Ok(settled.map(|refused| refused.map(|()| edge).into()))
    }

    /// Does what `answer`, of one shard to a change to the graph of
    /// `namespace`, leaves to do: it cannot remove a vertex alone whose
    /// edges lead elsewhere, or are too many. What the graph answers in the
    /// end.
    async fn finish(
        self,
        namespace: NamespaceId,
        answer: GraphAnswer,
    ) -> Result<GraphAnswer, Error> {
        let Some(mut removing) = Removing::after(answer) else {
            return Ok(answer);
        };
        let mut pauses = pauses();
        loop {
            let edges = match self.read_graph(namespace, removing.read()).await? {
                Ok(edges) => edges,
                Err(refusal) => return Ok(GraphAnswer::Refused(refusal)),
            };
            let mut across = Coordinator::new(self.shards).begin(namespace);
            let settled = match removing.change(&mut across, namespace, &edges).await {
                Ok(()) => self.settle_graph(across).await,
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

    /// Commits `across`, which changes a graph alone: that it did, or why the
    /// graph refused, or else why other work was in the way, to try again.
    async fn settle_graph(
        self,
        across: Across<'_, S>,
    ) -> Result<Result<Result<(), Refusal>, Error>, Error> {
        match across.settle().await {
            Ending::Out(Transacted::Committed(_)) => Ok(Ok(Ok(()))),
            Ending::Out(Transacted::Unknown) => Err(Error::Uncertain),
            Ending::Out(Transacted::Barred(why)) | Ending::Refused(Abort::Barred(why)) => {
                Err(Error::Refused(why.into()))
            }
            Ending::Refused(Abort::Graph(refusal)) => Ok(Ok(Err(refusal))),
            Ending::Refused(abort @ (Abort::Held { .. } | Abort::Locked { .. })) => {
                Ok(Err(Error::Refused(abort)))
            }
            Ending::Out(Transacted::Aborted | Transacted::Rejected) | Ending::Refused(_) => {
                Ok(Err(Error::Contended))
            }
        }
    }

    /// Runs `call`, a script of another language, on `namespace`, on the
    /// shard that holds its slot or, for a Wasm procedure, the keys it
    /// declares, as one command: every replica runs it
    /// as it applies it. Whether it ended well, and what it replied, in
    /// its interpreter's form.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with [`Abort::Unscripted`] when the shard holds
    /// no body of its digest and it carries none: send it again with the
    /// body; with [`Abort::Undeclared`] when it touched a key of no name
    /// or prefix it declares; [`Error::Failed`] for a script on a
    /// Byzantine fault tolerant namespace, whose shards run only the apps
    /// they installed, or when the keys a call by digest may touch lie on
    /// more than one shard. A call of an app whose keys do runs ahead in a
    /// transaction across them: here ([`Across::run_in`]), or, on a
    /// Byzantine fault tolerant namespace, at the members of one of them,
    /// each shard then running it again itself; as many times as writes to
    /// what it read come first: [`Error::Contended`] when they always do;
    /// and as [`Direct::write`]. One that delivers a message runs once: the
    /// shard of its first key answers any later delivery as the first.
    pub async fn run_call(
        self,
        namespace: NamespaceId,
        call: &oleaph_storage::Call,
    ) -> Result<Interpreted, Error> {
        let (reply, _at) = self.run_told(namespace, call).await?;
        Ok(reply)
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
        namespace: NamespaceId,
        call: &oleaph_storage::Call,
    ) -> Result<(Interpreted, Deadline), Error> {
        let (reply, at) = self.run_told(namespace, call).await?;
        if let Some(at) = at {
            return Ok((reply, at));
        }
        let told = self.recall(namespace, call).await?;
        told.ok_or(Error::Uncertain)
    }

    /// Runs `call` as [`Direct::run_call`] does: what it replied, and what
    /// the clock of the shard that ran it showed then, when one shard did.
    async fn run_told(
        self,
        namespace: NamespaceId,
        call: &oleaph_storage::Call,
    ) -> Result<(Interpreted, Option<Deadline>), Error> {
        // A Byzantine fault tolerant shard's members hold the bodies of
        // the apps it has installed, and run no other.
        if self.shards.assurance(namespace) != Some(Assurance::Cft) && call.app_name().is_none() {
            return Err(Error::Failed(
                "scripts of another language run on crash fault tolerant namespaces".to_owned(),
            ));
        }
        let key = call.home();
        // No shard runs it alone, and asking one first would cost a write
        // that comes to nothing.
        let held = self.shards.located(namespace, &key);
        if call.app_name().is_some() && held.is_some_and(|held| overlaps(call, &key, &held)) {
            return Ok((self.run_across(namespace, call).await?, None));
        }
        // One that only reads takes no place in the shard's blocks.
        if self.shards.assurance(namespace) != Some(Assurance::Cft)
            && call.access() == Access::Read
            && is_told(call)
        {
            return Ok((self.query(namespace, call).await?, None));
        }
        let mut pauses = pauses();
        loop {
            let shard = self.locate(namespace, &key)?;
            let error = match self
                .propose(shard, Command::Call(call.clone()), called)
                .await
            {
                Ok(Ok((reply, at))) => return Ok((reply, Some(at.moment()))),
                Ok(Err(abort)) if strays(call, &abort) => {
                    return Ok((self.run_across(namespace, call).await?, None));
                }
                Ok(Err(abort)) => self.refused(shard, abort).await?,
                Err(error) => misrouted(error)?,
            };
            if spans(call, &key, &error) {
                return Ok((self.run_across(namespace, call).await?, None));
            }
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// Runs `call` of an app, which only reads, on a Byzantine fault
    /// tolerant shard of `namespace`: its members agree on a version, and
    /// on what the call replies as of it.
    async fn query(
        self,
        namespace: NamespaceId,
        call: &oleaph_storage::Call,
    ) -> Result<Interpreted, Error> {
        let key = call.home();
        let mut pauses = pauses();
        loop {
            let shard = self.locate(namespace, &key)?;
            let meets = |changed: &Changed| changed.meets_call(call);
            caught_up_on(self.shards, shard, meets).await;
            // The committee vouches for a state a little later than its
            // members apply it. A replica beside the client tells of the
            // newest at once, and the members agree on what it is.
            let told = match self.shards.applied(shard).await {
                Some(newest) => self.replied(&newest, call).await.ok(),
                None => None,
            };
            let reply = if let Some(reply) = told {
                reply
            } else {
                let begun = self.begin(shard, meets).await?;
                self.replied(&begun, call).await?
            };
            let error = if let Reply::Applied(Outcome::Called { reply: replied, .. }) = reply {
                return Ok(replied);
            } else if let Reply::Applied(Outcome::Aborted(abort)) = reply {
                Error::Refused(abort)
            } else {
                Error::of(reply)
            };
            let beyond = matches!(&error, Error::Refused(abort) if strays(call, abort));
            if beyond || spans(call, &key, &error) {
                return self.run_across(namespace, call).await;
            }
            let retried = misrouted(error)?;
            let Some(pause) = pauses.next() else {
                return Err(retried);
            };
            self.shards.pause(pause).await;
        }
    }

    /// What the members of the shard `held` agree that `call` of an app, which
    /// only reads, comes to as of version `at`.
    async fn replied(
        self,
        (held, at): &(Shard, Version),
        call: &oleaph_storage::Call,
    ) -> Result<Reply, Error> {
        let query = Query::new(*at, self.shards.now(), call.clone())
            .ok_or_else(|| Error::Failed("the call is no app's".to_owned()))?;
        self.call(held.id(), Call::Query(Box::new(query))).await
    }

    /// How `app`, as the shards of `namespace` installed it, meets the
    /// web, as they tell.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with [`Abort::Uninstalled`] when they have not,
    /// and as [`Direct::get`].
    pub async fn face(self, namespace: NamespaceId, app: &AppName) -> Result<Face, Error> {
        let shard = self.locate(namespace, &[])?;
        let reply = self.call(shard, Call::Face(app.clone())).await?;
        if let Reply::Face(face) = reply {
            Ok(face)
        } else {
            Err(Error::of(reply))
        }
    }

    /// Runs `call` of an app, whose keys lie on more than one shard, ahead in a
    /// transaction across them, and commits what it wrote: what it
    /// replied. A transaction that a write to a key it read came before
    /// runs again, on the new value; and one that another took the number of a
    /// vertex from, with its vertices elsewhere.
    async fn run_across(
        self,
        namespace: NamespaceId,
        call: &oleaph_storage::Call,
    ) -> Result<Interpreted, Error> {
        let Some(app) = call.app_name() else {
            return Err(Error::Failed(
                "the keys the call may touch lie on more than one shard".to_owned(),
            ));
        };
        let kept = || {
            let installed = self.shards.installed(namespace, app);
            let (digest, fuel) = installed.ok_or(Error::Refused(Abort::Uninstalled))?;
            let body = oleaph_storage::module(digest);
            Ok(oleaph_storage::Kept::installed(body, fuel, digest))
        };
        let mut settling = Settling::default();
        let mut pauses = pauses();
        loop {
            let coordinator = Coordinator::new(self.shards);
            let ran = ahead::run(coordinator, namespace, (call, settling), kept).await;
            let error = match ran {
                Ok(Ok((reply, Ending::Out(Transacted::Committed(_))))) => return Ok(reply),
                Ok(Ok((_, Ending::Out(Transacted::Aborted)))) => Error::Contended,
                Ok(Ok((_, Ending::Out(Transacted::Rejected)))) => {
                    return Err(Error::Failed("the transaction is too large".to_owned()));
                }
                Ok(Ok((_, Ending::Out(Transacted::Barred(why))))) => {
                    return Err(Error::Refused(why.into()));
                }
                Ok(Ok((_, Ending::Out(Transacted::Unknown)))) => return Err(Error::Uncertain),
                Ok(Ok((_, Ending::Refused(Abort::Delivered)))) => {
                    match self.recall(namespace, call).await? {
                        Some((reply, _at)) => return Ok(reply),
                        None => Error::Contended,
                    }
                }
                Ok(Ok((_, Ending::Refused(abort)))) => {
                    settling = settling.after(&abort);
                    outrun(abort)?
                }
                // What stopped it may be what it did itself, as it was
                // delivered before.
                Ok(Err(abort)) => {
                    let before = self.recall(namespace, call).await?;
                    let (reply, _at) = before.ok_or(Error::Refused(abort))?;
                    return Ok(reply);
                }
                Err(error) => {
                    let error = misrouted(error)?;
                    // The call may be the first to hear that its keys moved.
                    let _shards = self.shards.refresh().await;
                    error
                }
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// What `call`, across shards, replied when it was delivered before, as
    /// the shard of its first key tells: `None` when it delivers no
    /// message, or that shard tells of no such reply. And what that shard's
    /// clock shows as it tells.
    async fn recall(
        self,
        namespace: NamespaceId,
        call: &oleaph_storage::Call,
    ) -> Result<Option<(Interpreted, Deadline)>, Error> {
        if call.delivery().is_none() {
            return Ok(None);
        }
        let shard = self.locate(namespace, &call.home())?;
        let asked = Command::Call(call.clone());
        let told = self.propose(shard, asked, called).await;
        let told = told.ok().and_then(Result::ok);
        Ok(told.map(|(reply, at)| (reply, at.moment())))
    }

    /// Changes `key` of `namespace` as `change` says given its value: the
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
        namespace: NamespaceId,
        key: &[u8],
        mut change: impl FnMut(Option<&[u8]>) -> (Next, T),
    ) -> Result<T, Error> {
        let mut pauses = pauses();
        loop {
            let ((shard, at), now) = self.read(namespace, key).await?;
            let (next, answer) = change(now.as_deref());
            let mut draft = Draft::new(at);
            draft.note_read(key);
            match next {
                Next::Keep => return Ok(answer),
                Next::Put(value) => draft.put(key, value),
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

    /// The newest value of `key` on the Byzantine fault tolerant shard
    /// `shard`, in one round: one member proves it, as its committee
    /// certified it lately, or enough members agree on it. `None` when
    /// neither came, and the key is to be read at a version begun first.
    async fn newest(self, shard: ShardId, key: &[u8]) -> Option<[Option<Vec<u8>>; 1]> {
        let reply = self.call(shard, Call::Latest(vec![key.to_vec()])).await;
        let Ok(Reply::Values(_, read)) = reply else {
            return None;
        };
        <[Option<Vec<u8>>; 1]>::try_from(read).ok()
    }

    /// The shard `key` of `namespace` is on, the newest version it applied,
    /// and the key's value there.
    async fn read(self, namespace: NamespaceId, key: &[u8]) -> Result<Read, Error> {
        let Some(assurance) = self.shards.assurance(namespace) else {
            return Err(Error::Unmapped(namespace));
        };
        let mut pauses = pauses();
        loop {
            let shard = self.locate(namespace, key)?;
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
            let reply = self.call(shard, Call::Latest(vec![key.to_vec()])).await?;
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
            Abort::Crowded => Ok(Error::Refused(abort)),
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
        let _shards = self.shards.refresh().await;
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

    /// What became of `command` on `shard`: what `settled` takes from the
    /// outcome, or why it wrote nothing.
    async fn propose<T>(
        self,
        shard: ShardId,
        command: Command,
        settled: fn(Outcome) -> Result<T, Outcome>,
    ) -> Result<Result<T, Abort>, Error> {
        self.settle_given_up(shard).await?;
        match self.shards.call(shard, Call::Propose(command)).await {
            Some(Reply::Applied(Outcome::Aborted(abort))) => Ok(Err(abort)),
            Some(Reply::Applied(outcome)) => match settled(outcome) {
                Ok(settled) => Ok(Ok(settled)),
                Err(outcome) => Err(Error::of(Reply::Applied(outcome))),
            },
            // A new leader dropped it from the log: it may have applied
            // elsewhere, as may one that never answered.
            Some(Reply::Discarded(_)) | None => Err(Error::Uncertain),
            Some(other) => Err(Error::of(other)),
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
        let mut finishing = Finishing {
            shards: self.shards,
            write,
            end: Ended::GaveUp,
        };
        match fast::settle(self.shards, shard, &finishing.write, &WriteBatch::new()).await {
            Sent::Done | Sent::Applied(Outcome::Committed(_)) => {
                finishing.end = Ended::Applied;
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

    /// The shard that holds `key` of `namespace`.
    fn locate(self, namespace: NamespaceId, key: &[u8]) -> Result<ShardId, Error> {
        self.shards
            .locate(namespace, key)
            .ok_or(Error::Unmapped(namespace))
    }

    /// The one shard that holds every one of `keys` of `namespace`, or
    /// `None` when they lie on several.
    fn one_shard<'key>(
        self,
        namespace: NamespaceId,
        keys: impl Iterator<Item = &'key [u8]>,
    ) -> Result<Option<ShardId>, Error> {
        let mut shards = keys.map(|key| self.locate(namespace, key));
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
    async fn across(self, namespace: NamespaceId, batch: &WriteBatch) -> Result<Version, Error> {
        let mut pauses = pauses();
        loop {
            let mut txn = Coordinator::new(self.shards).begin(namespace);
            stage(&mut txn, namespace, batch).await?;
            match txn.commit().await {
                Transacted::Committed(version) => return Ok(version),
                Transacted::Rejected => return Err(Error::Unanswered),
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
    namespace: NamespaceId,
    batch: &WriteBatch,
) -> Result<(), Error> {
    for op in batch.ops() {
        match op {
            KvOp::Put {
                key,
                value,
                lifetime,
            } => {
                txn.put_in_for(namespace, key, value.clone(), *lifetime)
                    .await?;
            }
            KvOp::Delete { .. } | _ => txn.delete(op.key()).await?,
        }
    }
    Ok(())
}

/// The version a write batch or transaction applied at.
fn committed(outcome: Outcome) -> Result<Version, Outcome> {
    match outcome {
        Outcome::Committed(version) => Ok(version),
        other @ (Outcome::Prepared(_) | Outcome::Aborted(_) | Outcome::Ran { .. } | _) => {
            Err(other)
        }
    }
}

/// What a call replied, and when.
fn called(outcome: Outcome) -> Result<(Interpreted, Stamp), Outcome> {
    match outcome {
        Outcome::Called { reply, at } => Ok((reply, at)),
        other @ (Outcome::Committed(_) | Outcome::Aborted(_) | _) => Err(other),
    }
}

/// What the graph answered a change.
fn graphed(outcome: Outcome) -> Result<GraphAnswer, Outcome> {
    match outcome {
        Outcome::Graphed { answer, .. } => Ok(answer),
        other @ (Outcome::Committed(_) | Outcome::Aborted(_) | _) => Err(other),
    }
}

fn ran(outcome: Outcome) -> Result<Vec<Answer>, Outcome> {
    match outcome {
        Outcome::Ran { answers, .. } => Ok(answers),
        other @ (Outcome::Committed(_) | Outcome::Prepared(_) | Outcome::Aborted(_) | _) => {
            Err(other)
        }
    }
}

/// Where a key was read, at which version, and the value it held.
type Read = ((ShardId, Version), Option<Vec<u8>>);

/// How long a caller blocked on keys of a Byzantine fault tolerant
/// shard, whose replicas keep no callers waiting, waits before it looks
/// again.
const LOOK_AGAIN: Duration = Duration::from_millis(100);

/// A write on the fast path under way, which tells the shards how it
/// ended once it is dropped.
struct Finishing<'a, S: Shards> {
    shards: &'a S,
    write: Witnesses,
    end: Ended,
}

impl<S: Shards> Drop for Finishing<'_, S> {
    fn drop(&mut self) {
        self.shards.finished(&self.write, self.end);
    }
}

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

/// Where a key of [`Direct::get_all`] stands.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Slot {
    /// It is to be read.
    Unread,
    /// It read this value.
    Read(Option<Vec<u8>>),
}

impl Slot {
    fn value(self) -> Option<Vec<u8>> {
        match self {
            Self::Unread => None,
            Self::Read(value) => value,
        }
    }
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
        Abort::Crowded => Ok(Error::Refused(abort)),
        Abort::Unlisted(_) | _ => Err(Error::Refused(abort)),
    }
}

mod basis;
mod fast;
mod held;
pub(crate) mod installs;
mod moment;
mod placing;
mod readying;
mod removing;
mod snapshot;
mod swept;
#[cfg(test)]
mod tests;
mod watched;
